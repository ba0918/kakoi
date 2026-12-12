//! The worker's per-isolation supervision of a descriptor-mounted run. The isolation's
//! init is in `init`, and what the two send each other in `protocol`.

use std::ffi::OsString;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use crate::preparation::{launch_failure as failure, record, IoInput};
use crate::running::{Control, Started};
use crate::{
    ipc, Cleanup, DiagnosticRecord, Dispatch, ErrorKind, ExitReason, MainOutcome, NetworkCleanup,
    Phase, PrepareError, ProcessCleanup, RunOutcome, StartError,
};
use kakoi_linux::retained_mounts::{Identity, RetainedMount};
use kakoi_plan::plan::Plan;

mod init;
mod launch;
mod protocol;

use launch::{launch, Launched};
pub(crate) use protocol::INIT_FD;
use protocol::{DataBatch, InitReply, InitRequest};

pub(crate) struct SourceCheck {
    path: PathBuf,
    identity: Identity,
}
pub(crate) fn source_checks(
    plan: &Plan,
    mounts: &[RetainedMount],
    cwd: &Path,
) -> io::Result<Vec<SourceCheck>> {
    let mut checks = Vec::new();
    for (source, real) in &plan.source_paths {
        let source = if source.is_absolute() {
            source.to_path_buf()
        } else {
            cwd.join(source)
        };
        let Some(retained) = mounts.iter().find(|mount| &mount.source == real) else {
            continue;
        };
        let identity = Identity::of_fd(&retained.descriptor)?;
        if Identity::of_path(&source)? != identity {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "mount resolution changed during prepare",
            ));
        }
        checks.push(SourceCheck {
            path: source,
            identity,
        });
    }
    Ok(checks)
}
fn prepare_failure(cause: io::Error) -> PrepareError {
    PrepareError {
        phase: Phase::Execution,
        kind: ErrorKind::Io,
        diagnostics: vec![record(&cause)],
        cleanup: Cleanup::Unconfirmed,
    }
}

pub(crate) fn dispatch_image() -> Result<Option<Dispatch>, PrepareError> {
    let role = match crate::helper_image::role() {
        Ok(role) => role,
        Err(_) => return Ok(Some(Dispatch::Completed(ExitCode::from(126)))),
    };
    if role == Some(crate::helper_image::Role::Guard) {
        return Ok(Some(Dispatch::Completed(
            crate::helper_image::dispatch_guard(),
        )));
    }
    if role.is_none() {
        if std::env::var_os(INIT_FD).is_some() {
            return Err(prepare_failure(io::Error::new(
                io::ErrorKind::InvalidData,
                "init role mismatch",
            )));
        }
        return Ok(None);
    }
    let fd = std::env::var(INIT_FD)
        .ok()
        .and_then(|value| value.parse::<i32>().ok())
        .filter(|fd| *fd >= 3)
        .ok_or_else(|| {
            prepare_failure(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing init control",
            ))
        })?;
    let control = crate::preparation::inherited_socket(fd)?;
    std::env::remove_var(INIT_FD);
    if unsafe { libc::getpid() } != 1 {
        return Err(prepare_failure(io::Error::new(
            io::ErrorKind::InvalidData,
            "init must own a PID namespace",
        )));
    }
    init::init(&control).map_err(prepare_failure)?;
    Ok(Some(Dispatch::Completed(ExitCode::SUCCESS)))
}

fn poll(socket: &UnixStream, milliseconds: i32) -> io::Result<bool> {
    let mut descriptor = libc::pollfd {
        fd: socket.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        let result = unsafe { libc::poll(&mut descriptor, 1, milliseconds) };
        if result >= 0 {
            return Ok(result != 0);
        }
        let cause = io::Error::last_os_error();
        if cause.kind() != io::ErrorKind::Interrupted {
            return Err(cause);
        }
    }
}

struct ChildGuard(std::process::Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(crate) struct Channels<'a> {
    pub control: &'a UnixStream,
    pub owner: &'a UnixStream,
    pub result: &'a UnixStream,
    pub events: std::os::unix::net::UnixDatagram,
}

