//! Reproductions of the stale total of a multi-slice maintenance cursor, for the task baseline of
//! records/plans/reconciled-measurement.md. A checkout that changes between two slices keeps its old bytes in the
//! complete reading. The reproductions fail until a repair lands, so each carries `#[ignore]`. Run them with
//! `cargo test --locked -p suds-core --test stale_total -- --ignored`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use suds_core::budget::Budget;
use suds_core::development::{Environment, inspect};
use suds_core::maintain::{Context, MaintenanceReport, maintain_observe_with_budget};
use suds_core::reclaim::git::Git;
use suds_core::state::{Directories, Settings, read_maintain_cursor};
use suds_core::stores::Programs;
use tempfile::TempDir;

const FUTURE_NOW: i64 = 2_000_000_000;
const GIB: u64 = 1024 * 1024 * 1024;

/// A workspace of three Cargo repositories, each with a build directory of known files. Each repository starts
/// from an empty Git template, so no hook that a Git installation ships changes the number of entries.
struct Workspace {
    _dir: TempDir,
    root: PathBuf,
    directories: Directories,
    settings: Settings,
    environment: Environment,
    programs: Programs,
    git: Git,
}

impl Workspace {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let base = fs::canonicalize(dir.path()).unwrap();
        let template = base.join("empty-template");
        fs::create_dir_all(&template).unwrap();
        let root = base.join("workspace");
        for name in ["repo-a", "repo-b", "repo-c"] {
            create_repository(&root.join(name), &template);
        }
        Workspace {
            directories: Directories {
                state: base.join("state"),
                config: base.join("config"),
            },
            settings: Settings {
                roots: vec![root.clone()],
                ceiling_bytes: Some(GIB),
                standing_approval: false,
                tolerate_unreadable_processes: true,
                ..Settings::default()
            },
            root,
            environment: Environment::default(),
            programs: Programs::default(),
            git: Git::default(),
            _dir: dir,
        }
    }

    fn context(&self) -> Context<'_> {
        Context {
            directories: &self.directories,
            environment: &self.environment,
            programs: &self.programs,
            git: &self.git,
            now: FUTURE_NOW,
            filesystem: half_full_filesystem,
        }
    }

    /// One observation slice under `max_entries`. The clock advances by a second at each reading.
    fn slice(&self, max_entries: u64, now: &mut i64) -> MaintenanceReport {
        let budget = Budget {
            max_entries: Some(max_entries),
            pace_every: 0,
            background_priority: false,
            ..Budget::for_maintenance()
        };
        let mut clock = || {
            *now += 1;
            *now
        };
        maintain_observe_with_budget(&self.settings, &self.context(), &budget, &mut clock).unwrap()
    }

    /// The checkouts that the cursor records as completed, or none without a cursor.
    fn completed(&self) -> Vec<PathBuf> {
        read_maintain_cursor(&self.directories.maintain_cursor())
            .map(|cursor| cursor.completed_checkouts)
            .unwrap_or_default()
    }

    fn clear_state(&self) {
        if self.directories.state.exists() {
            fs::remove_dir_all(&self.directories.state).unwrap();
        }
    }

    /// The smallest entry budget at which one slice completes exactly one checkout and leaves the rest to a later
    /// slice. The search replaces a fixed budget, which a change in the scanner's own entries would shift.
    fn budget_for_one_checkout(&self) -> u64 {
        let mut now = FUTURE_NOW;
        for max_entries in 1..=10_000 {
            self.clear_state();
            let report = self.slice(max_entries, &mut now);
            if self.completed().len() == 1 && !report.pressure.complete {
                self.clear_state();
                return max_entries;
            }
        }
        panic!("no entry budget up to 10000 completes exactly one checkout");
    }

    /// Runs slices under `max_entries` until a reading completes, at most sixteen of them.
    fn complete(&self, max_entries: u64, now: &mut i64) -> MaintenanceReport {
        for _ in 0..16 {
            let report = self.slice(max_entries, now);
            if report.pressure.complete {
                return report;
            }
        }
        panic!("the reading did not complete within sixteen slices");
    }

    /// The usage that a fresh inspection of the workspace measures, with no cursor.
    fn fresh_usage(&self) -> u64 {
        suds_core::pressure::usage(&inspect(
            std::slice::from_ref(&self.root),
            &self.environment,
        ))
    }
}

