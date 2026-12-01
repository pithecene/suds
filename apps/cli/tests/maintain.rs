//! Command-line tests of a paused `suds maintain`. Each test owns a temporary
//! workspace and home directory.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    root: PathBuf,
    /// The settings that `new` writes and that each replacement overwrites.
    settings: PathBuf,
    /// The directory of Suds' state, which holds the record of the last run.
    state: PathBuf,
}

impl Fixture {
    /// A home directory whose settings name one root that holds one file, with no standing approval.
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let workspace = root.join("workspace");
        fs::create_dir_all(workspace.join("project")).unwrap();
        fs::write(workspace.join("project/file.txt"), "data").unwrap();
        let (config, state) = if cfg!(target_os = "macos") {
            let support = root.join("home/Library/Application Support/Suds");
            (support.clone(), support)
        } else {
            (
                root.join("home/.config/suds"),
                root.join("home/.local/state/suds"),
            )
        };
        fs::create_dir_all(&config).unwrap();
        let fixture = Fixture {
            _dir: dir,
            root,
            settings: config.join("settings.json"),
            state,
        };
        fixture.name_roots(&[workspace]);
        fixture
    }

    /// Replaces the settings so that they name `roots`.
    fn name_roots(&self, roots: &[PathBuf]) {
        let settings = serde_json::json!({
            "roots": roots,
            "tolerate_unreadable_processes": true,
        });
        self.write_settings(&settings.to_string());
    }

    /// Replaces the settings with `text`.
    fn write_settings(&self, text: &str) {
        fs::write(&self.settings, text).unwrap();
    }

    /// The record of the last maintenance run in the home directory's Suds state.
    fn last_record(&self) -> serde_json::Value {
        let text = fs::read_to_string(self.state.join("maintain-last.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    /// The record of the last attempt that failed before the maintenance lock.
    fn last_attempt(&self) -> serde_json::Value {
        let text = fs::read_to_string(self.state.join("maintain-attempt.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_suds"));
        command
            .arg("maintain")
            .args(arguments)
            .current_dir(&self.root)
            // The run measures each store that a variable of the caller names, so the child takes none of them.
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.root.join("home"));
        command
    }

    fn maintain(&self, arguments: &[&str]) -> Output {
        self.command(arguments).output().unwrap()
    }
}

#[test]
fn a_paused_run_measures_and_its_status_follows_the_measurement() {
    let fixture = Fixture::new();
    let paused = fixture.maintain(&["--pause", "--reason", "incident-hold"]);
    assert!(paused.status.success(), "{paused:?}");

    // A paused scheduled run that measures everything succeeds, like the explicit observation.
    let scheduled = fixture.maintain(&[]);
    let text = String::from_utf8_lossy(&scheduled.stdout);
    assert!(
        text.contains("Suds paused maintenance: incident-hold"),
        "{text}"
    );
    assert_eq!(scheduled.status.code(), Some(0), "{scheduled:?}");
    assert_eq!(fixture.maintain(&["--observe"]).status.code(), Some(0));
    let status = fixture.maintain(&["--status", "--format", "json"]);
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["paused"], true);
    assert_eq!(status["pressure"]["complete"], true);

    // A directory that the run cannot read makes the measurement partial, and the pause hides none of it.
    let closed = fixture.root.join("workspace/project/closed");
    fs::create_dir(&closed).unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    // A privileged user reads the directory whatever its mode, and then nothing is partial to compare.
    let unreadable = fs::read_dir(&closed).is_err();
    let observed = fixture.maintain(&["--observe"]);
    let scheduled = fixture.maintain(&[]);
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
    if !unreadable {
        return;
    }
    // Status 1 is a partial result, and status 2 would be an invocation that failed.
    assert_eq!(observed.status.code(), Some(1), "{observed:?}");
    assert_eq!(scheduled.status.code(), Some(1), "{scheduled:?}");
}

#[test]
fn each_run_records_its_report_where_a_scheduler_cannot_discard_it() {
    let fixture = Fixture::new();
    let complete = fixture.maintain(&[]);
    assert_eq!(complete.status.code(), Some(0), "{complete:?}");
    let record = fixture.last_record();
    assert_eq!(record["schema"], "suds.maintain-last/v1");
    assert_eq!(record["partial"], false);
    assert_eq!(record["report"]["outcome"], "complete");
    assert_eq!(record["report"]["incomplete"], serde_json::json!([]));
    assert!(record["recorded_at"].is_string(), "{record}");

    // A root that does not exist makes the run partial whatever the user's privileges, and the observation
    // replaces the scheduled run's record with its own report and the error that made it partial.
    let absent = fixture.root.join("absent");
    fixture.name_roots(&[fixture.root.join("workspace"), absent.clone()]);
    let observed = fixture.maintain(&["--observe", "--format", "json"]);
    assert_eq!(observed.status.code(), Some(1), "{observed:?}");
    let printed: serde_json::Value = serde_json::from_slice(&observed.stdout).unwrap();
    let record = fixture.last_record();
    assert_eq!(record["partial"], true);
    assert_eq!(record["report"], printed);
    let reasons = record["report"]["incomplete"].as_array().unwrap();
    assert!(
        reasons
            .iter()
            .any(|reason| reason["reason"] == "traversal_errors"),
        "{record}"
    );
    let errors = record["report"]["errors"].as_array().unwrap();
    assert!(
        errors
            .iter()
            .any(|error| error["path"] == absent.to_str().unwrap()),
        "{record}"
    );
}

