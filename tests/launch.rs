//! What the built binary does with the real bwrap (specification section 15.2): the rows
//! of the tables of section 13, and what is seen from inside the isolation.

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

mod common;
#[path = "launch/copy.rs"]
mod copy;
#[path = "launch/environment.rs"]
mod environment;
#[path = "launch/mounts.rs"]
mod mounts;
#[path = "launch/terminal.rs"]
mod terminal;

use common::{
    assert_diagnostic, binary, directives_at, home_with_workspace, output_report, printed_plan,
    profile, run, run_command_from_deleted_dir, run_command_with_soft_fd_limit,
    run_from_deleted_dir, run_inside, TempDir, RW_WORKSPACE,
};

// @kotowari[REQ-291, REQ-library-402, EX-library-403]
#[test]
fn a_command_exit_code_passes_through() {
    let (home, workspace) = home_with_workspace();

    for code in [0, 3, 42] {
        let output = binary(home.path())
            .args([
                "--workspace",
                workspace.to_str().unwrap(),
                "--",
                "/bin/sh",
                "-c",
                &format!("echo out; echo err >&2; exit {code}"),
            ])
            .output()
            .unwrap();

        let report = output_report(&output);
        assert_eq!(output.status.code(), Some(code), "{report}");
        assert_eq!(output.stdout, b"out\n", "{report}");
        assert_eq!(output.stderr, b"err\n", "{report}");
    }
}