pub(crate) fn run_worker(
    mut plan: Plan,
    mut mounts: Vec<RetainedMount>,
    sources: Vec<SourceCheck>,
    stdio: [IoInput; 3],
    descriptors: Vec<OwnedFd>,
    host: &std::collections::BTreeMap<OsString, OsString>,
    channels: Channels<'_>,
) -> Result<(), PrepareError> {
    let Channels {
        control,
        owner,
        result,
        events,
    } = channels;
    let mut events = crate::events::Sender::new(events).map_err(prepare_failure)?;
    // This dedicated worker owns only this run's helpers, not caller children.
    if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } != 0 {
        return Err(prepare_failure(io::Error::last_os_error()));
    }
    let mut network = match open_network(&plan, host) {
        Ok(network) => network,
        Err(error) => {
            ipc::send(control, &Started::Failed(error), &[]).map_err(prepare_failure)?;
            return Ok(());
        }
    };
    let launched = launch(
        &mut plan,
        &mut mounts,
        sources,
        network.as_ref(),
        stdio,
        &descriptors,
    );
    let Launched {
        child,
        init_control,
        request,
        expected_data,
        pipes,
        slots,
    } = match launched {
        Ok(launched) => launched,
        Err(cause) => {
            let kind = if cause.kind() == io::ErrorKind::InvalidData {
                ErrorKind::PlanChanged
            } else if cause.kind() == io::ErrorKind::Unsupported {
                ErrorKind::UnsupportedEnvironment
            } else {
                ErrorKind::Io
            };
            let mut error = failure(kind, cause, MainOutcome::NotStarted);
            let mut diagnostics = Vec::new();
            let closed = close_network(&mut network, &mut diagnostics);
            let drained = drain_network(&mut network, &mut diagnostics);
            error.cleanup = if closed != NetworkCleanup::Unconfirmed && drained {
                Cleanup::Confirmed
            } else {
                Cleanup::Unconfirmed
            };
            error.diagnostics.extend(diagnostics);
            ipc::send(control, &Started::Failed(error), &[]).map_err(prepare_failure)?;
            return Ok(());
        }
    };
    // The plan holds the init image and any guard images, each as large as the
    // executable; bwrap has its own copies now, and the run may last long.
    drop(plan);
    let mut child = ChildGuard(child);
    let startup = start_init(&init_control, request, expected_data, owner, control);
    if !matches!(startup, Ok(InitReply::Ready)) {
        let reported = matches!(startup, Ok(InitReply::Failed(_)));
        let mut error = match startup {
            Ok(InitReply::Failed(error)) => error,
            _ => failure(
                ErrorKind::HelperFailure,
                io::Error::other("init startup not confirmed"),
                MainOutcome::Unknown,
            ),
        };
        let mut diagnostics = Vec::new();
        let closed = close_network(&mut network, &mut diagnostics);
        let _ = init_control.shutdown(std::net::Shutdown::Both);
        if !reported {
            let _ = child.0.kill();
        }
        // A reported pre-release failure is followed by init's orderly descendant wait.
        // On an unreported failure, closing control starts its independent death path.
        let waited = child.0.wait();
        let drained = drain_network(&mut network, &mut diagnostics);
        error.diagnostics.extend(diagnostics);
        error.cleanup = if matches!(waited, Ok(status) if status.success())
            && drained
            && closed != NetworkCleanup::Unconfirmed
        {
            Cleanup::Confirmed
        } else {
            Cleanup::Unconfirmed
        };
        ipc::send(control, &Started::Failed(error), &[]).map_err(prepare_failure)?;
        return Ok(());
    }
    if let Err(cause) =
        ipc::send(control, &Started::Ready, &pipes).and_then(|()| ipc::send(control, &slots, &[]))
    {
        let mut diagnostics = Vec::new();
        close_network(&mut network, &mut diagnostics);
        let _ = init_control.shutdown(std::net::Shutdown::Both);
        let _ = child.0.wait();
        drain_network(&mut network, &mut diagnostics);
        return Err(prepare_failure(cause));
    }
    drop(pipes);
    let mut reason = ExitReason::Completed;
    let mut stopping = false;
    let mut owner_lost = false;
    let mut control_lost = false;
    let mut main = MainOutcome::Unknown;
    let mut network_cleanup = NetworkCleanup::NotApplicable;
    let mut network_diagnostics = Vec::new();
    let outcome = loop {
        events.flush();
        if kakoi_linux::supervisor_signals::take_shutdown_requested() && !stopping {
            reason = strongest_reason(reason, ExitReason::StopRequested);
            stopping = true;
            network_cleanup = begin_stop(
                &mut network,
                &mut network_diagnostics,
                &mut child,
                &init_control,
                &mut events,
            );
        }
        if !stopping {
            if let Some(session) = &mut network {
                if let Err(cause) = session.poll() {
                    if session.state() == kakoi_net::session::SessionState::Unsafe {
                        network_diagnostics.push(record(&cause));
                        reason = ExitReason::InfrastructureFailure;
                        stopping = true;
                        events.emit(crate::RunEventKind::Status(crate::RunStatus::Stopping));
                        network_cleanup = close_network(&mut network, &mut network_diagnostics);
                        let _ = child.0.kill();
                    }
                }
            }
        }
        if let Some(session) = &mut network {
            while let Some((notification, missed)) = session.take_state_notification() {
                events.next = events.next.saturating_add(missed);
                events.emit(network_event(notification));
            }
        }
        let init_ready = poll(&init_control, 20).map_err(prepare_failure)?;
        if !owner_lost && poll(owner, 0).map_err(prepare_failure)? {
            owner_lost = true;
            reason = strongest_reason(reason, ExitReason::OwnerLost);
            if !stopping {
                stopping = true;
                network_cleanup = begin_stop(
                    &mut network,
                    &mut network_diagnostics,
                    &mut child,
                    &init_control,
                    &mut events,
                );
            }
        }
        if !control_lost && poll(control, 0).map_err(prepare_failure)? {
            let observed = match ipc::recv::<Control>(control) {
                Ok((Control::Stop, fds)) if fds.is_empty() => ExitReason::StopRequested,
                _ => {
                    control_lost = true;
                    ExitReason::InfrastructureFailure
                }
            };
            reason = strongest_reason(reason, observed);
            if !stopping {
                stopping = true;
                network_cleanup = begin_stop(
                    &mut network,
                    &mut network_diagnostics,
                    &mut child,
                    &init_control,
                    &mut events,
                );
            }
        }
        if init_ready {
            match ipc::recv::<InitReply>(&init_control) {
                Ok((InitReply::Main(observed), fds)) if fds.is_empty() => {
                    main = observed;
                    stopping = true;
                    events.emit(crate::RunEventKind::Status(crate::RunStatus::Stopping));
                    let retained =
                        ipc::send(result, &crate::running::ResultUpdate::Main(main), &[])
                            .and_then(|()| ipc::recv::<()>(result));
                    // Retain the observed main independently before a network
                    // close can block or fail; init still waits for release.
                    network_cleanup = close_network(&mut network, &mut network_diagnostics);
                    let (_, fds) = retained.map_err(prepare_failure)?;
                    if !fds.is_empty() {
                        return Err(prepare_failure(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "unexpected result acknowledgement descriptors",
                        )));
                    }
                    if network_cleanup == NetworkCleanup::Unconfirmed {
                        let _ = child.0.kill();
                    } else {
                        ipc::send(&init_control, &Control::MainRetained, &[])
                            .map_err(prepare_failure)?;
                    }
                }
                Ok((InitReply::Finished(mut outcome), fds)) if fds.is_empty() => {
                    outcome.reason = strongest_reason(reason, outcome.reason);
                    break outcome;
                }
                _ => {
                    break RunOutcome {
                        main,
                        reason: ExitReason::InfrastructureFailure,
                        network: NetworkCleanup::NotApplicable,
                        processes: ProcessCleanup::Unconfirmed,
                        diagnostics: vec![DiagnosticRecord {
                            detail: "init result connection lost".into(),
                            os_error: None,
                        }],
                    }
                }
            }
        }
    };
    let waited = child.0.wait().map_err(prepare_failure)?;
    let mut outcome = outcome;
    if network.is_some() {
        if network_cleanup == NetworkCleanup::NotApplicable {
            network_cleanup = close_network(&mut network, &mut network_diagnostics);
        }
        if !drain_network(&mut network, &mut network_diagnostics) {
            outcome.processes = ProcessCleanup::Unconfirmed;
        }
    }
    outcome.network = network_cleanup;
    if !network_diagnostics.is_empty() {
        outcome.reason = ExitReason::InfrastructureFailure;
        outcome.diagnostics.extend(network_diagnostics);
    }
    if !waited.success() {
        outcome.processes = ProcessCleanup::Unconfirmed;
        outcome.reason = ExitReason::InfrastructureFailure;
    }
    events.emit(crate::RunEventKind::Status(crate::RunStatus::Finished));
    ipc::send(
        result,
        &crate::running::ResultUpdate::Finished(outcome, events.next),
        &[],
    )
    .map_err(prepare_failure)
}

