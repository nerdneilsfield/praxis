use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

fn main() {
    // The daemon and every client built against it must agree before the first RPC.
    let mut inputs = vec![
        "../../src/lib.rs",
        "../../src/main.rs",
        "../../src/python/hooks_runner.py",
        "../../src/python/praxis/__init__.py",
        "../../src/python/praxis/documents.py",
        "../../third_party/answer-me-with-html/am.mjs",
        "../../web/src/features/bots/templates.json",
        "../../src/skills",
        "../../crates",
        "../../migrations",
        "../../Cargo.toml",
        "../../Cargo.lock",
    ];
    if std::env::var_os("CARGO_FEATURE_WEB").is_some()
        && std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_none()
    {
        fs::create_dir_all("../../web/dist").expect("create web/dist for rust-embed");
        inputs.push("../../web/dist");
    }
    let mut hash = Sha256::new();
    hash.update([cfg!(feature = "local") as u8, cfg!(feature = "web") as u8]);
    for input in inputs {
        println!("cargo:rerun-if-changed={input}");
        hash_input(Path::new(input), &mut hash);
    }
    watch_git_path("HEAD");
    if let Some(branch_ref) = git(&["symbolic-ref", "-q", "HEAD"]) {
        watch_git_path(&branch_ref);
    }
    watch_git_path("packed-refs");

    let version = env!("CARGO_PKG_VERSION");
    let commit = git(&["rev-parse", "--short=12", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let digest = u64::from_be_bytes(hash.finalize()[..8].try_into().unwrap());
    println!("cargo:rustc-env=PRAXIS_BUILD_ID={version}+{commit}-{digest:016x}");
}

// Include untracked crate sources and ignored embedded assets, independent of mtimes.
fn hash_input(path: &Path, hash: &mut Sha256) {
    if path.is_dir() {
        let mut children: Vec<_> = fs::read_dir(path)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        children.sort_unstable();
        for child in children {
            // Rendering changes do not invalidate a running daemon.
            if child != Path::new("../../crates/praxis-tui") {
                hash_input(&child, hash);
            }
        }
    } else {
        hash.update(path.to_str().unwrap().replace('\\', "/"));
        hash.update([0]);
        hash.update(Sha256::digest(fs::read(path).unwrap()));
    }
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
