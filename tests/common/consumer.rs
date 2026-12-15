use std::path::Path;
use std::process::{Command, Output};

pub fn check(dependency: &str, name: &str, source: &str) -> Output {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let abi = std::env::consts::ARCH;
    let libc = if cfg!(target_env = "musl") {
        "musl"
    } else {
        "gnu"
    };
    let target = root.join(format!("target/consumer-{dependency}-{abi}-{libc}"));
    let directory = target.join(name);
    std::fs::create_dir_all(directory.join("src")).unwrap();
    let path = root.join("crates").join(dependency);
    std::fs::write(
        directory.join("Cargo.toml"),
        format!(
            "[workspace]\n[package]\nname='consumer-{name}'\nversion='0.0.0'\nedition='2021'\n\
             [dependencies]\n{dependency}={{path={path:?}}}\n"
        ),
    )
    .unwrap();
    std::fs::write(directory.join("src/main.rs"), source).unwrap();
    // A fresh resolution can reject yanked versions. Cargo must still adapt the
    // workspace lockfile to the fixture's own package and dependency subset.
    std::fs::copy(root.join("Cargo.lock"), directory.join("Cargo.lock")).unwrap();
    Command::new(env!("CARGO"))
        .args(["check", "--offline", "--manifest-path"])
        .arg(directory.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", target.join("build"))
        .output()
        .unwrap()
}