fn start_init(
    init: &UnixStream,
    request: InitRequest,
    expected_data: Vec<OwnedFd>,
    owner: &UnixStream,
    control: &UnixStream,
) -> io::Result<InitReply> {
    let watches = [owner.as_raw_fd(), control.as_raw_fd()];
    ipc::send_watched(init, &request, &[], &watches)?;
    for (index, batch) in expected_data.chunks(ipc::MAX_FDS).enumerate() {
        let offset = index * ipc::MAX_FDS;
        ipc::send_watched(init, &DataBatch { offset }, batch, &watches)?;
    }
    let (reply, fds) = ipc::recv_watched(init, &watches)?;
    if !fds.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected init descriptors",
        ));
    }
    Ok(reply)
}

/// The prepared network session of a filtered run; none for the other modes. A session
/// that cannot be prepared is the start failure to report, its cleanup already confirmed
/// or not.
fn open_network(
    plan: &Plan,
    host: &std::collections::BTreeMap<OsString, OsString>,
) -> Result<Option<kakoi_net::session::Session>, StartError> {
    if plan.policy.network_mode != crate::NetworkMode::Filtered {
        return Ok(None);
    }
    let prepared = kakoi_net::filtered::Tools::locate(host)
        .map_err(kakoi_net::filtered::PreparationError::from)
        .and_then(|tools| {
            kakoi_net::filtered::check_publications(&plan.policy)?;
            kakoi_net::filtered::prepare_session(&plan.policy, &tools)
        });
    let cause = match prepared {
        Ok(session) => return Ok(Some(session)),
        Err(cause) => cause,
    };
    let mut error = failure(
        if cause.resource_conflict {
            ErrorKind::ResourceConflict
        } else if cause.unsupported_environment {
            ErrorKind::UnsupportedEnvironment
        } else {
            ErrorKind::HelperFailure
        },
        io::Error::other(cause.diagnostic.to_string()),
        MainOutcome::NotStarted,
    );
    error.diagnostics[0].os_error = cause.os_error;
    let mut diagnostics = Vec::new();
    error.cleanup = if drain_network(&mut None, &mut diagnostics) {
        Cleanup::Confirmed
    } else {
        Cleanup::Unconfirmed
    };
    error.diagnostics.extend(diagnostics);
    error.phase = Phase::Execution;
    Err(error)
}

