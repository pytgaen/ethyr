use std::{env, fmt::Write, fs, path::PathBuf, process::Command};

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.lock");
    println!("cargo:rerun-if-changed=Cargo.toml");
    // Follow both symbolic and detached HEADs, including linked worktrees.
    let mut git_paths = vec!["HEAD".to_owned(), "packed-refs".to_owned()];
    if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
        git_paths.push(branch);
    }
    for path in git_paths {
        if let Some(path) = git(&["rev-parse", "--git-path", &path])
            && std::path::Path::new(&path).exists()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }

    let commit = git(&["rev-parse", "--short=7", "HEAD"]).unwrap_or_else(|| "unknown".to_owned());
    let mut version = format!(
        "v{}\n  Commit    {commit}\n  Platform  {}\n  License   {}\n\n  Components\n",
        env::var("CARGO_PKG_VERSION").unwrap(),
        env::var("TARGET").unwrap(),
        env::var("CARGO_PKG_LICENSE").unwrap(),
    );

    if let (Ok(lock_raw), Ok(manifest_raw)) = (
        fs::read_to_string("Cargo.lock"),
        fs::read_to_string("Cargo.toml"),
    ) && let (Ok(lock), Ok(manifest)) = (
        toml::from_str::<toml::Value>(&lock_raw),
        toml::from_str::<toml::Value>(&manifest_raw),
    ) && let (Some(packages), Some(dependencies)) = (
        lock.get("package").and_then(|v| v.as_array()),
        manifest.get("dependencies").and_then(|v| v.as_table()),
    ) {
        let tracked = ["crossterm", "ratatui", "russh-sftp", "tokio"];
        for package in packages {
            let Some(name) = package.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            if tracked.contains(&name)
                && dependencies.contains_key(name)
                && let Some(number) = package.get("version").and_then(|v| v.as_str())
            {
                let _ = writeln!(version, "    {name:<14}  {number}");
            }
        }
    }

    // Windows gives the main thread 1 MiB of stack where Linux and macOS give
    // 8 MiB, which deep TUI layout and async futures can exceed.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        } else {
            println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608");
        }
    }

    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("version.txt");
    fs::write(output, version.trim_end()).expect("write version metadata");
}
