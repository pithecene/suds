//! Command-line tests of `suds stores` in a temporary home directory, whose
//! saved plans stand in a journal of their own.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;

/// Runs `suds stores` in `root`, whose `home` directory holds every store, so
/// no variable of the caller names a cache that the test trims.
fn stores(root: &Path, arguments: &[&str]) -> Output {
    fs::create_dir_all(root.join("home")).unwrap();
    Command::new(env!("CARGO_BIN_EXE_suds"))
        .arg("stores")
        .args(arguments)
        .current_dir(root)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root.join("home"))
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A plan that a person saves in a journal named relative to the working
/// directory prints a command with the journal's absolute path. The shell
/// reads that path back from its quotes, and the command applies the plan.
#[test]
fn the_printed_command_applies_a_plan_from_the_named_journal() {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let saved = stores(&root, &["--save", "--journal", "a journal's place"]);
    assert!(saved.status.success(), "{}", text(&saved.stderr));
    let shown = text(&saved.stdout);
    let (_, command) = shown.rsplit_once("suds stores --apply ").unwrap();
    let (id, quoted) = command.trim().split_once(" --journal ").unwrap();
    let expected = format!("'{}/a journal'\\''s place'", root.display());
    assert_eq!(quoted, expected);
    let journal = format!("{}/a journal's place", root.display());
    let applied = stores(&root, &["--apply", id, "--journal", &journal]);
    assert!(applied.status.success(), "{}", text(&applied.stderr));
}

/// A plan saved in the default journal prints no journal. Its command finds
/// the plan only under the state directory that saved it, which also holds
/// the registry and the pressure of the apply.
#[test]
fn a_default_journal_plan_applies_only_under_its_own_state() {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let saved = stores(&root, &["--save"]);
    assert!(saved.status.success(), "{}", text(&saved.stderr));
    let shown = text(&saved.stdout);
    let (_, id) = shown.rsplit_once("suds stores --apply ").unwrap();
    let id = id.trim();
    assert!(!id.contains("--journal"), "{shown}");
    let other = root.join("other");
    let elsewhere = stores(&other, &["--apply", id]);
    assert!(!elsewhere.status.success());
    assert!(
        text(&elsewhere.stderr).contains(id),
        "{}",
        text(&elsewhere.stderr)
    );
    let applied = stores(&root, &["--apply", id]);
    assert!(applied.status.success(), "{}", text(&applied.stderr));
}

/// An option that only shapes a new plan refuses an apply, which runs the
/// saved plan as it stands, so no person reads such an option as a limit.
#[test]
fn an_apply_refuses_each_option_of_a_new_plan() {
    let dir = TempDir::new().unwrap();
    for option in [
        &["--budget", "go.build-cache=1G"][..],
        &["--idle-minutes", "600"],
        &["--root", "workspace"],
    ] {
        let mut arguments = vec!["--apply", "stores-none"];
        arguments.extend_from_slice(option);
        let refused = stores(dir.path(), &arguments);
        let stderr = text(&refused.stderr);
        assert_eq!(refused.status.code(), Some(2), "{option:?}: {stderr}");
        assert!(stderr.contains("'--apply <PLAN>'"), "{stderr}");
    }
}
