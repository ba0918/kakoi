use super::*;

// Mount items (specification: `docs/ir/core/core-mounts.md`).

/// The JSON plan of `home`'s profile with the workspace at `workspace`, after checking the
/// binary exited 0.
fn json_plan(home: &TempDir, workspace: &Path) -> serde_json::Value {
    let output = binary(home.path())
        .current_dir(workspace)
        .args([
            "--workspace",
            workspace.to_str().unwrap(),
            "--print-plan=json",
            "--",
            "/bin/true",
        ])
        .output()
        .unwrap();
    printed_plan(&output)
}

/// The position of the item mounted at `path` in the mount order of `plan`.
fn mount_position(plan: &serde_json::Value, path: &Path) -> usize {
    plan["mounts"]
        .as_array()
        .unwrap()
        .iter()
        .position(|item| item["path"] == path.to_str().unwrap())
        .unwrap_or_else(|| panic!("nothing is mounted at {}: {plan}", path.display()))
}

// @kotowari[EX-336]
#[test]
fn an_rw_directory_is_written_through_to_the_host() {
    let (home, workspace) = home_with_workspace();
    std::fs::create_dir(home.path().join("data")).unwrap();
    profile(&home, "[mounts]\nrw = [\"${workspace}\", \"~/data\"]\n");

    let output = run_inside(
        home.path(),
        &workspace,
        "echo inside > ~/data/made && echo done",
    );

    assert_eq!(assert_ran_clean(&output), "done\n");
    assert_eq!(
        std::fs::read_to_string(home.path().join("data/made")).unwrap(),
        "inside\n"
    );
}

// @kotowari[EX-337]
#[test]
fn rw_on_a_regular_file_is_a_path_diagnostic_pointing_to_rw_file() {
    let (home, workspace) = home_with_workspace();
    home.write("state.json", "{}\n");
    profile(
        &home,
        "[mounts]\nrw = [\"${workspace}\", \"~/state.json\"]\n",
    );

    let output = run_inside(home.path(), &workspace, "exit 0");

    let diagnostic = assert_diagnostic(&output, 125, "path");
    assert!(diagnostic.contains("rw-file"), "{diagnostic}");
}

// @kotowari[EX-338]
#[test]
fn a_file_in_an_rw_copy_directory_is_renamed_inside_only() {
    let (home, workspace) = home_with_workspace();
    home.write("conf/before", "host\n");
    profile(
        &home,
        "[mounts]\nrw = [\"${workspace}\"]\nrw-copy = [\"~/conf\"]\n",
    );

    let output = run_inside(
        home.path(),
        &workspace,
        "mv ~/conf/before ~/conf/after && test ! -e ~/conf/before && cat ~/conf/after",
    );

    assert_eq!(assert_ran_clean(&output), "host\n");
    assert_eq!(
        std::fs::read_to_string(home.path().join("conf/before")).unwrap(),
        "host\n"
    );
    assert!(home.path().join("conf/after").symlink_metadata().is_err());
}

// @kotowari[EX-340]
#[test]
fn an_item_is_mounted_at_the_real_path_behind_its_link() {
    let (home, workspace) = home_with_workspace();
    let real = home.path().join("real");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, home.path().join("link")).unwrap();
    profile(&home, &format!("{RW_WORKSPACE}ro = [\"~/link\"]\n"));

    let plan = json_plan(&home, &workspace);

    let real = real.canonicalize().unwrap();
    assert_eq!(directives_at(&plan, &real), ["ro"], "{plan}");
    assert!(
        directives_at(&plan, &home.path().join("link")).is_empty(),
        "{plan}"
    );
}

// @kotowari[EX-341]
#[test]
fn a_hide_whose_target_does_not_exist_is_skipped_with_a_reason_and_not_created() {
    let (home, workspace) = home_with_workspace();
    profile(&home, &format!("{RW_WORKSPACE}hide = [\"~/missing\"]\n"));

    let plan = json_plan(&home, &workspace);
    let output = run_inside(home.path(), &workspace, "exit 0");

    let skipped = plan["skipped_mounts"].as_array().unwrap();
    let entry = skipped
        .iter()
        .find(|entry| entry["directive"] == "hide" && entry["written"] == "~/missing")
        .unwrap_or_else(|| panic!("the hide is not skipped: {plan}"));
    assert!(
        !entry["reason"].as_str().unwrap_or_default().is_empty(),
        "{plan}"
    );
    assert_ran_clean(&output);
    assert!(home.path().join("missing").symlink_metadata().is_err());
}

// @kotowari[EX-342]
#[test]
fn the_secrets_directory_of_the_configuration_directory_is_hidden() {
    let (home, workspace) = home_with_workspace();
    home.write(".config/kakoi/secrets/unreferenced", "FAKE\n");

    let plan = json_plan(&home, &workspace);

    let secrets = home
        .path()
        .join(".config/kakoi/secrets")
        .canonicalize()
        .unwrap();
    assert_eq!(directives_at(&plan, &secrets), ["hide"], "{plan}");
}