#[test]
fn a_failed_attempt_records_its_stage_apart_from_the_last_run() {
    let fixture = Fixture::new();
    let complete = fixture.maintain(&[]);
    assert_eq!(complete.status.code(), Some(0), "{complete:?}");
    let run = fixture.last_record();

    // A setting of the wrong type fails the attempt at its settings, before the lock. The record of the last run
    // stays, and the attempt's own record keeps no part of the rejected value.
    fixture.write_settings(r#"{"roots": [], "idle_minutes": "SENTINEL-VALUE-42"}"#);
    let rejected = fixture.maintain(&[]);
    assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
    assert_eq!(fixture.last_record(), run);
    let attempt = fixture.last_attempt();
    assert_eq!(attempt["schema"], "suds.maintain-attempt/v1");
    assert_eq!(attempt["stage"], "settings");
    assert!(
        !attempt.to_string().contains("SENTINEL-VALUE-42"),
        "{attempt}"
    );

    // Settings that name no root fail the attempt before the lock too.
    fixture.write_settings(r#"{"roots": [], "tolerate_unreadable_processes": true}"#);
    let rootless = fixture.maintain(&["--observe"]);
    assert_eq!(rootless.status.code(), Some(2), "{rootless:?}");
    assert_eq!(fixture.last_record(), run);
    assert_eq!(fixture.last_attempt()["stage"], "roots");
}

#[test]
fn an_unwritable_record_and_a_closed_stderr_leave_the_result_as_it_is() {
    let fixture = Fixture::new();
    // A directory where the record belongs makes its write fail, and a stderr whose reader closed before the
    // run started makes the warning about that failure fail too.
    fs::create_dir_all(fixture.state.join("maintain-last.json")).unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let run = fixture
        .command(&["--format", "json"])
        .stderr(Stdio::from(writer))
        .stdout(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0), "{run:?}");
    let report: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(report["outcome"], "complete");
    // The printed report states the failure that the closed stderr could not.
    assert!(report["record_failure"].is_string(), "{report}");
}

#[test]
fn a_run_that_fails_under_the_lock_records_only_its_stage() {
    let fixture = Fixture::new();
    // A first root that does not exist fails the run's audit while it holds the lock.
    fixture.name_roots(&[fixture.root.join("absent")]);
    let failed = fixture.maintain(&[]);
    assert_eq!(failed.status.code(), Some(2), "{failed:?}");
    let record = fixture.last_record();
    assert_eq!(record["schema"], "suds.maintain-last/v1");
    assert_eq!(record["stage"], "maintenance");
    assert!(record.get("report").is_none(), "{record}");

    // When Suds cannot write the record either, the message names both failures and the status stays 2.
    fs::remove_file(fixture.state.join("maintain-last.json")).unwrap();
    fs::create_dir_all(fixture.state.join("maintain-last.json")).unwrap();
    let unrecorded = fixture.maintain(&[]);
    assert_eq!(unrecorded.status.code(), Some(2), "{unrecorded:?}");
    let stderr = String::from_utf8_lossy(&unrecorded.stderr);
    assert!(stderr.contains("could not record the run"), "{stderr}");
    assert!(stderr.contains("absent"), "{stderr}");
}

#[test]
fn a_settings_error_that_cannot_be_recorded_keeps_both_failures() {
    let fixture = Fixture::new();
    let complete = fixture.maintain(&[]);
    assert_eq!(complete.status.code(), Some(0), "{complete:?}");
    let run = fixture.last_record();

    // A directory where the attempt's record belongs makes its write fail.
    fs::create_dir_all(fixture.state.join("maintain-attempt.json")).unwrap();
    fixture.write_settings(r#"{"roots": [], "idle_minutes": "not a number"}"#);
    let rejected = fixture.maintain(&[]);
    assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(stderr.contains("settings"), "{stderr}");
    assert!(stderr.contains("could not record the run"), "{stderr}");
    assert_eq!(fixture.last_record(), run);
}
