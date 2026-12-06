// SPDX-License-Identifier: MIT
//
// Both apps' build scripts take this in with `include!`, so the desktop app
// and the CLI name their build the same way. Interim builds share a version,
// so a report is tied to its build by the commit, not by the version.

/// Set `MACALLA_COMMIT` for the crate being built: the short commit of the
/// checkout, with `-dirty` when tracked files have uncommitted changes, or
/// `unknown` outside a git checkout (a source tarball), which never fails
/// the build. Untracked files do not count as dirty.
///
/// Cargo runs this again when HEAD, the branch it points at, or the index
/// moves. An edit that is not yet staged does not move any of them, so a
/// build straight after one can miss the `-dirty` mark until the next
/// commit, checkout or `git add`.
fn emit_build_commit() {
    let commit = from_git().unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=MACALLA_COMMIT={commit}");
}

fn from_git() -> Option<String> {
    let short = git(&["rev-parse", "--short=7", "HEAD"])?;
    let mut watched = vec![
        "HEAD".to_string(),
        "index".to_string(),
        "packed-refs".to_string(),
    ];
    watched.extend(git(&["symbolic-ref", "-q", "HEAD"]));
    for path in watched {
        if let Some(path) = git(&["rev-parse", "--git-path", &path]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    // --no-optional-locks: a plain `git status` may rewrite the index, which
    // would make Cargo run this script, and rebuild the app, every time.
    let dirty = git(&[
        "--no-optional-locks",
        "status",
        "--porcelain",
        "--untracked-files=no",
    ])
    .is_some();
    Some(if dirty {
        format!("{short}-dirty")
    } else {
        short
    })
}

/// What `git args` printed, trimmed; None if git is missing, failed, or
/// printed nothing.
fn git(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!text.is_empty()).then_some(text)
}
