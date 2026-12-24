use std::{fs, path::Path, process::Command, time::UNIX_EPOCH};

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=migrations");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=Cargo.lock");
    if std::env::var_os("CARGO_FEATURE_WEB").is_some() {
        fs::create_dir_all("web/dist").expect("create web/dist for rust-embed");
        // rust-embed reads from disk with debug assertions enabled.
        if std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_none() {
            println!("cargo:rerun-if-changed=web/dist");
        }
    }
    watch_git_path("HEAD");
    if let Some(branch_ref) = git(&["symbolic-ref", "-q", "HEAD"]) {
        watch_git_path(&branch_ref);
    }
    watch_git_path("packed-refs");
    watch_git_path("index");

    let version = env!("CARGO_PKG_VERSION");
    let commit = git(&["rev-parse", "--short=12", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let dirty =
        git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|out| !out.is_empty());

    let build_id = if dirty {
        let stamp = [
            newest_mtime(Path::new("src")),
            newest_mtime(Path::new("migrations")),
            file_mtime(Path::new("Cargo.toml")),
            file_mtime(Path::new("Cargo.lock")),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0);
        format!("{version}+{commit}-dirty-{stamp}")
    } else {
        format!("{version}+{commit}")
    };
    println!("cargo:rustc-env=PRAXIS_BUILD_ID={build_id}");
}

fn watch_git_path(name: &str) {
    if let Some(path) = git(&["rev-parse", "--git-path", name])
        && Path::new(&path).exists()
    {
        println!("cargo:rerun-if-changed={path}");
    }
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn file_mtime(path: &Path) -> Option<u128> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos())
}

fn newest_mtime(dir: &Path) -> Option<u128> {
    let mut latest = 0u128;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let meta = entry.metadata().ok()?;
        let mtime = if meta.is_dir() {
            newest_mtime(&path).unwrap_or(0)
        } else {
            meta.modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos())
        };
        latest = latest.max(mtime);
    }
    Some(latest)
}
