//! What the tests of the adapters and of the repositories share.
#![allow(dead_code, reason = "each test binary uses a part of the module")]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Writes a stub program at `path`, with `mode` as its permissions. A shell
/// writes the file, because the system runs no program that a process holds
/// open for writing. Another test's new process would hold a file that this
/// process opened, until that process runs its own program.
pub fn program(path: &Path, script: &str, mode: &str) {
    let mut shell = Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod \"$1\" \"$0\""])
        .arg(path)
        .arg(mode)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = shell.stdin.take().unwrap();
    input.write_all(script.as_bytes()).unwrap();
    drop(input);
    assert!(shell.wait().unwrap().success());
}

/// Runs Git in `directory` with a fixed identity and without signatures.
pub fn git(directory: &Path, arguments: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args([
            "-c",
            "user.name=Suds",
            "-c",
            "user.email=suds@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
            // Git's own maintenance removes files in the background after
            // a commit, which a scan in progress would report as vanished.
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
        ])
        .args(arguments)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A filesystem of 1000 GiB with half free, so the pressure level follows
/// the arena alone and not the host's disk.
pub fn half_full_filesystem(_: &Path) -> Option<(u64, u64)> {
    const GIB: u64 = 1024 * 1024 * 1024;
    Some((1000 * GIB, 500 * GIB))
}

/// Gives `path` the layout of Go's build cache: its 256 directories, its README, and its trim record.
pub fn go_cache_layout(path: &Path) {
    for n in 0..256 {
        std::fs::create_dir_all(path.join(format!("{n:02x}"))).unwrap();
    }
    std::fs::write(path.join("README"), "cache").unwrap();
    std::fs::write(path.join("trim.txt"), "0").unwrap();
}

/// The variable that admits a test which must run alone in a process of its own.
pub const ALONE: &str = "SUDS_TEST_ALONE";

/// Runs the ignored test `test` of this binary alone in a new process, and checks that it passed. A test that raises
/// the process-wide flag of a termination signal would stop every other test's removals, so it runs only there.
pub fn run_alone(test: &str) {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--ignored", "--test-threads=1"])
        .env(ALONE, "1")
        .output()
        .unwrap();
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{printed}");
    assert!(printed.contains("1 passed"), "{printed}");
}