/// Exit 0 and no diagnostic or warning from `kakoi` itself; returns standard
/// output as text.
fn assert_ran_clean(output: &Output) -> String {
    let report = output_report(output);
    assert_eq!(output.status.code(), Some(0), "{report}");
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("kakoi:"),
        "{report}"
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

// @kotowari[REQ-293]
#[test]
fn adjacent_stages_yield_the_earlier_diagnostic() {
    // Stage 1 beside stage 2 has no input: `--help` beside any other argument is itself
    // the grammar error of stage 2. Stage 1 beside stage 3: `--help` needs no current
    // directory.
    let home = TempDir::new();
    let output = run_from_deleted_dir(home.path(), ["--help"]);
    assert_eq!(output.status.code(), Some(0), "{}", output_report(&output));

    // Stage 2 beside stage 3: an unknown option from a deleted current directory.
    let output = run_from_deleted_dir(home.path(), ["--bogus", "--", "/bin/true"]);
    assert_diagnostic(&output, 125, "usage");

    // Stage 3 beside stage 4: a deleted current directory and a `HOME` that is a file.
    let home_file = home.write("home-file", "");
    let mut command = binary(home.path());
    command.env("HOME", &home_file);
    let output = run_command_from_deleted_dir(command, home.path(), ["--", "/bin/true"]);
    assert_diagnostic(&output, 125, "path");

    // Stage 4 beside stage 5: a `HOME` that is a file and a broken profile.
    profile(&home, "[mounts\nbroken");
    let output = binary(home.path())
        .env("HOME", &home_file)
        .args(["--", "/bin/true"])
        .output()
        .unwrap();
    assert_diagnostic(&output, 125, "env");

    // Stage 5 beside stage 6: a broken profile and a missing workspace.
    let missing = home.path().join("missing");
    let output = run(
        home.path(),
        ["--workspace", missing.to_str().unwrap(), "--", "/bin/true"],
    );
    assert_diagnostic(&output, 125, "policy");

    // Stage 6 beside stage 7: a missing workspace and two directives on one path in one
    // layer (`policy`, decided in stage 7).
    home.write("x/.keep", "");
    profile(&home, "[mounts]\nrw = [\"~/x\"]\nro = [\"~/x\"]\n");
    let output = run(
        home.path(),
        ["--workspace", missing.to_str().unwrap(), "--", "/bin/true"],
    );
    assert_diagnostic(&output, 125, "path");

    // Stage 7 beside stage 8: an empty secret file and no `bwrap` on `PATH`.
    let (home, workspace) = home_with_workspace();
    let empty_path = TempDir::new();
    home.write(".config/kakoi/secrets/empty", "");
    profile(
        &home,
        &format!("{RW_WORKSPACE}[secrets]\nEMPTY = \"${{config_dir}}/secrets/empty\"\n"),
    );
    let output = binary(home.path())
        .env("PATH", empty_path.path())
        .args([
            "--workspace",
            workspace.to_str().unwrap(),
            "--",
            "/bin/true",
        ])
        .output()
        .unwrap();
    assert_diagnostic(&output, 125, "secret");

    // Stage 8 beside stage 9: no `bwrap` on `PATH` and a command that is nowhere.
    profile(&home, RW_WORKSPACE);
    let output = binary(home.path())
        .env("PATH", empty_path.path())
        .args([
            "--workspace",
            workspace.to_str().unwrap(),
            "--",
            "no-such-tool",
        ])
        .output()
        .unwrap();
    assert_diagnostic(&output, 125, "bwrap");
}

// @kotowari[REQ-311, EX-544]
#[test]
fn a_policy_file_over_the_reading_limit_ends_in_a_diagnostic_from_the_binary() {
    let (home, workspace) = home_with_workspace();
    let line = "# 0123456789012345678901234567890123456789012345678901234567890\n";
    let mut text = line.repeat((1 << 20) / line.len());
    text.push_str(&line[..(1 << 20) - text.len()]);
    assert_eq!(text.len(), 1 << 20);
    let one_over = home.write("over.toml", format!("{text}\n"));

    let output = run(
        home.path(),
        [
            "--workspace",
            workspace.to_str().unwrap(),
            "--policy-file",
            one_over.to_str().unwrap(),
            "--",
            "/bin/true",
        ],
    );

    assert_diagnostic(&output, 125, "policy");
}

// @kotowari[REQ-291, EX-527]
#[test]
fn a_command_signal_passes_through_as_128_plus_s() {
    let (home, workspace) = home_with_workspace();

    let output = run_inside(home.path(), &workspace, "kill -TERM $$");

    let report = output_report(&output);
    assert_eq!(output.status.code(), Some(128 + libc::SIGTERM), "{report}");
}

// @kotowari[REQ-250, EX-490]
#[test]
fn command_arguments_arrive_unchanged() {
    let (home, workspace) = home_with_workspace();
    let arguments = [
        "--rw",
        "--help",
        "--print-plan",
        "-x",
        "",
        "two words",
        "--",
        "~/tilde",
        "${workspace}",
        "日本語",
    ];

    let output = binary(home.path())
        .args([
            "--workspace",
            workspace.to_str().unwrap(),
            "--",
            "/bin/sh",
            "-c",
        ])
        .arg("for a in \"$@\"; do printf '[%s]\\n' \"$a\"; done")
        .arg("sh")
        .args(arguments)
        .output()
        .unwrap();

    let stdout = assert_ran_clean(&output);
    let expected: String = arguments.iter().map(|a| format!("[{a}]\n")).collect();
    assert_eq!(stdout, expected, "{}", output_report(&output));
}

// @kotowari[REQ-315, EX-548]
#[test]
fn a_command_path_starting_with_a_dash_is_executed_as_a_path() {
    // Specification section 4.2: a COMMAND containing `/` is used as that path. A relative
    // path can start with `-`; it must reach the command, not be read as an option of bwrap.
    // The tool is a copy of `echo` rather than a script: the kernel hands a script's path
    // to its interpreter as an argument, and `sh` would read `-x/tool` as options too.
    let (home, workspace) = home_with_workspace();
    let tool = workspace.join("-x/tool");
    std::fs::create_dir(tool.parent().unwrap()).unwrap();
    common::copy_executable(Path::new("/bin/echo"), &tool);

    let output = binary(home.path())
        .current_dir(&workspace)
        .args([
            "--workspace",
            workspace.to_str().unwrap(),
            "--",
            "-x/tool",
            "ran",
        ])
        .output()
        .unwrap();

    let stdout = assert_ran_clean(&output);
    assert_eq!(stdout, "ran\n", "{}", output_report(&output));
}

// @kotowari[REQ-263, EX-503]
#[test]
fn the_command_sees_the_given_name_as_argv0() {
    // Specification sections 1 and 4.2: argv[0] is the `COMMAND` string as given, not the
    // resolved path. `sh` is found on `PATH` and prints `$0`; `-x/tool` is a relative path
    // starting with `-`, a copy of `cat` that shows its own command line (a script would
    // show the path the kernel hands its interpreter, not argv[0]).
    let (home, workspace) = home_with_workspace();
    let tool = workspace.join("-x/tool");
    std::fs::create_dir(tool.parent().unwrap()).unwrap();
    common::copy_executable(Path::new("/bin/cat"), &tool);

    let by_name = binary(home.path())
        .current_dir(&workspace)
        .args([
            "--workspace",
            workspace.to_str().unwrap(),
            "--",
            "sh",
            "-c",
            "echo \"$0\"",
        ])
        .output()
        .unwrap();
    assert_eq!(
        assert_ran_clean(&by_name),
        "sh\n",
        "{}",
        output_report(&by_name)
    );

    let by_dash_path = binary(home.path())
        .current_dir(&workspace)
        .args([
            "--workspace",
            workspace.to_str().unwrap(),
            "--",
            "-x/tool",
            "/proc/self/cmdline",
        ])
        .output()
        .unwrap();
    let cmdline = assert_ran_clean(&by_dash_path);
    assert_eq!(
        cmdline.split('\0').next(),
        Some("-x/tool"),
        "{}",
        output_report(&by_dash_path)
    );
}

/// A home whose profile scans the workspace for `.env*`, and a workspace holding `count`
/// such files.
fn home_with_many_env_files(count: usize) -> (TempDir, PathBuf) {
    let (home, workspace) = home_with_workspace();
    profile(
        &home,
        &format!("{RW_WORKSPACE}[[mounts.scan]]\nroot = \"${{workspace}}\"\nnames = [\".env*\"]\n"),
    );
    // Not empty: a hidden file reads empty, so its content tells the two apart.
    for index in 0..count {
        home.write(format!("ws/.env.{index}"), "secret");
    }
    (home, workspace)
}

/// The built binary under a soft limit of 1024 open files, running `script` with
/// `/bin/sh -c` inside the isolation of `home`'s profile.
fn run_script_under_soft_limit_1024(home: &TempDir, workspace: &Path, script: &str) -> Output {
    let mut command = binary(home.path());
    command.current_dir(workspace);
    run_command_with_soft_fd_limit(
        command,
        1024,
        [
            "--workspace",
            workspace.to_str().unwrap(),
            "--",
            "/bin/sh",
            "-c",
            script,
        ],
    )
}

// @kotowari[REQ-309]
#[test]
fn the_isolated_process_inherits_the_raised_soft_limit() {
    // The limit is raised whether or not it is needed, so the same input gives the same
    // result: inside, the soft limit equals the hard limit.
    let (home, workspace) = home_with_workspace();

    let output = run_script_under_soft_limit_1024(&home, &workspace, "ulimit -Sn; ulimit -Hn");

    let stdout = assert_ran_clean(&output);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{}", output_report(&output));
    assert_eq!(lines[0], lines[1], "{}", output_report(&output));
    // Lowering the soft limit to 1024 keeps the hard limit this process has, whatever it is.
    assert_eq!(
        lines[1],
        open_files_hard_limit().to_string(),
        "{}",
        output_report(&output)
    );
}

/// This process's hard limit on open files.
fn open_files_hard_limit() -> libc::rlim_t {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    assert_eq!(
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
        0
    );
    limit.rlim_max
}

// A `bwrap` that passes the lookup on PATH but cannot be executed fails while kakoi is
// still running, so kakoi reports it.
// @kotowari[REQ-401, EX-755]
#[test]
fn a_bwrap_that_cannot_be_executed_is_a_bwrap_diagnostic() {
    let (home, workspace) = home_with_workspace();
    let tools = home.path().join("tools");
    home.write_executable("tools/bwrap", "#!/nonexistent/interpreter\n");
    let mut paths = vec![tools];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));

    let output = binary(home.path())
        .env("PATH", std::env::join_paths(paths).unwrap())
        .current_dir(&workspace)
        .args(["--", "/bin/true"])
        .output()
        .unwrap();

    assert_diagnostic(&output, 125, "bwrap");
}

