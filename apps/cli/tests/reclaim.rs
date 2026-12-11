//! Command-line tests of `suds reclaim` in a temporary workspace with a home
//! directory and a journal of its own.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join("home")).unwrap();
        Fixture { _dir: dir, root }
    }

    /// A repository with idle build output, and the path of that output.
    fn project(&self, name: &str) -> PathBuf {
        let project = self.root.join("workspace").join(name);
        let target = project.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        fs::write(project.join(".gitignore"), "target/\n").unwrap();
        fs::write(target.join("CACHEDIR.TAG"), "Signature: cargo").unwrap();
        fs::write(target.join("app"), "binary").unwrap();
        for arguments in [&["init", "-q"][..], &["add", "."]] {
            let status = Command::new("git")
                .current_dir(&project)
                .args(arguments)
                .status();
            assert!(status.unwrap().success());
        }
        age(&target, 5 * 3600);
        target
    }

    fn suds(&self, arguments: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_suds"))
            .arg("reclaim")
            .args(arguments)
            .arg("--journal")
            .arg(self.root.join("journal"))
            .current_dir(&self.root)
            .env("HOME", self.root.join("home"))
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap()
    }

    fn plan(&self, idle_minutes: &str) -> Output {
        self.suds(&[
            "--root",
            "workspace",
            "--idle-minutes",
            idle_minutes,
            "--tolerate-unreadable-processes",
            "--save",
        ])
    }

    /// Saves a plan whose time lies after each change of the fixture.
    fn saved(&self, idle_minutes: &str) -> String {
        std::thread::sleep(Duration::from_millis(1100));
        let planned = self.plan(idle_minutes);
        assert!(planned.status.success(), "{}", text(&planned.stderr));
        let shown = text(&planned.stdout);
        let (_, id) = shown.rsplit_once("suds reclaim --apply ").unwrap();
        id.trim().to_owned()
    }
}

