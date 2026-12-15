use super::protocol::{verify_data, Check, DataCheck, InitRequest, INIT, INIT_FD};
use super::SourceCheck;
use crate::preparation::IoInput;
use kakoi_linux::bwrap_arguments::{covered_after, operations};
use kakoi_linux::retained_mounts::{Identity, RetainedMount};
use kakoi_plan::{
    copies::FileContent,
    plan::{Argument, Plan},
};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Stdio;

fn pipe() -> io::Result<[OwnedFd; 2]> {
    let mut fds = [-1; 2];
    // SAFETY: fds has space for both pipe descriptors.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: pipe2 succeeded and each fresh descriptor is taken exactly once.
    Ok(unsafe { [OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])] })
}

fn visible_mount_checks(plan: &Plan, mounts: &[RetainedMount]) -> io::Result<Vec<Check>> {
    let separator = plan
        .launch_layout
        .command_separator
        .expect("a prepared launch has a command separator");
    let mut result = Vec::new();
    if mounts.is_empty() {
        return Ok(result);
    }
    let operations = operations(&plan.arguments[..separator])?;
    for mount in mounts {
        // A later mount of an ancestor intentionally covers an earlier publication.
        if covered_after(&operations, mount.argument_index(), &mount.destination) {
            continue;
        }
        let id = Identity::of_fd(&mount.descriptor)?;
        result.push(Check {
            path: mount.destination.as_os_str().as_bytes().to_vec(),
            device: id.device,
            inode: id.inode,
            kind: id.kind,
            rdev: id.rdev,
        });
    }
    Ok(result)
}

/// What a launch leaves for the start of init: the bwrap process, the control socket to
/// its init, the request and the generated contents init checks, and the caller's ends of
/// the pipes with the slots they stand for.
pub(super) struct Launched {
    pub(super) child: std::process::Child,
    pub(super) init_control: UnixStream,
    pub(super) request: InitRequest,
    pub(super) expected_data: Vec<OwnedFd>,
    pub(super) pipes: Vec<OwnedFd>,
    pub(super) slots: [Option<usize>; 3],
}

/// Checks that the mount sources are still what prepare saw, places init in the plan, and
/// starts bwrap with the requested standard streams, inside the network session if any.
pub(super) fn launch(
    plan: &mut Plan,
    mounts: &mut Vec<RetainedMount>,
    sources: Vec<SourceCheck>,
    network: Option<&kakoi_net::session::Session>,
    stdio: [IoInput; 3],
    descriptors: &[OwnedFd],
) -> io::Result<Launched> {
    for source in sources {
        if Identity::of_path(&source.path)
            .map_err(|cause| io::Error::new(io::ErrorKind::InvalidData, cause))?
            != source.identity
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "original mount resolution changed",
            ));
        }
    }
    plan.arguments = kakoi_linux::retained_mounts::settle_shared(&plan.arguments, mounts)?;
    let inherited_resolver = if network.is_some() {
        prepare_resolver(plan, mounts)?
    } else {
        None
    };
    let mut request = init_request(plan, mounts)?;
    let image = crate::helper_image::copy(crate::helper_image::Role::Init)?;
    kakoi_linux::helper_placement::place_init(plan, FileContent::new(image), INIT);
    let expected_data = data_checks(plan, &mut request, inherited_resolver)?;
    let mut bwrap = match network {
        Some(session) => {
            kakoi_net::application::prepare_retained(plan, mounts, session.namespace())?
        }
        None => kakoi_linux::launch::assemble_retained(plan, mounts)?,
    };
    crate::preparation::remove_helper_environment(&mut bwrap.command);
    let (init_control, child_control) = UnixStream::pair()?;
    let fd = child_control.as_raw_fd();
    bwrap.command.env(INIT_FD, fd.to_string());
    let (pipes, slots) = attach_stdio(&mut bwrap.command, stdio, descriptors)?;
    let mut inherited = bwrap
        .descriptors
        .iter()
        .map(AsRawFd::as_raw_fd)
        .collect::<Vec<_>>();
    inherited.push(fd);
    // SAFETY: The child uses only signal-mask and descriptor operations before exec.
    unsafe {
        bwrap.command.pre_exec(move || {
            // bwrap is also a supervisor: it must outlive terminal interrupts.
            kakoi_linux::supervisor_signals::block()?;
            kakoi_linux::launch::inherit_only(&inherited)
        });
    }
    let child = bwrap.command.spawn()?;
    drop(child_control);
    Ok(Launched {
        child,
        init_control,
        request,
        expected_data,
        pipes,
        slots,
    })
}

