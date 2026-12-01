//! Command-line tests of `suds schedule --install` in a temporary home, with
//! recording stand-ins for each scheduler's own program on the search path.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

/// A stand-in that appends its name and its arguments to the file that the
/// variable `SUDS_TEST_RECORD` names. It uses shell built-ins alone, so it
/// needs no other program on the search path.
const RECORDER: &str =
    "#!/bin/sh\nprintf '%s %s\\n' \"${0##*/}\" \"$*\" >> \"$SUDS_TEST_RECORD\"\n";

fn recorder(path: &Path) {
    fs::write(path, RECORDER).unwrap();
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
        recorder(&bin.join(program));
    }
    // A search path of the relative `bin` alone reaches no scheduler of this host,
    // whatever the temporary directory's name holds.
    let output = Command::new(env!("CARGO_BIN_EXE_suds"))
        .args(["schedule", "--install", "--scheduler", "launchd"])
        .current_dir(&root)
        .env("HOME", &home)
        .env("PATH", "bin")
        .env("SUDS_TEST_RECORD", &record)
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");

    // The stand-in records a call, so a missing record shows that none ran.
    let probe = Command::new(bin.join("launchctl"))
        .arg("probe")
        .env("SUDS_TEST_RECORD", root.join("probe"))
        .status()
        .unwrap();
    assert!(probe.success());
    assert_eq!(
        fs::read_to_string(root.join("probe")).unwrap(),
        "launchctl probe\n"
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
