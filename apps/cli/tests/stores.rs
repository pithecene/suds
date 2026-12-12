//! Command-line tests of `suds stores` in a temporary home directory, whose
//! saved plans stand in a journal of their own.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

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

    fn suds(&self, arguments: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_suds"))
            .arg("stores")
            .args(arguments)
            .current_dir(&self.root)
            .env("HOME", self.root.join("home"))
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A plan saved in a journal that the person named prints a command that names
/// the same journal, quoted for the shell, and that command applies the plan.
#[test]
fn the_printed_command_applies_a_plan_from_the_named_journal() {
    let fixture = Fixture::new();
    let journal = fixture.root.join("a journal's place");
    let journal_text = journal.to_str().unwrap();
    let saved = fixture.suds(&["--save", "--journal", journal_text]);
    assert!(saved.status.success(), "{}", text(&saved.stderr));
    let shown = text(&saved.stdout);
    let (_, command) = shown.rsplit_once("suds stores --apply ").unwrap();
    let (id, quoted) = command.trim().split_once(" --journal ").unwrap();
    let expected = format!("'{}/a journal'\\''s place'", fixture.root.display());
    assert_eq!(quoted, expected);
    let applied = fixture.suds(&["--apply", id, "--journal", journal_text]);
    assert!(applied.status.success(), "{}", text(&applied.stderr));
}

/// An option that only shapes a new plan refuses an apply, which runs the
/// saved plan as it stands, so no person reads such an option as a limit.
#[test]
fn an_apply_refuses_each_option_of_a_new_plan() {
    let fixture = Fixture::new();
    for option in [
        &["--budget", "go.build-cache=1G"][..],
        &["--idle-minutes", "600"],
        &["--root", "workspace"],
    ] {
        let mut arguments = vec!["--apply", "stores-none"];
        arguments.extend_from_slice(option);
        let refused = fixture.suds(&arguments);
        assert_eq!(
            refused.status.code(),
            Some(2),
            "{option:?}: {}",
            text(&refused.stderr)
        );
        assert!(
            text(&refused.stderr).contains("'--apply <PLAN>'"),
            "{}",
            text(&refused.stderr)
        );
    }
}