// @kotowari[REQ-401, EX-756]
#[test]
fn a_command_that_cannot_be_executed_inside_fails_at_exec_with_bwrap_status() {
    let (home, workspace) = home_with_workspace();
    let tool = home.write_executable("tools/tool", "#!/nonexistent/interpreter\n");

    let through_kakoi = binary(home.path())
        .args([
            "--workspace",
            workspace.to_str().unwrap(),
            "--",
            tool.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    // The same environment as `binary()` gives the product, so that the two exec-failure
    // lines are compared under the same locale.
    let mut bwrap_alone = Command::new("bwrap");
    bwrap_alone.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        bwrap_alone.env("PATH", path);
    }
    let bwrap_alone = bwrap_alone
        .args(["--ro-bind", "/", "/", "--"])
        .arg(&tool)
        .output()
        .unwrap();

    let report = format!(
        "{}\nbwrap alone: {}",
        output_report(&through_kakoi),
        output_report(&bwrap_alone)
    );
    assert_ne!(bwrap_alone.status.code(), Some(0), "{report}");
    assert_eq!(
        through_kakoi.status.code(),
        bwrap_alone.status.code(),
        "{report}"
    );
    assert!(through_kakoi.stdout.is_empty(), "{report}");
    assert_eq!(through_kakoi.stderr, bwrap_alone.stderr, "{report}");
}

/// A home whose profile hides `hidden` and whose `hidden/bin` holds the executable `name`,
/// with the directory `hidden/bin` returned.
fn hidden_tool(home: &TempDir, name: &str) -> PathBuf {
    home.write_executable(format!("hidden/bin/{name}"), "#!/bin/sh\necho hidden\n");
    let hidden = home.path().join("hidden");
    profile(
        home,
        &format!("{RW_WORKSPACE}hide = [\"{}\"]\n", hidden.display()),
    );
    hidden.join("bin")
}

/// Runs the built binary on `workspace` with `PATH` set to `path` and `command`.
fn run_with_path(home: &TempDir, workspace: &Path, path: &OsStr, command: &[&OsStr]) -> Output {
    binary(home.path())
        .env("PATH", path)
        .arg("--workspace")
        .arg(workspace)
        .arg("--")
        .args(command)
        .output()
        .unwrap()
}

// @kotowari[REQ-260, EX-504]
#[test]
fn a_hidden_candidate_on_path_is_passed_over_for_a_later_one() {
    let (home, workspace) = home_with_workspace();
    let hidden = hidden_tool(&home, "kakoi-test-tool");
    home.write_executable("visible/kakoi-test-tool", "#!/bin/sh\necho visible\n");
    let path = std::env::join_paths(
        [hidden, home.path().join("visible")]
            .into_iter()
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();

    let output = run_with_path(&home, &workspace, &path, &[OsStr::new("kakoi-test-tool")]);

    assert_eq!(output.status.code(), Some(0), "{}", output_report(&output));
    assert_eq!(output.stdout, b"visible\n", "{}", output_report(&output));
}

// @kotowari[REQ-260, EX-955]
#[test]
fn a_name_found_only_in_a_hidden_place_is_not_found() {
    let (home, workspace) = home_with_workspace();
    let hidden = hidden_tool(&home, "kakoi-test-tool");
    let path = std::env::join_paths(
        std::iter::once(hidden).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();

    let output = run_with_path(&home, &workspace, &path, &[OsStr::new("kakoi-test-tool")]);

    let diagnostic = assert_diagnostic(&output, 127, "command not found");
    assert_eq!(diagnostic, "kakoi: command not found: kakoi-test-tool\n");
}

// @kotowari[REQ-260, EX-956]
#[test]
fn a_command_given_by_a_path_in_a_hidden_place_is_not_found() {
    let (home, workspace) = home_with_workspace();
    let tool = hidden_tool(&home, "tool").join("tool");
    let path = std::env::var_os("PATH").unwrap();

    let output = run_with_path(&home, &workspace, &path, &[tool.as_os_str()]);

    let diagnostic = assert_diagnostic(&output, 127, "command not found");
    assert_eq!(
        diagnostic,
        format!("kakoi: command not found: {}\n", tool.display())
    );
}

/// A home whose profile hides `hidden`, where `hidden/lnk` is a link to the visible
/// directory `visible` holding the executable `name`; returns `hidden/lnk`.
fn hidden_link_to_a_visible_tool(home: &TempDir, name: &str) -> PathBuf {
    home.write_executable(
        format!("visible/{name}"),
        "#!/bin/sh\necho through the link\n",
    );
    let hidden = home.path().join("hidden");
    std::fs::create_dir(&hidden).unwrap();
    std::os::unix::fs::symlink(home.path().join("visible"), hidden.join("lnk")).unwrap();
    profile(
        home,
        &format!("{RW_WORKSPACE}hide = [\"{}\"]\n", hidden.display()),
    );
    hidden.join("lnk")
}

// @kotowari[REQ-260, EX-960]
#[test]
fn a_candidate_through_a_link_in_a_hidden_place_is_passed_over() {
    let (home, workspace) = home_with_workspace();
    let link = hidden_link_to_a_visible_tool(&home, "kakoi-test-tool");
    home.write_executable("later/kakoi-test-tool", "#!/bin/sh\necho later\n");
    let path = std::env::join_paths(
        [link, home.path().join("later")]
            .into_iter()
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();

    let output = run_with_path(&home, &workspace, &path, &[OsStr::new("kakoi-test-tool")]);

    assert_eq!(output.status.code(), Some(0), "{}", output_report(&output));
    assert_eq!(output.stdout, b"later\n", "{}", output_report(&output));
}

// @kotowari[REQ-260]
#[test]
fn a_command_given_by_a_path_through_a_link_in_a_hidden_place_is_not_found() {
    let (home, workspace) = home_with_workspace();
    let tool = hidden_link_to_a_visible_tool(&home, "tool").join("tool");
    let path = std::env::var_os("PATH").unwrap();

    let output = run_with_path(&home, &workspace, &path, &[tool.as_os_str()]);

    assert_diagnostic(&output, 127, "command not found");
}

// @kotowari[REQ-264]
#[test]
fn a_command_on_path_inside_an_rw_item_is_started_without_a_placement_check() {
    let (home, workspace) = home_with_workspace();
    std::fs::create_dir(workspace.join("bin")).unwrap();
    common::write_executable(
        &workspace.join("bin/kakoi-test-tool"),
        "#!/bin/sh\necho from the workspace\n",
    );
    let path = std::env::join_paths(
        std::iter::once(workspace.join("bin"))
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();

    let output = run_with_path(&home, &workspace, &path, &[OsStr::new("kakoi-test-tool")]);

    assert_eq!(output.status.code(), Some(0), "{}", output_report(&output));
    assert_eq!(
        output.stdout,
        b"from the workspace\n",
        "{}",
        output_report(&output)
    );
}

// @kotowari[REQ-287, EX-523]
#[test]
fn two_concurrent_launches_both_pass_their_status_through() {
    // The runs meet in the workspace: the second ends only once the first is running, and
    // the first only once the test releases it after the second has ended, so the two
    // overlap and the end of one does not stop the other. Each wait is bounded by 30 s, and
    // a run whose wait runs out ends with 98 instead of its own status.
    let (home, workspace) = home_with_workspace();
    let running = workspace.join("first-running");
    let release = workspace.join("release");
    let wait_for = |path: &Path| {
        format!(
            "i=0; while [ ! -e '{0}' ] && [ $i -lt 3000 ]; do sleep 0.01; i=$((i+1)); done; \
             [ -e '{0}' ] || exit 98",
            path.display()
        )
    };
    let start = |script: String| {
        binary(home.path())
            .args([
                "--workspace",
                workspace.to_str().unwrap(),
                "--",
                "/bin/sh",
                "-c",
                &script,
            ])
            .spawn()
            .unwrap()
    };

    let mut first = start(format!(
        "touch '{}'; {}; exit 5",
        running.display(),
        wait_for(&release)
    ));
    let mut second = start(format!("{}; exit 6", wait_for(&running)));

    assert_eq!(second.wait().unwrap().code(), Some(6));
    assert!(
        first.try_wait().unwrap().is_none(),
        "the first run ended before the second"
    );
    std::fs::write(&release, "").unwrap();
    assert_eq!(first.wait().unwrap().code(), Some(5));
}

// @kotowari[REQ-173]
#[test]
fn a_worktree_at_home_exits_125() {
    let (home, workspace) = home_with_workspace();
    let status = Command::new("git")
        .args(["init", "-q"])
        .arg(home.path())
        .status()
        .unwrap();
    assert!(status.success());

    let output = run_inside(home.path(), &workspace, "exit 0");

    assert_diagnostic(&output, 125, "path");
}

// @kotowari[REQ-173, EX-349]
#[test]
fn a_cwd_inside_a_hide_exits_125() {
    let (home, workspace) = home_with_workspace();
    let boxed = home.path().join("box");
    std::fs::create_dir(&boxed).unwrap();
    profile(
        &home,
        &format!("{RW_WORKSPACE}hide = [\"{}\"]\n", boxed.display()),
    );

    let output = binary(home.path())
        .current_dir(&boxed)
        .args([
            "--workspace",
            workspace.to_str().unwrap(),
            "--",
            "/bin/true",
        ])
        .output()
        .unwrap();

    assert_diagnostic(&output, 125, "path");
}

/// Every entry under `root` except `ws` and the profile, as (relative path, kind, size).
fn tree_snapshot(root: &Path) -> Vec<(PathBuf, String, u64)> {
    fn walk(root: &Path, dir: &Path, into: &mut Vec<(PathBuf, String, u64)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(Result::unwrap)
            .collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            if relative == Path::new("ws") || relative == Path::new(".config/kakoi/profile") {
                continue;
            }
            let metadata = std::fs::symlink_metadata(&path).unwrap();
            let kind = format!("{:?}", metadata.file_type());
            into.push((relative, kind, metadata.len()));
            if metadata.is_dir() {
                walk(root, &path, into);
            }
        }
    }
    let mut snapshot = Vec::new();
    walk(root, root, &mut snapshot);
    snapshot
}

// @kotowari[REQ-169]
#[test]
fn a_launch_leaves_the_host_tree_unchanged() {
    let (home, workspace) = home_with_workspace();
    home.write(".config/kakoi/secrets/token", "FAKE\n");
    home.write("cache/.keep", "");
    home.write("notes/a.md", "");
    home.write("ws/.env", "X=1\n");
    home.write("ws/sub/.env.local", "Y=2\n");
    profile(
        &home,
        "[mounts]\nrw = [\"${workspace}\", \"~/cache\"]\nro = [\"~/notes\"]\n\
         hide = [\"~/notes/a.md\", \"~/missing\"]\n\
         [[mounts.scan]]\nroot = \"${worktree}\"\nnames = [\".env\", \".env.*\"]\n\
         [secrets]\nTOKEN = \"${config_dir}/secrets/token\"\n",
    );
    let before = tree_snapshot(home.path());

    let output = run_inside(home.path(), &workspace, "exit 0");

    assert_ran_clean(&output);
    assert_eq!(tree_snapshot(home.path()), before);
}

// @kotowari[REQ-172]
#[test]
fn a_hidden_ancestor_does_not_hide_the_rw_worktree() {
    // Scene 1 of specification section 6.4: `/mnt/c` hidden, the worktree in it `rw`.
    let home = TempDir::new();
    home.write("box/other/secret.txt", "s\n");
    let workspace = home.path().join("box/proj");
    std::fs::create_dir(&workspace).unwrap();
    profile(
        &home,
        &format!(
            "[mounts]\nrw = [\"${{worktree}}\"]\nhide = [\"{}\"]\n",
            home.path().join("box").display()
        ),
    );

    let output = run_inside(
        home.path(),
        &workspace,
        "test ! -e ../other && echo written > from-inside && cat from-inside",
    );

    assert_eq!(assert_ran_clean(&output), "written\n");
    assert_eq!(
        std::fs::read_to_string(workspace.join("from-inside")).unwrap(),
        "written\n"
    );
}

// @kotowari[REQ-172]
#[test]
fn an_ro_file_inside_an_rw_directory_is_read_only() {
    // Scene 2: `~/.codex` rw, `~/.codex/AGENTS.md` ro.
    let (home, workspace) = home_with_workspace();
    home.write(".codex/AGENTS.md", "keep\n");
    profile(
        &home,
        "[mounts]\nrw = [\"${workspace}\", \"~/.codex\"]\nro = [\"~/.codex/AGENTS.md\"]\n",
    );

    let output = run_inside(
        home.path(),
        &workspace,
        "if echo changed > ~/.codex/AGENTS.md; then echo agents-writable; fi; \
     echo other > ~/.codex/other && echo other-written",
    );

    assert_eq!(assert_ran_clean(&output), "other-written\n");
    assert_eq!(
        std::fs::read_to_string(home.path().join(".codex/AGENTS.md")).unwrap(),
        "keep\n"
    );
    assert_eq!(
        std::fs::read_to_string(home.path().join(".codex/other")).unwrap(),
        "other\n"
    );
}

// @kotowari[REQ-172]
#[test]
fn a_scanned_env_file_reads_empty() {
    // Scene 3: the worktree rw, `.env` files found by the scan hidden. Two of them, so
    // the launch carries more than one data descriptor.
    let (home, workspace) = home_with_workspace();
    home.write("ws/.env", "SECRET=x\n");
    home.write("ws/sub/.env.local", "SECRET=y\n");
    home.write("ws/sub/keep.txt", "kept\n");
    profile(
        &home,
        &format!(
            "{RW_WORKSPACE}[[mounts.scan]]\nroot = \"${{worktree}}\"\nnames = [\".env\", \".env.*\"]\n"
        ),
    );

    let output = run_inside(
        home.path(),
        &workspace,
        "wc -c < .env; wc -c < sub/.env.local; cat sub/keep.txt",
    );

    assert_eq!(assert_ran_clean(&output), "0\n0\nkept\n");
    assert_eq!(
        std::fs::read_to_string(workspace.join(".env")).unwrap(),
        "SECRET=x\n"
    );
}

// @kotowari[REQ-172]
#[test]
fn the_shared_tmp_subdirectory_is_visible_inside_an_empty_tmp() {
    // Scene 4: `/tmp` hidden, one directory under it rw. The scene names `/tmp`, and
    // `TempDir::new` follows `TMPDIR`, which may point elsewhere: so the workspace that
    // stands in for `/tmp/kakoi` is placed under `/tmp` explicitly, beside a
    // marker that only the hiding of `/tmp` can make invisible (the root is `ro` bound).
    // Nothing on the host outside the temporary directories is touched.
    let home = TempDir::new();
    let shared = TempDir::under(Path::new("/tmp"));
    let marker = shared.write("marker", "");
    let workspace = shared.path().join("ws");
    std::fs::create_dir(&workspace).unwrap();
    profile(&home, &format!("{RW_WORKSPACE}hide = [\"/tmp\"]\n"));

    let output = run_inside(
        home.path(),
        &workspace,
        &format!(
            "test ! -e {} && ls /tmp && echo shared > shared.txt",
            marker.display()
        ),
    );

    assert_eq!(
        assert_ran_clean(&output),
        format!("{}\n", shared.path().file_name().unwrap().to_str().unwrap())
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("shared.txt")).unwrap(),
        "shared\n"
    );
}

// @kotowari[REQ-172]
#[test]
fn a_scanned_file_under_an_rw_cache_reads_empty() {
    // Scene 5: `~/.cache` rw, `~/.cache/x/.env` hidden by the scan.
    let (home, workspace) = home_with_workspace();
    home.write(".cache/x/.env", "SECRET=z\n");
    profile(
        &home,
        "[mounts]\nrw = [\"${workspace}\", \"~/.cache\"]\n\
         [[mounts.scan]]\nroot = \"~/.cache\"\nnames = [\".env\"]\n",
    );

    let output = run_inside(
        home.path(),
        &workspace,
        "wc -c < ~/.cache/x/.env; echo new > ~/.cache/x/other && cat ~/.cache/x/other",
    );

    assert_eq!(assert_ran_clean(&output), "0\nnew\n");
}

// @kotowari[REQ-167]
#[test]
fn rename_onto_an_rw_file_fails_but_in_place_writes_work() {
    let (home, workspace) = home_with_workspace();
    home.write("d/state.json", "{}\n");
    profile(
        &home,
        "[mounts]\nrw = [\"${workspace}\", \"~/d\"]\nrw-file = [\"~/d/state.json\"]\n",
    );

    let output = run_inside(
        home.path(),
        &workspace,
        "echo replaced > ~/d/state.json.tmp; \
     if mv ~/d/state.json.tmp ~/d/state.json 2>/dev/null; then echo renamed; fi; \
     printf 'appended\\n' >> ~/d/state.json && echo in-place",
    );

    assert_eq!(assert_ran_clean(&output), "in-place\n");
    assert_eq!(
        std::fs::read_to_string(home.path().join("d/state.json")).unwrap(),
        "{}\nappended\n"
    );
}

// @kotowari[REQ-167]
#[test]
fn a_host_socket_visible_read_only_is_connectable() {
    let (home, workspace) = home_with_workspace();
    let socket_path = home.path().join("sockets/echo.sock");
    std::fs::create_dir(socket_path.parent().unwrap()).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(&socket_path).unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0; 5];
        std::io::Read::read_exact(&mut stream, &mut buffer).unwrap();
        std::io::Write::write_all(&mut stream, &buffer).unwrap();
    });

    let output = run_inside(
        home.path(),
        &workspace,
        &format!(
            "/usr/bin/python3 -c \"\
         import socket; s = socket.socket(socket.AF_UNIX); \
         s.connect('{}'); s.sendall(b'hello'); print(s.recv(5).decode())\"",
            socket_path.display()
        ),
    );

    assert_eq!(assert_ran_clean(&output), "hello\n");
    server.join().unwrap();
}