fn create_repository(repo: &Path, template: &Path) {
    fs::create_dir_all(repo).unwrap();
    let template = format!("--template={}", template.display());
    git(repo, &["init", "-q", "-b", "main", &template]);
    git(repo, &["config", "user.email", "test@example.com"]);
    git(repo, &["config", "user.name", "Test"]);
    fs::write(repo.join("Cargo.toml"), "[package]\n").unwrap();
    fs::write(repo.join(".gitignore"), "target/\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", "initial"]);
    let target = repo.join("target");
    fs::create_dir_all(target.join("debug")).unwrap();
    fs::write(target.join("CACHEDIR.TAG"), "Signature: cargo").unwrap();
    for index in 0..12 {
        fs::write(
            target.join("debug").join(format!("object-{index}")),
            vec![b'o'; 4096],
        )
        .unwrap();
    }
}

fn git(directory: &Path, arguments: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A filesystem of 1000 GiB with half free, so the level follows the arena alone.
fn half_full_filesystem(_: &Path) -> Option<(u64, u64)> {
    Some((1000 * GIB, 500 * GIB))
}

#[test]
fn the_control_stops_a_slice_after_exactly_one_completed_checkout() {
    let workspace = Workspace::new();
    let max_entries = workspace.budget_for_one_checkout();
    let mut now = FUTURE_NOW;
    let first = workspace.slice(max_entries, &mut now);
    assert!(!first.pressure.complete);
    assert_eq!(workspace.completed().len(), 1);

    // Without a change between the slices, the complete reading matches a fresh inspection.
    let complete = workspace.complete(max_entries, &mut now);
    assert_eq!(complete.pressure.usage_bytes, workspace.fresh_usage());
}

#[test]
#[ignore = "reproduces the stale total of a multi-slice cursor, as the module's documentation describes"]
fn a_checkout_removed_between_slices_leaves_the_complete_reading() {
    let workspace = Workspace::new();
    let max_entries = workspace.budget_for_one_checkout();
    let mut now = FUTURE_NOW;
    workspace.slice(max_entries, &mut now);
    let removed = workspace.completed().remove(0);
    let before = workspace.fresh_usage();
    fs::remove_dir_all(&removed).unwrap();
    let after = workspace.fresh_usage();

    let complete = workspace.complete(max_entries, &mut now);
    let excess = complete.pressure.usage_bytes.saturating_sub(after);
    assert_eq!(
        complete.pressure.usage_bytes,
        after,
        "the complete reading exceeds a fresh inspection by {excess} bytes, and the removed checkout held {} bytes",
        before - after
    );
}

#[test]
#[ignore = "reproduces the stale total of a multi-slice cursor, as the module's documentation describes"]
fn a_checkout_replaced_between_slices_counts_its_replacement() {
    let workspace = Workspace::new();
    let max_entries = workspace.budget_for_one_checkout();
    let mut now = FUTURE_NOW;
    workspace.slice(max_entries, &mut now);
    let replaced = workspace.completed().remove(0);
    fs::remove_dir_all(&replaced).unwrap();
    // An unrelated directory of another size takes the checkout's path.
    fs::create_dir_all(&replaced).unwrap();
    fs::write(replaced.join("notes.txt"), vec![b'n'; 64 * 1024]).unwrap();
    let after = workspace.fresh_usage();

    let complete = workspace.complete(max_entries, &mut now);
    assert_eq!(complete.pressure.usage_bytes, after);
}

#[test]
#[ignore = "reproduces the stale total of a multi-slice cursor, as the module's documentation describes"]
fn removals_after_two_partial_slices_leave_the_complete_reading() {
    let workspace = Workspace::new();
    let max_entries = workspace.budget_for_one_checkout();
    let mut now = FUTURE_NOW;
    let first = workspace.slice(max_entries, &mut now);
    let second = workspace.slice(max_entries, &mut now);
    assert!(!first.pressure.complete && !second.pressure.complete);
    let completed = workspace.completed();
    assert_eq!(completed.len(), 2, "two slices complete two checkouts");
    for checkout in &completed {
        fs::remove_dir_all(checkout).unwrap();
    }
    let after = workspace.fresh_usage();

    let complete = workspace.complete(max_entries, &mut now);
    assert_eq!(complete.pressure.usage_bytes, after);
}
