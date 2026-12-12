use super::*;

/// A Python program run inside the isolation that makes one raw system call through
/// `ctypes` and prints the return value and `errno`.
fn raw_syscall_script(number: u64, arguments: &str) -> String {
    format!(
        "/usr/bin/python3 -c \"\
         import ctypes; libc = ctypes.CDLL(None, use_errno=True); \
         libc.syscall.restype = ctypes.c_long; \
         libc.syscall.argtypes = [ctypes.c_long, ctypes.c_int, ctypes.c_ulong, ctypes.c_void_p]; \
         r = libc.syscall({number}, {arguments}); print(r, ctypes.get_errno())\""
    )
}

// @kotowari[REQ-282]
#[test]
fn tiocsti_is_denied_with_eperm() {
    let (home, workspace) = home_with_workspace();

    let output = run_inside(
        home.path(),
        &workspace,
        &raw_syscall_script(
            libc::SYS_ioctl as u64,
            &format!(
                "0, ctypes.c_ulong({}), ctypes.c_char_p(b'x')",
                libc::TIOCSTI
            ),
        ),
    );

    assert_eq!(assert_ran_clean(&output), format!("-1 {}\n", libc::EPERM));
}

// @kotowari[REQ-282, EX-518]
#[test]
fn tiocsti_with_high_bits_is_denied_with_eperm() {
    let (home, workspace) = home_with_workspace();
    // `TIOCSTI` is a `c_ulong` against glibc and a `c_int` against musl, so the shift is
    // written in 64 bits rather than in the constant's own type. The cast is what makes
    // the musl build compile; against glibc the same cast is the one clippy calls
    // unnecessary, so the lint is turned off here rather than the cast removed.
    #[allow(clippy::unnecessary_cast)]
    let request = libc::TIOCSTI as u64 | (1u64 << 32);

    let output = run_inside(
        home.path(),
        &workspace,
        &raw_syscall_script(
            libc::SYS_ioctl as u64,
            &format!("0, ctypes.c_ulong({request}), ctypes.c_char_p(b'x')"),
        ),
    );

    assert_eq!(assert_ran_clean(&output), format!("-1 {}\n", libc::EPERM));
}

// @kotowari[REQ-281, EX-517]
#[test]
fn an_x32_syscall_kills_the_process() {
    let (home, workspace) = home_with_workspace();
    let x32_getpid = 0x4000_0000_u64 | libc::SYS_getpid as u64;

    let output = run_inside(
        home.path(),
        &workspace,
        &raw_syscall_script(x32_getpid, "0, ctypes.c_ulong(0), None"),
    );

    let report = output_report(&output);
    assert_eq!(output.status.code(), Some(128 + libc::SIGSYS), "{report}");
    assert!(output.stdout.is_empty(), "{report}");
}

// The seccomp filter, the process, and the runtime (specification:
// `docs/ir/core/core-terminal.md`, `core-process.md`, `core-runtime.md`).

/// A Python program that makes the i386 `getpid` system call with `int 0x80` from a second
/// thread and prints `survived` once that thread is joined.
const I386_SYSCALL_FROM_A_THREAD: &str = "\
import ctypes, mmap, threading
code = bytes([0xb8, 20, 0, 0, 0, 0xcd, 0x80, 0xc3])
page = mmap.mmap(-1, mmap.PAGESIZE, prot=mmap.PROT_READ | mmap.PROT_WRITE | mmap.PROT_EXEC)
page.write(code)
call = ctypes.CFUNCTYPE(ctypes.c_long)(ctypes.addressof(ctypes.c_char.from_buffer(page)))
thread = threading.Thread(target=call)
thread.start()
thread.join()
print('survived')
";

// @kotowari[EX-516]
#[test]
fn an_i386_system_call_ends_the_whole_process() {
    let (home, workspace) = home_with_workspace();
    let program = home.write("ws/i386.py", I386_SYSCALL_FROM_A_THREAD);
    // The host kernel runs i386 system calls, so what ends the process inside is the filter.
    let on_the_host = Command::new("/usr/bin/python3")
        .arg(&program)
        .output()
        .unwrap();
    assert_eq!(
        (on_the_host.status.code(), on_the_host.stdout.as_slice()),
        (Some(0), b"survived\n".as_slice()),
        "{}",
        output_report(&on_the_host)
    );

    let output = run_inside(home.path(), &workspace, "exec /usr/bin/python3 i386.py");

    let report = output_report(&output);
    assert_eq!(output.status.code(), Some(128 + libc::SIGSYS), "{report}");
    assert!(output.stdout.is_empty(), "{report}");
}

// @kotowari[EX-519, REQ-283]
#[test]
fn a_terminal_size_ioctl_is_allowed() {
    let (home, workspace) = home_with_workspace();

    let output = run_inside(
        home.path(),
        &workspace,
        "/usr/bin/python3 -c \"\
     import os, fcntl, termios; controller, terminal = os.openpty(); \
     fcntl.ioctl(terminal, termios.TIOCGWINSZ, bytes(8)); print('allowed')\"",
    );

    assert_eq!(assert_ran_clean(&output), "allowed\n");
}

/// A Python program that runs its arguments on a new pseudo-terminal, as a user's shell
/// would under a terminal, and passes on what they printed and their exit code.
const UNDER_A_TERMINAL: &str = "\
import os, pty, sys
pid, controller = pty.fork()
if pid == 0:
    os.execvp(sys.argv[1], sys.argv[1:])
out = b''
while True:
    try:
        chunk = os.read(controller, 4096)
    except OSError:
        break
    if not chunk:
        break
    out += chunk
_, status = os.waitpid(pid, 0)
sys.stdout.write(out.decode())
sys.exit(os.waitstatus_to_exitcode(status))
";

// @kotowari[REQ-283]
#[test]
fn the_command_keeps_the_controlling_terminal() {
    let (home, workspace) = home_with_workspace();
    let runner = home.write("under-a-terminal.py", UNDER_A_TERMINAL);
    let opens_the_terminal = "exec 3</dev/tty && echo has-a-terminal";
    // A new session loses the controlling terminal, and `/dev/tty` cannot be opened.
    let new_session = Command::new("/usr/bin/python3")
        .arg(&runner)
        .args(["bwrap", "--ro-bind", "/", "/", "--dev", "/dev"])
        .args(["--new-session", "/bin/sh", "-c", opens_the_terminal])
        .output()
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&new_session.stdout).contains("has-a-terminal"),
        "{}",
        output_report(&new_session)
    );

    let output = Command::new("/usr/bin/python3")
        .arg(&runner)
        .arg(env!("CARGO_BIN_EXE_kakoi"))
        .args([
            "--workspace",
            workspace.to_str().unwrap(),
            "--",
            "/bin/sh",
            "-c",
            opens_the_terminal,
        ])
        .env_clear()
        .envs(
            binary(home.path())
                .get_envs()
                .filter_map(|(name, value)| value.map(|value| (name, value))),
        )
        .current_dir(&workspace)
        .output()
        .unwrap();

    let report = output_report(&output);
    assert_eq!(output.status.code(), Some(0), "{report}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("has-a-terminal"),
        "{report}"
    );
}