// @kotowari[REQ-388, EX-167, EX-716]
#[test]
fn network_none_has_no_route() {
    let (home, workspace) = home_with_workspace();
    profile(
        &home,
        &format!("{RW_WORKSPACE}[network]\nmode = \"none\"\n"),
    );

    // 192.0.2.1 is TEST-NET-1: never routed, so nothing is contacted even by mistake.
    let output = run_inside(
        home.path(),
        &workspace,
        "/usr/bin/python3 -c \"\
     import socket, errno; s = socket.socket(); s.settimeout(5)\n\
     try:\n    s.connect(('192.0.2.1', 80)); print('connected')\n\
     except OSError as e:\n    print(e.errno == errno.ENETUNREACH)\"",
    );

    assert_eq!(assert_ran_clean(&output), "True\n");
}

// @kotowari[EX-541]
#[test]
fn the_full_plan_shows_descriptors_as_symbols_not_numbers() {
    let (home, workspace) = home_with_workspace();
    home.write("conf/copied", "content\n");
    home.write("ws/.env", "SECRET=x\n");
    profile(
        &home,
        "[mounts]\nrw = [\"${workspace}\"]\nrw-copy = [\"~/conf\"]\n\
         [[mounts.scan]]\nroot = \"${workspace}\"\nnames = [\".env\"]\n",
    );

    let output = run(
        home.path(),
        [
            "--workspace",
            workspace.to_str().unwrap(),
            "--print-plan=full",
            "--",
            "/bin/true",
        ],
    );

    let report = output_report(&output);
    assert_eq!(output.status.code(), Some(0), "{report}");
    let plan = String::from_utf8(output.stdout).unwrap();
    let words: Vec<&str> = plan.split_whitespace().collect();
    // The bwrap options whose first value is a file descriptor.
    let taking_a_descriptor = ["--seccomp", "--file", "--ro-bind-data", "--bind-data"];
    let descriptors: Vec<&str> = words
        .windows(2)
        .filter(|pair| taking_a_descriptor.contains(&pair[0]))
        .map(|pair| pair[1])
        .collect();
    assert!(descriptors.len() >= 3, "{report}");
    for descriptor in descriptors {
        assert!(
            descriptor.parse::<u64>().is_err(),
            "{descriptor} is a number: {report}"
        );
    }
}

