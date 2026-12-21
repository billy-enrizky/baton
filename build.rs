use std::process::Command;

fn git_output(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    Some(text.trim().to_string())
}

fn is_full_sha(value: &str) -> bool {
    value.len() == 40 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn main() {
    println!("cargo:rerun-if-env-changed=BATON_BUILD_COMMIT");
    // HEAD is a symbolic ref on a branch and in a linked worktree, so a commit
    // rewrites the ref file, not HEAD. Watch both, and packed-refs because a
    // gc can move the branch there.
    for spec in ["HEAD", "packed-refs"] {
        if let Some(path) = git_output(&["rev-parse", "--git-path", spec]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(reference) = git_output(&["symbolic-ref", "-q", "HEAD"]) {
        if let Some(path) = git_output(&["rev-parse", "--git-path", &reference]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let commit = std::env::var("BATON_BUILD_COMMIT")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| is_full_sha(value))
        .or_else(|| git_output(&["rev-parse", "HEAD"]))
        .filter(|value| is_full_sha(value))
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=BATON_BUILD_COMMIT={commit}");
}