/// Starts stopping the run: says so, cuts the network first, then asks init to stop, or
/// kills the isolation when the cut cannot be confirmed.
fn begin_stop(
    network: &mut Option<kakoi_net::session::Session>,
    diagnostics: &mut Vec<DiagnosticRecord>,
    child: &mut ChildGuard,
    init_control: &UnixStream,
    events: &mut crate::events::Sender,
) -> NetworkCleanup {
    events.emit(crate::RunEventKind::Status(crate::RunStatus::Stopping));
    let cleanup = close_network(network, diagnostics);
    if cleanup == NetworkCleanup::Unconfirmed {
        let _ = child.0.kill();
    } else {
        let _ = ipc::send(init_control, &Control::Stop, &[]);
    }
    cleanup
}

/// The run event for one notification of the network session.
fn network_event(notification: kakoi_net::notification::Notification) -> crate::RunEventKind {
    crate::RunEventKind::Network {
        state: notification.state.map(|state| match state {
            kakoi_net::notification::NetworkState::Running => crate::NetworkEventState::Running,
            kakoi_net::notification::NetworkState::Isolated => crate::NetworkEventState::Isolated,
            kakoi_net::notification::NetworkState::Unsafe => crate::NetworkEventState::Unsafe,
        }),
        detail: notification.detail.to_string(),
        truncated: false,
    }
}

fn close_network(
    network: &mut Option<kakoi_net::session::Session>,
    diagnostics: &mut Vec<DiagnosticRecord>,
) -> NetworkCleanup {
    match network {
        None => NetworkCleanup::NotApplicable,
        Some(session) => match session.close_until(Instant::now() + Duration::from_secs(2)) {
            Ok(()) => NetworkCleanup::ConfirmedBlocked,
            Err(cause) => {
                diagnostics.push(record(&cause));
                NetworkCleanup::Unconfirmed
            }
        },
    }
}

fn drain_network(
    network: &mut Option<kakoi_net::session::Session>,
    diagnostics: &mut Vec<DiagnosticRecord>,
) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut drained = true;
    if let Some(session) = network.as_mut() {
        while !session.is_drained() && Instant::now() < deadline {
            let _ = session.poll();
            std::thread::sleep(Duration::from_millis(10));
        }
        drained = session.is_drained();
    }
    drop(network.take());
    // Drop ends the existing helper owners; independently confirm that no child
    // or adopted helper descendant remains before claiming process cleanup.
    loop {
        let mut status = 0;
        let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if pid > 0 {
            continue;
        }
        let cause = io::Error::last_os_error();
        if pid < 0 && cause.raw_os_error() == Some(libc::ECHILD) {
            return drained;
        }
        if pid < 0 && cause.kind() != io::ErrorKind::Interrupted {
            diagnostics.push(record(&cause));
            return false;
        }
        if Instant::now() >= deadline {
            diagnostics.push(record(&io::Error::new(
                io::ErrorKind::TimedOut,
                "network helper cleanup not confirmed",
            )));
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn strongest_reason(current: ExitReason, observed: ExitReason) -> ExitReason {
    let priority = |reason| match reason {
        ExitReason::Completed => 0,
        ExitReason::StopRequested => 1,
        ExitReason::OwnerLost => 2,
        ExitReason::InfrastructureFailure => 3,
    };
    if priority(observed) > priority(current) {
        observed
    } else {
        current
    }
}
