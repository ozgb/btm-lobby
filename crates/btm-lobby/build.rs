//! Records the version `--version` shows, as `BTM_LOBBY_VERSION`: the variable `BTM_LOBBY_VERSION` when it is set (the release
//! workflow sets it from the tag), else the release tag (`v1.2.3`) at HEAD, else the latest release tag before HEAD with `-dev`,
//! else the crate's version with `-dev`. A leading `v` is dropped.
use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=BTM_LOBBY_VERSION");
    // the workflow sets it empty on builds that are not of a tag
    let version = match std::env::var("BTM_LOBBY_VERSION")
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        Some(v) => v.trim().trim_start_matches('v').to_string(),
        None => {
            let tag = |args: &[&str]| {
                git(args)
                    .filter(|t| !t.is_empty())
                    .map(|t| t.trim_start_matches('v').to_string())
            };
            if let Some(t) = tag(&[
                "describe",
                "--tags",
                "--exact-match",
                "--match",
                "v[0-9]*",
                "HEAD",
            ]) {
                t
            } else if let Some(t) = tag(&[
                "describe",
                "--tags",
                "--abbrev=0",
                "--match",
                "v[0-9]*",
                "HEAD",
            ]) {
                format!("{t}-dev")
            } else {
                format!("{}-dev", env!("CARGO_PKG_VERSION"))
            }
        }
    };
    println!("cargo:rustc-env=BTM_LOBBY_VERSION={version}");
    // `--git-path` finds these in a worktree too, where `.git` is a file; a path that is not there is not named, so that cargo
    // does not run this every time
    let mut watch = vec![
        "HEAD".to_string(),
        "packed-refs".to_string(),
        "refs/tags".to_string(),
    ];
    if let Some(r) = git(&["symbolic-ref", "-q", "HEAD"]) {
        watch.push(r);
    }
    for w in watch {
        if let Some(p) = git(&["rev-parse", "--git-path", &w])
            && Path::new(&p).exists()
        {
            println!("cargo:rerun-if-changed={p}");
        }
    }
}
