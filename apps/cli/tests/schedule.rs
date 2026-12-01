//! Command-line tests of `suds schedule --install` in a temporary home, with
//! recording stand-ins for each scheduler's own program on the search path.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

/// Writes an executable at `path` that appends its name and its arguments to
/// `record` and succeeds.
fn recorder(path: &Path, record: &Path) {
    let script = format!(
        "#!/bin/sh\necho \"$(basename \"$0\") $*\" >> '{}'\nexit 0\n",
        record.display()
    );
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// The preview of a launchd installation lists the enable step before the
/// bootstrap, runs no scheduler command, and places no file.
#[test]
fn the_preview_of_a_launchd_installation_lists_the_enable_step_and_runs_nothing() {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let home = root.join("home");
    let bin = root.join("bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin).unwrap();
    let record = root.join("calls");
    for program in ["launchctl", "systemctl"] {
        recorder(&bin.join(program), &record);
    }
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new(env!("CARGO_BIN_EXE_suds"))
        .args(["schedule", "--install", "--scheduler", "launchd"])
        .current_dir(&root)
        .env("HOME", &home)
        .env("PATH", path)
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let enable = shown.find("run      launchctl enable gui/").expect(&shown);
    let bootstrap = shown
        .find("run      launchctl bootstrap gui/")
        .expect(&shown);
    assert!(enable < bootstrap, "{shown}");
    assert!(shown.contains("Suds changed nothing"), "{shown}");
    assert!(
        !record.exists(),
        "{}",
        fs::read_to_string(&record).unwrap_or_default()
    );
    let agent = home.join("Library/LaunchAgents/sh.pithecene.suds.maintain.plist");
    assert!(!agent.exists());
}