// @kotowari[EX-343]
#[test]
fn a_scanned_link_to_a_directory_is_not_hidden() {
    let (home, workspace) = home_with_workspace();
    let target = home.path().join("target");
    std::fs::create_dir(&target).unwrap();
    std::os::unix::fs::symlink(&target, workspace.join(".env")).unwrap();
    // A regular file of the same name, so that the scan is seen hiding what it should.
    std::fs::create_dir(workspace.join("sub")).unwrap();
    std::fs::write(workspace.join("sub/.env"), "").unwrap();
    profile(
        &home,
        &format!("{RW_WORKSPACE}[[mounts.scan]]\nroot = \"${{workspace}}\"\nnames = [\".env\"]\n"),
    );

    let plan = json_plan(&home, &workspace);

    let hidden: Vec<&serde_json::Value> = plan["mounts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["directive"] == "hide")
        .collect();
    assert_eq!(hidden.len(), 1, "{plan}");
    assert!(
        hidden[0]["path"].as_str().unwrap().ends_with("/sub/.env"),
        "{plan}"
    );
}

// @kotowari[EX-344]
#[test]
fn a_generated_hide_replaces_a_written_ro_on_the_same_real_path() {
    let (home, workspace) = home_with_workspace();
    let env_file = home.write("ws/.env", "SECRET=x\n");
    profile(
        &home,
        "[mounts]\nrw = [\"${workspace}\"]\nro = [\"${workspace}/.env\"]\n\
         [[mounts.scan]]\nroot = \"${workspace}\"\nnames = [\".env\"]\n",
    );

    let plan = json_plan(&home, &workspace);

    assert_eq!(
        directives_at(&plan, &env_file.canonicalize().unwrap()),
        ["hide"],
        "{plan}"
    );
}

// @kotowari[EX-345]
#[test]
fn a_scan_root_under_an_rw_the_generation_will_hide_is_checked_against_the_rw() {
    let (home, workspace) = home_with_workspace();
    let root = home.path().join(".config/kakoi/secrets/sub");
    std::fs::create_dir_all(&root).unwrap();
    profile(
        &home,
        &format!(
            "[mounts]\nrw = [\"${{workspace}}\", \"${{config_dir}}/secrets\"]\n\
             [[mounts.scan]]\nroot = \"{}\"\nnames = [\".env\"]\n",
            root.display()
        ),
    );

    let output = run_inside(home.path(), &workspace, "exit 0");

    let diagnostic = assert_diagnostic(&output, 125, "path");
    assert!(diagnostic.contains(root.to_str().unwrap()), "{diagnostic}");
}

// @kotowari[EX-346]
#[test]
fn a_narrower_rw_is_mounted_after_the_hide_around_it() {
    let (home, workspace) = home_with_workspace();
    let wide = home.path().join("t");
    let narrow = wide.join("kakoi");
    std::fs::create_dir_all(&narrow).unwrap();
    profile(
        &home,
        &format!(
            "[mounts]\nrw = [\"${{workspace}}\", \"{}\"]\nhide = [\"{}\"]\n",
            narrow.display(),
            wide.display()
        ),
    );

    let plan = json_plan(&home, &workspace);

    let (wide, narrow) = (wide.canonicalize().unwrap(), narrow.canonicalize().unwrap());
    assert_eq!(directives_at(&plan, &wide), ["hide"], "{plan}");
    assert_eq!(directives_at(&plan, &narrow), ["rw"], "{plan}");
    assert!(
        mount_position(&plan, &wide) < mount_position(&plan, &narrow),
        "{plan}"
    );
}

// @kotowari[EX-347]
#[test]
fn siblings_are_mounted_in_the_byte_order_of_their_real_paths() {
    let (home, workspace) = home_with_workspace();
    let first = home.path().join("a");
    let second = home.path().join("b");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    profile(&home, &format!("{RW_WORKSPACE}ro = [\"~/b\", \"~/a\"]\n"));

    let plan = json_plan(&home, &workspace);

    assert!(
        mount_position(&plan, &first.canonicalize().unwrap())
            < mount_position(&plan, &second.canonicalize().unwrap()),
        "{plan}"
    );
}

// @kotowari[EX-348]
#[test]
fn a_work_place_under_rw_copy_only_warns_and_starts() {
    let (home, workspace) = home_with_workspace();
    profile(&home, "[mounts]\nrw-copy = [\"${workspace}\"]\n");

    let output = run_inside(home.path(), &workspace, "echo ran");

    let report = output_report(&output);
    assert_eq!(output.status.code(), Some(0), "{report}");
    assert_eq!(output.stdout, b"ran\n", "{report}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(stderr.lines().count(), 1, "{report}");
    assert!(stderr.starts_with("kakoi: warning: "), "{report}");
}

/// Makes a chain of `count` symbolic links in `dir`, `l0` to `l1` and so on, the last one
/// pointing at `target`, and returns `l0`: a path that takes `count` links to resolve.
fn chain_of_links(dir: &Path, count: usize, target: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    for index in 0..count {
        let next = if index + 1 == count {
            target.to_path_buf()
        } else {
            dir.join(format!("l{}", index + 1))
        };
        std::os::unix::fs::symlink(next, dir.join(format!("l{index}"))).unwrap();
    }
    dir.join("l0")
}

// @kotowari[EX-546, REQ-313]
#[test]
fn a_written_item_behind_more_than_40_links_is_skipped_as_having_no_real_path() {
    let (home, workspace) = home_with_workspace();
    let real = home.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let forty = chain_of_links(&home.path().join("forty"), 40, &real);
    let forty_one = chain_of_links(&home.path().join("forty-one"), 41, &real);

    for (start, reached) in [(&forty, true), (&forty_one, false)] {
        profile(
            &home,
            &format!("{RW_WORKSPACE}ro = [\"{}\"]\n", start.display()),
        );

        let plan = json_plan(&home, &workspace);

        let mounted = directives_at(&plan, &real.canonicalize().unwrap()) == ["ro"];
        let skipped = plan["skipped_mounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| {
                entry["written"] == start.to_str().unwrap()
                    && !entry["reason"].as_str().unwrap_or_default().is_empty()
            });
        assert_eq!((mounted, skipped), (reached, !reached), "{plan}");
    }
}

// @kotowari[REQ-313]
#[test]
fn a_workspace_or_path_prepend_entry_behind_more_than_40_links_counts_as_missing() {
    let (home, workspace) = home_with_workspace();
    let bin = workspace.join("bin");
    std::fs::create_dir(&bin).unwrap();

    // The workspace: 40 links resolve, 41 are a workspace that does not exist.
    for (count, resolves) in [(40, true), (41, false)] {
        let start = chain_of_links(&home.path().join(format!("ws{count}")), count, &workspace);
        let output = binary(home.path())
            .current_dir(&workspace)
            .args(["--workspace", start.to_str().unwrap(), "--print-plan=json"])
            .output()
            .unwrap();
        if resolves {
            assert_eq!(output.status.code(), Some(0), "{}", output_report(&output));
        } else {
            assert_diagnostic(&output, 125, "path");
        }
    }

    // A protected path: behind 40 links the resolution reaches the `rw` workspace and is
    // refused; behind 41 it stops before it, and the entry is skipped as missing.
    for (count, reaches_the_workspace) in [(40, true), (41, false)] {
        let start = chain_of_links(&home.path().join(format!("bin{count}")), count, &bin);
        profile(
            &home,
            &format!(
                "{RW_WORKSPACE}[env]\npath-prepend = [\"{}\"]\n",
                start.display()
            ),
        );
        let output = binary(home.path())
            .current_dir(&workspace)
            .args([
                "--workspace",
                workspace.to_str().unwrap(),
                "--print-plan=json",
            ])
            .output()
            .unwrap();
        if reaches_the_workspace {
            assert_diagnostic(&output, 125, "path");
        } else {
            let report = output_report(&output);
            assert_eq!(output.status.code(), Some(0), "{report}");
            let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(
                plan["skipped_paths"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["written"] == start.to_str().unwrap()),
                "{report}"
            );
        }
    }
}

// @kotowari[REQ-313]
#[test]
fn a_protected_path_behind_more_than_40_links_is_checked_up_to_where_it_stopped() {
    // `l1` of the 41 links sits in the `rw` workspace and is followed second; the rest sit
    // outside every writable item. The resolution stops before the 41st link, but what it
    // referenced until then is still checked.
    let (home, workspace) = home_with_workspace();
    let outside = home.path().join("outside");
    let inside = workspace.join("mid");
    std::fs::create_dir(&outside).unwrap();
    std::fs::create_dir(&inside).unwrap();
    let target = home.path().join("elsewhere");
    std::fs::create_dir(&target).unwrap();
    let place = |index: usize| {
        if index == 1 {
            inside.join(format!("l{index}"))
        } else {
            outside.join(format!("l{index}"))
        }
    };
    for index in 0..41 {
        let next = if index == 40 {
            target.clone()
        } else {
            place(index + 1)
        };
        std::os::unix::fs::symlink(next, place(index)).unwrap();
    }
    profile(
        &home,
        &format!(
            "{RW_WORKSPACE}[env]\npath-prepend = [\"{}\"]\n",
            place(0).display()
        ),
    );

    let output = binary(home.path())
        .current_dir(&workspace)
        .args([
            "--workspace",
            workspace.to_str().unwrap(),
            "--print-plan=json",
        ])
        .output()
        .unwrap();

    let diagnostic = assert_diagnostic(&output, 125, "path");
    assert!(
        diagnostic.contains(place(1).to_str().unwrap()),
        "{diagnostic}"
    );
}