// Specification section 14: every hidden file needs a descriptor; with 1100 of them and
// a soft limit of 1024, the start raises the soft limit to the hard limit first, the
// files are hidden, and the command inherits the raised limit.
// @kotowari[REQ-309, EX-542]
#[test]
fn more_hidden_files_than_the_soft_limit_start_and_the_command_gets_the_raised_limit() {
    let (home, workspace) = home_with_many_env_files(1100);

    let output = run_script_under_soft_limit_1024(
        &home,
        &workspace,
        "test ! -s .env.0 && ulimit -Sn && ulimit -Hn",
    );

    let stdout = assert_ran_clean(&output);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{}", output_report(&output));
    assert_eq!(lines[0], lines[1], "{}", output_report(&output));
    let soft: u64 = lines[0]
        .parse()
        .unwrap_or_else(|_| panic!("{}", output_report(&output)));
    assert!(soft > 1024, "{}", output_report(&output));
}

// @kotowari[REQ-310, EX-543]
#[test]
fn a_fifo_policy_file_is_a_policy_diagnostic_without_waiting() {
    let (home, workspace) = home_with_workspace();
    let fifo = home.path().join("policy.fifo");
    let name = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    // SAFETY: `mkfifo` reads the NUL-terminated path and makes the FIFO.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);

    // Nothing ever opens the FIFO for writing.
    let mut child = binary(home.path())
        .args([
            "--workspace",
            workspace.to_str().unwrap(),
            "--policy-file",
            fifo.to_str().unwrap(),
            "--",
            "/bin/true",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            panic!("kakoi waited on the FIFO");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();

    assert_diagnostic(&output, 125, "policy");
}

// @kotowari[EX-549]
#[test]
fn a_plan_without_a_command_has_no_argv0_and_no_trailing_separator() {
    let (home, workspace) = home_with_workspace();

    let output = run(
        home.path(),
        [
            "--workspace",
            workspace.to_str().unwrap(),
            "--print-plan=json",
        ],
    );

    let report = output_report(&output);
    assert_eq!(output.status.code(), Some(0), "{report}");
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    for argument in plan["bwrap_arguments"].as_array().unwrap() {
        assert_ne!(argument["value"], "--argv0", "{report}");
        assert_ne!(argument["value"], "--", "{report}");
    }
}

// @kotowari[EX-717]
#[test]
fn network_host_reaches_a_listener_on_the_host_loopback() {
    let (home, workspace) = home_with_workspace();
    profile(
        &home,
        &format!("{RW_WORKSPACE}[network]\nmode = \"host\"\n"),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0; 5];
        std::io::Read::read_exact(&mut stream, &mut buffer).unwrap();
        std::io::Write::write_all(&mut stream, &buffer).unwrap();
    });

    let output = run_inside(
        home.path(),
        &workspace,
        &format!(
            "/usr/bin/python3 -c \"\
         import socket; s = socket.create_connection(('127.0.0.1', {port}), timeout=5); \
         s.sendall(b'hello'); print(s.recv(5).decode())\""
        ),
    );

    assert_eq!(assert_ran_clean(&output), "hello\n");
    server.join().unwrap();
}