fn prepare_resolver(
    plan: &mut Plan,
    mounts: &mut [RetainedMount],
) -> io::Result<Option<(DataCheck, Vec<u8>)>> {
    if let Some(target) = kakoi_linux::launch::network_resolver_target(plan)
        .map_err(|cause| io::Error::other(cause.to_string()))?
    {
        kakoi_linux::helper_placement::retarget_resolver(plan, target)?;
    }
    if plan.nested {
        let index = plan
            .launch_layout
            .resolver_destination
            .ok_or_else(|| io::Error::other("missing managed resolver"))?;
        if let (Argument::CopiedFile(content), Argument::Literal(path)) =
            (&plan.arguments[index - 1], &plan.arguments[index])
        {
            let check = DataCheck {
                path: path.as_bytes().to_vec(),
                readonly: true,
            };
            let expected = kakoi_linux::launch::memory_file("kakoi-resolver", content.bytes())?;
            if verify_data(&check, expected).is_ok() {
                // An inherited read-only managed resolver already has the
                // required bytes. Overmounting bwrap's unlinked data file
                // cannot work on all supported versions; verify the same
                // final data below instead of changing its contents.
                let bytes = content.bytes().to_vec();
                kakoi_linux::helper_placement::reuse_resolver(plan, mounts)?;
                return Ok(Some((check, bytes)));
            }
        }
    }
    Ok(None)
}

fn init_request(plan: &Plan, mounts: &[RetainedMount]) -> io::Result<InitRequest> {
    let checks = visible_mount_checks(plan, mounts)?;
    let command = plan
        .command
        .as_ref()
        .expect("a prepared launch has a command");
    Ok(InitRequest {
        terminal_blocked: kakoi_linux::supervisor_signals::blocked()?,
        program: command.path.as_os_str().as_bytes().to_vec(),
        argv0: command.command.as_bytes().to_vec(),
        arguments: command
            .arguments
            .iter()
            .map(|arg| arg.as_bytes().to_vec())
            .collect(),
        checks,
        grace_ms: u64::from(plan.policy.shutdown_grace_seconds) * 1000,
        guards: plan
            .guards
            .table
            .entries
            .iter()
            .map(|entry| entry.location.clone())
            .collect(),
        allowed: plan.commands.as_ref().map(|limits| {
            limits
                .allowed
                .iter()
                .chain(&limits.relocated)
                .chain(&limits.outer_guards)
                .map(|path| path.as_os_str().as_bytes().to_vec())
                .collect()
        }),
        data: Vec::new(),
    })
}

fn data_checks(
    plan: &Plan,
    request: &mut InitRequest,
    inherited_resolver: Option<(DataCheck, Vec<u8>)>,
) -> io::Result<Vec<OwnedFd>> {
    let mut expected_data = Vec::new();
    let operations = operations(&plan.arguments)?;
    for &(index, args) in &operations {
        let [Argument::Literal(option), content, Argument::Literal(path)] = args else {
            continue;
        };
        if !matches!(option.to_str(), Some("--ro-bind-data" | "--bind-data")) {
            continue;
        }
        if covered_after(&operations, index, Path::new(path)) {
            continue;
        }
        let bytes = match content {
            Argument::CopiedFile(content) => content.bytes(),
            Argument::EmptyFile => &[],
            _ => continue,
        };
        request.data.push(DataCheck {
            path: path.as_bytes().to_vec(),
            readonly: option == "--ro-bind-data",
        });
        expected_data.push(kakoi_linux::launch::memory_file("kakoi-check", bytes)?);
    }
    if let Some((check, bytes)) = inherited_resolver {
        request.data.push(check);
        expected_data.push(kakoi_linux::launch::memory_file("kakoi-check", &bytes)?);
    }
    Ok(expected_data)
}

fn attach_stdio(
    command: &mut std::process::Command,
    stdio: [IoInput; 3],
    descriptors: &[OwnedFd],
) -> io::Result<(Vec<OwnedFd>, [Option<usize>; 3])> {
    let mut pipes = Vec::new();
    let mut slots = [None; 3];
    for (index, input) in stdio.into_iter().enumerate() {
        let endpoint = match input {
            IoInput::Null => Stdio::null(),
            IoInput::Descriptor(number) => Stdio::from(descriptors[number].try_clone()?),
            IoInput::Pipe => {
                let [reader, writer] = pipe()?;
                slots[index] = Some(pipes.len());
                if index == 0 {
                    pipes.push(writer);
                    Stdio::from(reader)
                } else {
                    pipes.push(reader);
                    Stdio::from(writer)
                }
            }
        };
        match index {
            0 => {
                command.stdin(endpoint);
            }
            1 => {
                command.stdout(endpoint);
            }
            _ => {
                command.stderr(endpoint);
            }
        }
    }
    Ok((pipes, slots))
}