/// Sets a directory and each file in it to a time before now.
fn age(directory: &Path, seconds: u64) {
    let time = SystemTime::now() - Duration::from_secs(seconds);
    let entries = fs::read_dir(directory).unwrap().map(|e| e.unwrap().path());
    for path in entries.chain([directory.to_path_buf()]) {
        fs::File::open(path).unwrap().set_modified(time).unwrap();
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn applies_the_saved_plan_and_nothing_else() {
    let fixture = Fixture::new();
    let named = fixture.project("named");
    let id = fixture.saved("60");
    assert!(named.exists());

    // Another project becomes removable after the plan, and a later plan
    // names it.
    let later = fixture.project("later");
    fixture.saved("60");
    let applied = fixture.suds(&["--apply", &id]);
    assert!(applied.status.success(), "{}", text(&applied.stderr));
    assert!(!named.exists());
    assert!(named.with_file_name("Cargo.toml").exists());
    assert!(later.join("app").exists());
}

#[test]
fn keeps_a_file_that_a_restore_replaced_with_its_earlier_time() {
    let fixture = Fixture::new();
    let target = fixture.project("project");
    let id = fixture.saved("60");
    fs::write(target.join("app"), "restored").unwrap();
    age(&target, 5 * 3600);
    let applied = fixture.suds(&["--apply", &id]);
    assert!(!applied.status.success());
    assert_eq!(fs::read_to_string(target.join("app")).unwrap(), "restored");
}

#[test]
fn builds_no_plan_at_an_apply() {
    let fixture = Fixture::new();
    let target = fixture.project("project");
    let id = fixture.saved("60");
    let cases: [&[&str]; 4] = [
        // The form of earlier releases, which applied a plan that nobody read.
        &["--root", "workspace", "--apply"],
        &["--root", "workspace", "--apply", &id],
        &["--apply", "reclaim-absent"],
        &[],
    ];
    for arguments in cases {
        assert!(!fixture.suds(arguments).status.success(), "{arguments:?}");
    }
    assert!(target.join("app").exists());
}

/// Runs a hold command of the client `session` on `checkout` beneath `root`.
fn client(root: &Path, arguments: &[&str], checkout: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_suds"))
        .args(arguments)
        .args(["--checkout", checkout, "--client", "session"])
        .current_dir(root)
        .env("HOME", root.join("home"))
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap()
}

#[test]
fn a_release_states_an_ended_claim_and_a_registration_does_not() {
    let fixture = Fixture::new();
    let hold = |arguments: &[&str]| client(&fixture.root, arguments, "workspace");
    assert!(!hold(&["register", "--claim-ended"]).status.success());
    // No checkout lies there yet.
    assert!(!hold(&["release", "--claim-ended"]).status.success());
    fs::create_dir_all(fixture.root.join("workspace/.git")).unwrap();
    let plain = text(&hold(&["release"]).stdout);
    assert!(!plain.contains("claim_ended"), "{plain}");
    assert!(!hold(&["release", "--claim", "x"]).status.success());
    let claimed = text(&hold(&["register", "--claim", "session one"]).stdout);
    assert!(claimed.contains("session one"), "{claimed}");
    let head = "a".repeat(40);
    let ended = hold(&["release", "--claim-ended", "--landed", &head]);
    let record: serde_json::Value = serde_json::from_slice(&ended.stdout).unwrap();
    assert!(record["claim_ended"]["inode"].is_u64());
    assert_eq!(record["landed"], head.as_str());
}

#[test]
fn a_release_of_the_build_state_binds_the_checkout_and_states_nothing_else() {
    let fixture = Fixture::new();
    let hold = |arguments: &[&str]| client(&fixture.root, arguments, "workspace");
    let head = "a".repeat(40);
    for refused in [
        &["register", "--build-state"][..],
        &["release", "--build-state", "--claim-ended"],
        &["release", "--build-state", "--landed", &head],
        // No checkout lies there yet.
        &["release", "--build-state"],
    ] {
        assert!(!hold(refused).status.success(), "{refused:?}");
    }
    fs::create_dir_all(fixture.root.join("workspace/.git")).unwrap();
    // A parent component can resolve through a link to another checkout.
    let parent = client(
        &fixture.root,
        &["release", "--build-state"],
        "workspace/../workspace",
    );
    assert!(!parent.status.success());
    let released = hold(&["release", "--build-state"]);
    assert!(released.status.success(), "{}", text(&released.stderr));
    let record: serde_json::Value = serde_json::from_slice(&released.stdout).unwrap();
    assert_eq!(record["event"], "build_state_released");
    assert!(record["build_state"]["inode"].is_u64());
    assert!(record.get("claim_ended").is_none() && record.get("landed").is_none());
}

#[test]
fn a_release_of_the_build_state_binds_only_the_expected_entry() {
    use std::os::unix::fs::MetadataExt;

    let fixture = Fixture::new();
    let hold = |arguments: &[&str]| client(&fixture.root, arguments, "workspace");
    fs::create_dir_all(fixture.root.join("workspace/.git")).unwrap();
    let meta = fs::symlink_metadata(fixture.root.join("workspace/.git")).unwrap();
    let revision = |inode: u64| {
        format!(
            "{}:{}:{}:{}:{}",
            meta.dev(),
            inode,
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec()
        )
    };
    let entry = revision(meta.ino());
    let other = revision(meta.ino() + 1);
    let two_fields = format!("{}:{}", meta.dev(), meta.ino());
    for refused in [
        &["release", "--expect-entry", &entry][..],
        &["release", "--build-state", "--expect-entry", "1"],
        &["release", "--build-state", "--expect-entry", &two_fields],
        &["release", "--build-state", "--expect-entry", &other],
    ] {
        assert!(!hold(refused).status.success(), "{refused:?}");
    }
    let mismatch = hold(&["release", "--build-state", "--expect-entry", &other]);
    assert!(text(&mismatch.stderr).contains("changed after its check"));
    let released = hold(&["release", "--build-state", "--expect-entry", &entry]);
    assert!(released.status.success(), "{}", text(&released.stderr));
    let record: serde_json::Value = serde_json::from_slice(&released.stdout).unwrap();
    assert_eq!(record["build_state"]["inode"], meta.ino());
}

#[test]
fn a_release_of_a_linked_worktree_binds_only_the_expected_pointer() {
    use std::os::unix::fs::MetadataExt;

    let fixture = Fixture::new();
    let hold = |arguments: &[&str]| client(&fixture.root, arguments, "workspace");
    fs::create_dir_all(fixture.root.join("workspace")).unwrap();
    let git = fixture.root.join("workspace/.git");
    fs::write(&git, "gitdir: /main/.git/worktrees/workspace\n").unwrap();
    let meta = fs::symlink_metadata(&git).unwrap();
    let entry = format!(
        "{}:{}:{}:{}:{}",
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec()
    );
    let pointer = "/main/.git/worktrees/workspace";
    for refused in [
        &["release", "--build-state", "--expect-gitdir", pointer][..],
        &[
            "release",
            "--build-state",
            "--expect-entry",
            &entry,
            "--expect-gitdir",
            "/main/.git/worktrees/another",
        ],
    ] {
        assert!(!hold(refused).status.success(), "{refused:?}");
    }
    let released = hold(&[
        "release",
        "--build-state",
        "--expect-entry",
        &entry,
        "--expect-gitdir",
        pointer,
    ]);
    assert!(released.status.success(), "{}", text(&released.stderr));
    let record: serde_json::Value = serde_json::from_slice(&released.stdout).unwrap();
    assert_eq!(record["build_state"]["inode"], meta.ino());
}

#[test]
fn a_pointer_may_lead_with_a_hyphen_or_hold_any_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    let fixture = Fixture::new();
    fs::create_dir_all(fixture.root.join("workspace")).unwrap();
    let git = fixture.root.join("workspace/.git");
    let pointers: [&[u8]; 2] = [b"-repo/.git/worktrees/w", b"/main/\xff/.git/worktrees/w"];
    for pointer in pointers {
        let mut content = b"gitdir: ".to_vec();
        content.extend_from_slice(pointer);
        content.push(b'\n');
        fs::write(&git, &content).unwrap();
        let meta = fs::symlink_metadata(&git).unwrap();
        let entry = format!(
            "{}:{}:{}:{}:{}",
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec()
        );
        let release = |pointer: &[u8]| {
            Command::new(env!("CARGO_BIN_EXE_suds"))
                .args(["release", "--build-state", "--expect-entry", &entry])
                .arg("--expect-gitdir")
                .arg(OsStr::from_bytes(pointer))
                .args(["--checkout", "workspace", "--client", "session"])
                .current_dir(&fixture.root)
                .env("HOME", fixture.root.join("home"))
                .env_remove("XDG_STATE_HOME")
                .env_remove("XDG_CONFIG_HOME")
                .output()
                .unwrap()
        };
        if pointer.contains(&0xff) {
            // The bytes 0xfe and 0xff read alike once converted lossily, yet
            // name different native paths, so the comparison must keep the bytes.
            let other: Vec<u8> = pointer
                .iter()
                .map(|&byte| if byte == 0xff { 0xfe } else { byte })
                .collect();
            let refused = release(&other);
            assert!(!refused.status.success());
            let message = text(&refused.stderr);
            assert!(
                message.contains("\"/main/\\xfe/.git/worktrees/w\""),
                "{message}"
            );
            assert!(refused.stdout.is_empty());
        }
        let released = release(pointer);
        assert!(
            released.status.success(),
            "{}: {}",
            String::from_utf8_lossy(pointer),
            text(&released.stderr)
        );
    }
}

#[test]
fn prints_the_claim_on_each_candidate() {
    let fixture = Fixture::new();
    fixture.project("named");
    let claimed = Command::new(env!("CARGO_BIN_EXE_suds"))
        .args(["register", "--checkout", "workspace/named", "--client"])
        .args(["bosun", "--claim", "session one"])
        .current_dir(&fixture.root)
        .env("HOME", fixture.root.join("home"))
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .status();
    assert!(claimed.unwrap().success());
    let plan = text(&fixture.plan("60").stdout);
    assert!(plan.contains("CLAIM"), "{plan}");
    assert!(plan.contains("held since"), "{plan}");
    assert!(plan.contains("as \"session one\""), "{plan}");
}

/// A registered claim and a recent build both keep the build output, and the
/// plan names both, in its table and in its JSON.
#[test]
fn names_every_reason_that_keeps_a_candidate() {
    let fixture = Fixture::new();
    let target = fixture.project("named");
    let claimed = Command::new(env!("CARGO_BIN_EXE_suds"))
        .args(["register", "--checkout", "workspace/named", "--client"])
        .args(["bosun", "--claim", "session one"])
        .current_dir(&fixture.root)
        .env("HOME", fixture.root.join("home"))
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .status();
    assert!(claimed.unwrap().success());
    // A build writes its output again.
    fs::write(target.join("app"), "rebuilt").unwrap();
    let arguments = [
        "--root",
        "workspace",
        "--idle-minutes",
        "60",
        "--tolerate-unreadable-processes",
    ];
    let table = text(&fixture.suds(&arguments).stdout);
    assert!(table.contains("registered: "), "{table}");
    assert!(table.contains("; recently_modified: "), "{table}");

    let json = fixture.suds(&[&arguments[..], &["--format", "json"]].concat());
    assert!(json.status.success(), "{}", text(&json.stderr));
    let plan: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    let candidate = &plan["candidates"][0];
    assert_eq!(candidate["kept"], "registered");
    let reasons: Vec<&str> = candidate["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|listed| listed["reason"].as_str().unwrap())
        .collect();
    assert_eq!(reasons, ["registered", "recently_modified"]);
}