// A device behind `ro` or `rw-file` is visible but cannot be opened: bwrap's --ro-bind and
// --bind mount it nodev. The devices are /dev/null bound over files in a private namespace.
// @kotowari[REQ-167, EX-966]
#[test]
fn devices_named_by_ro_and_rw_file_are_visible_but_cannot_be_opened() {
    let (home, workspace) = home_with_workspace();
    std::fs::write(workspace.join("ro-device"), "").unwrap();
    std::fs::write(workspace.join("rw-device"), "").unwrap();
    profile(
        &home,
        &format!(
            "{RW_WORKSPACE}ro = [{:?}]\nrw-file = [{:?}]\n",
            workspace.join("ro-device").to_str().unwrap(),
            workspace.join("rw-device").to_str().unwrap(),
        ),
    );
    let script = "for device in ro-device rw-device; do \
        test -c $device && ! (: >$device) 2>/dev/null && ! (: <$device) 2>/dev/null \
        && echo $device; done";
    let output = Command::new("unshare")
        .args(["--user", "--map-root-user", "--mount", "/bin/sh", "-c"])
        .arg(
            "mount --bind /dev/null ro-device && mount --bind /dev/null rw-device \
             && exec \"$0\" --workspace \"$PWD\" -- /bin/sh -c \"$1\"",
        )
        .arg(env!("CARGO_BIN_EXE_kakoi"))
        .arg(script)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .current_dir(&workspace)
        .output()
        .unwrap();
    assert_eq!(assert_ran_clean(&output), "ro-device\nrw-device\n");
}
