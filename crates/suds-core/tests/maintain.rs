//! Tests of an unattended maintenance run against a temporary repository.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use suds_core::development::{self, Environment};
use suds_core::maintain::{Context, maintain, read_pressure};
use suds_core::organize::journal::{Event, read};
use suds_core::pressure::Level;
use suds_core::reclaim::execute::Authority;
use suds_core::reclaim::git::Git;
use suds_core::reclaim::liveness::Liveness;
use suds_core::reclaim::plan::{
    Candidate, CheckoutScope, Decision, Kept, Observed, Policy, ReclaimPlan, Subject, plan_reclaim,
};
use suds_core::registry::{self, Event as RegistryEvent};
use suds_core::state::{Directories, Settings};
use suds_core::stores::{Programs, TrimState};
use tempfile::TempDir;

mod support;
use support::{git, half_full_filesystem};

const GIB: u64 = 1024 * 1024 * 1024;
/// A time long after the fixture's files changed.
const LATER: i64 = 4_000_000_000;
const PULL_HEAD: &str = "refs/pull/42/head";

/// A workspace with one checkout that holds Cargo's build output, an empty
/// home directory, and a stub of Docker that reports no usage.
struct Fixture {
    _dir: TempDir,
    repo: PathBuf,
    directories: Directories,
    environment: Environment,
    programs: Programs,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let repo = root.join("workspace/repo");
        fs::create_dir_all(repo.join("target/debug")).unwrap();
        git(&repo, &["init"]);
        fs::write(repo.join("Cargo.toml"), "[package]").unwrap();
        fs::write(repo.join(".gitignore"), "target/\n*.local\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "first"]);
        fs::write(repo.join("target/CACHEDIR.TAG"), "Signature: cargo").unwrap();
        fs::write(repo.join("target/debug/app"), "binary").unwrap();

        let docker = root.join("docker");
        support::program(&docker, "#!/bin/sh\necho '{}'\n", "755");
        let environment = Environment {
            home: Some(root.join("home")),
            variables: HashMap::new(),
        };
        Fixture {
            directories: Directories::of(&environment).unwrap(),
            environment,
            programs: Programs {
                docker,
                ..Programs::default()
            },
            repo,
            _dir: dir,
        }
    }

    fn settings(&self, standing_approval: bool) -> Settings {
        Settings {
            roots: vec![self.repo.parent().unwrap().to_path_buf()],
            ceiling_bytes: Some(100 * GIB),
            standing_approval,
            // The fixture's own process tree may hold a process that hides
            // its working directory.
            tolerate_unreadable_processes: true,
            ..Settings::default()
        }
    }

    fn context<'a>(&'a self, git: &'a Git) -> Context<'a> {
        Context {
            directories: &self.directories,
            environment: &self.environment,
            programs: &self.programs,
            git,
            now: LATER,
            filesystem: half_full_filesystem,
        }
    }

    fn add_remote(&self) {
        let root = self.repo.parent().unwrap().parent().unwrap();
        let remote = root.join("remote.git");
        git(root, &["init", "--bare", "remote.git"]);
        git(
            &self.repo,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(&self.repo, &["push", "origin", "main"]);
    }

    fn linked(&self, branch: &str) -> PathBuf {
        let checkout = self.repo.with_file_name(branch);
        git(
            &self.repo,
            &["worktree", "add", "-b", branch, checkout.to_str().unwrap()],
        );
        fs::write(checkout.join("change.txt"), "feature").unwrap();
        git(&checkout, &["add", "change.txt"]);
        git(&checkout, &["commit", "-m", "feature"]);
        fs::create_dir(checkout.join("target")).unwrap();
        fs::write(checkout.join("target/CACHEDIR.TAG"), "Signature: cargo").unwrap();
        fs::write(checkout.join("target/app"), "binary").unwrap();
        // Each test of another rule starts from an ended claim.
        self.end_claim(&checkout);
        checkout
    }

    fn end_claim(&self, checkout: &Path) {
        let registry = self.directories.registry();
        registry::append_ended(&registry, checkout, "session", None, None, 0).unwrap();
    }

    fn release_landed(&self, checkout: &Path) {
        let head = Git::default().head(checkout).unwrap();
        registry::append_ended(
            &self.directories.registry(),
            checkout,
            "bosun",
            Some("wf-1"),
            Some(&head),
            0,
        )
        .unwrap();
    }

    fn landed_checkout(&self) -> PathBuf {
        self.add_remote();
        let checkout = self.linked("feature");
        let tracked_ref = "refs/remotes/origin/pull/42/head";
        git(&checkout, &["push", "origin", &format!("HEAD:{PULL_HEAD}")]);
        git(
            &checkout,
            &["fetch", "origin", &format!("{PULL_HEAD}:{tracked_ref}")],
        );
        self.release_landed(&checkout);
        checkout
    }

    /// The plan by the rules of a landed checkout, as it stands before a run
    /// that reclaims the build state.
    fn landed_plan(&self) -> ReclaimPlan {
        let scan = development::inspect(&self.settings(true).roots, &self.environment);
        let registry = registry::reading(&self.directories.registry());
        let observed = Observed {
            liveness: &Liveness::observe(),
            registry: &registry,
        };
        let policy = Policy {
            idle_seconds: 3600,
            checkouts: CheckoutScope::Landed,
            tolerate_unreadable_processes: true,
            every_reason: false,
        };
        let plan = plan_reclaim(&scan, &observed, &Git::default(), policy, LATER);
        self.reclaim_plan();
        plan
    }

    fn reclaim_plan(&self) -> ReclaimPlan {
        let report = maintain(&self.settings(true), &self.context(&Git::default())).unwrap();
        assert_eq!(
            report.reclaim.unwrap().authority,
            Authority::StandingApproval
        );
        self.journaled_plan()
    }

    fn journaled_plan(&self) -> ReclaimPlan {
        read(&self.directories.journal())
            .unwrap()
            .into_iter()
            .find_map(|record| match record.event {
                Event::ReclaimPlanned { plan } => Some(plan),
                _ => None,
            })
            .unwrap()
    }
}

fn linked_candidate<'a>(plan: &'a ReclaimPlan, checkout: &Path) -> (usize, &'a Candidate) {
    plan.candidates
        .iter()
        .enumerate()
        .find(|(_, candidate)| {
            candidate.subject == Subject::LinkedCheckout && candidate.path.as_path() == checkout
        })
        .unwrap()
}

/// A filesystem of 1000 GiB with 10 GiB free, beyond the hard share.
fn nearly_full_filesystem(_: &Path) -> Option<(u64, u64)> {
    Some((1000 * GIB, 10 * GIB))
}

#[test]
fn a_full_filesystem_raises_the_level_while_the_arena_is_low() {
    let fixture = Fixture::new();
    let git = Git::default();
    let context = Context {
        filesystem: nearly_full_filesystem,
        ..fixture.context(&git)
    };
    let report = maintain(&fixture.settings(false), &context).unwrap();
    let reading = read_pressure(&fixture.directories.pressure()).unwrap();
    assert_eq!(reading, report.pressure);
    assert_eq!(reading.level, Level::Hard);
    assert!(reading.usage_bytes < reading.ceiling_bytes);
    assert_eq!(reading.filesystem_capacity_bytes, Some(1000 * GIB));
    assert_eq!(reading.filesystem_available_bytes, Some(10 * GIB));
}

#[test]
fn only_measures_without_the_standing_approval() {
    let fixture = Fixture::new();
    let git = Git::default();
    let report = maintain(&fixture.settings(false), &fixture.context(&git)).unwrap();
    assert!(!report.standing_approval);
    assert!(report.reclaim.is_none() && report.stores.is_none());
    assert!(fixture.repo.join("target/debug/app").exists());
    assert!(!fixture.directories.journal().exists());

    let reading = read_pressure(&fixture.directories.pressure()).unwrap();
    assert_eq!(reading, report.pressure);
    assert_eq!(reading.level, Level::Normal);
    assert_eq!(reading.ceiling_bytes, 100 * GIB);
    assert!(reading.usage_bytes > 0);
    assert!(!reading.enforced);
    assert!(reading.complete);
    assert_eq!(report.error_count, 0);
    // The run leaves no staged file beside the reading, its lock, and the record of the run.
    let mut state: Vec<_> = fs::read_dir(&fixture.directories.state)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    state.sort();
    assert_eq!(
        state,
        [
            "maintain-last.json",
            "pressure.json",
            "pressure.maintain.lock"
        ]
    );
}

#[test]
fn reports_what_it_could_not_read_and_marks_the_reading_partial() {
    use std::os::unix::fs::MetadataExt;

    let fixture = Fixture::new();
    let hidden = fixture.repo.join("private");
    fs::create_dir(&hidden).unwrap();
    // The superuser reads every directory, so the test holds only for an
    // ordinary user.
    if fs::symlink_metadata(&hidden).unwrap().uid() == 0 {
        return;
    }
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o000)).unwrap();
    let git = Git::default();
    let report = maintain(&fixture.settings(false), &fixture.context(&git));
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o700)).unwrap();
    let report = report.unwrap();
    assert_eq!(report.error_count, 1);
    assert_eq!(report.errors[0].path, hidden.to_string_lossy());
    assert!(!report.pressure.complete);
}

#[test]
fn reclaims_under_the_standing_approval_and_records_that_authority() {
    let fixture = Fixture::new();
    let git = Git::default();
    let report = maintain(&fixture.settings(true), &fixture.context(&git)).unwrap();
    let reclaim = report.reclaim.unwrap();
    assert_eq!(reclaim.authority, Authority::StandingApproval);
    assert_eq!(reclaim.removals.len(), 1);
    assert!(reclaim.removals[0].removed, "{:?}", reclaim.removals);
    assert!(!fixture.repo.join("target").exists());
    assert!(fixture.repo.join("Cargo.toml").exists());
    assert!(report.stores.unwrap().trims.is_empty());

    let records = read(&fixture.directories.journal()).unwrap();
    assert!(records.iter().any(|record| matches!(
        record.event,
        Event::ReclaimStarted {
            authority: Authority::StandingApproval,
            ..
        }
    )));
}

/// The rules of a landed checkout admit it, and a run that no person approved
/// still names no checkout.
#[test]
fn an_unattended_run_names_no_checkout() {
    let fixture = Fixture::new();
    let checkout = fixture.landed_checkout();
    let head = Git::default().head(&checkout).unwrap();
    let admitted = fixture.landed_plan();
    let (_, candidate) = linked_candidate(&admitted, &checkout);
    assert_eq!(
        candidate.decision,
        Decision::Remove,
        "{:?}",
        candidate.evidence
    );
    let proof =
        format!("the remote-tracking reference refs/remotes/origin/pull/42/head holds {head}");
    assert!(candidate.evidence.contains(&proof));

    let plan = fixture.journaled_plan();
    assert!(
        plan.candidates
            .iter()
            .all(|candidate| candidate.subject != Subject::LinkedCheckout)
    );
    assert!(checkout.join("change.txt").exists());
    assert!(!checkout.join("target").exists());
}

#[test]
fn keeps_a_landed_checkout_with_an_ignored_file() {
    let fixture = Fixture::new();
    let checkout = fixture.landed_checkout();
    let ignored = checkout.join("secrets.local");
    fs::write(&ignored, "local work").unwrap();
    let git = Git::default();
    assert!(git.is_clean(&checkout).unwrap());
    assert_eq!(git.unpushed(&checkout).unwrap(), 0);

    let plan = fixture.landed_plan();
    let (_, candidate) = linked_candidate(&plan, &checkout);
    assert_eq!(candidate.kept, Some(Kept::UnaccountedContent));
    assert_eq!(
        candidate.evidence.last(),
        Some(&format!("Suds could not account for {}", ignored.display()))
    );
    assert_eq!(fs::read_to_string(ignored).unwrap(), "local work");
    assert!(!checkout.join("target").exists());
}

#[test]
fn keeps_a_landed_checkout_with_an_ignored_empty_directory() {
    let fixture = Fixture::new();
    let checkout = fixture.landed_checkout();
    let ignored = checkout.join("empty.local");
    fs::create_dir(&ignored).unwrap();
    assert!(Git::default().is_clean(&checkout).unwrap());

    let plan = fixture.landed_plan();
    let (_, candidate) = linked_candidate(&plan, &checkout);
    assert_eq!(candidate.kept, Some(Kept::UnaccountedContent));
    assert_eq!(
        candidate.evidence.last(),
        Some(&format!("Suds could not account for {}", ignored.display()))
    );
    assert!(ignored.is_dir());
}

#[test]
fn keeps_a_landed_checkout_with_a_linked_checkout_beneath_it() {
    let fixture = Fixture::new();
    let checkout = fixture.landed_checkout();
    let nested = checkout.join("target/nested");
    git(
        &fixture.repo,
        &["worktree", "add", "--detach", nested.to_str().unwrap()],
    );
    assert!(Git::default().is_clean(&checkout).unwrap());

    let plan = fixture.landed_plan();
    let (_, candidate) = linked_candidate(&plan, &checkout);
    assert_eq!(candidate.kept, Some(Kept::HoldsCheckout));
    assert_eq!(
        candidate.evidence.last(),
        Some(&format!(
            "the checkout {} lies beneath it",
            nested.display()
        ))
    );
    assert!(nested.join(".git").is_file());
}

#[test]
fn keeps_a_pushed_checkout_after_an_ordinary_release() {
    let fixture = Fixture::new();
    fixture.add_remote();
    let checkout = fixture.linked("feature");
    git(&checkout, &["push", "origin", "feature"]);
    registry::append(
        &fixture.directories.registry(),
        &checkout,
        "bosun",
        Some("wf-1"),
        RegistryEvent::Released,
        0,
    )
    .unwrap();

    let plan = fixture.landed_plan();
    assert_eq!(
        linked_candidate(&plan, &checkout).1.kept,
        Some(Kept::Claimed)
    );
    assert!(checkout.join("change.txt").exists());
    assert!(checkout.join("target/app").exists());
}

#[test]
fn keeps_a_landed_checkout_that_a_second_client_still_holds() {
    let fixture = Fixture::new();
    let checkout = fixture.linked("feature");
    for (client, attempt) in [("bosun", "wf-1"), ("editor", "edit-1")] {
        registry::append(
            &fixture.directories.registry(),
            &checkout,
            client,
            Some(attempt),
            RegistryEvent::Registered,
            0,
        )
        .unwrap();
    }
    fixture.release_landed(&checkout);

    let plan = fixture.landed_plan();
    assert_eq!(
        linked_candidate(&plan, &checkout).1.kept,
        Some(Kept::Registered)
    );
    let build = plan
        .candidates
        .iter()
        .find(|candidate| candidate.path.as_path() == checkout.join("target"))
        .unwrap();
    assert_eq!(build.kept, Some(Kept::Registered));
    assert!(checkout.join("target/app").exists());
}

#[test]
fn refuses_settings_without_a_root() {
    let fixture = Fixture::new();
    let git = Git::default();
    let settings = Settings::default();
    assert!(maintain(&settings, &fixture.context(&git)).is_err());
}

/// Each path beneath `root` apart from a repository's own data, where Git
/// records what a removal changes.
fn paths(root: &Path) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|name| name == ".git") {
                continue;
            }
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                pending.push(path.clone());
            }
            found.insert(path);
        }
    }
    found
}

/// An unattended run over a workstation in small. The test compares every
/// path before and after the run, so a removal that no rule names fails it.
#[test]
fn an_unattended_run_removes_exactly_what_its_rules_name() {
    let mut fixture = Fixture::new();
    let root = fs::canonicalize(fixture._dir.path()).unwrap();
    let cache = root.join("go-build");
    for n in 0..256 {
        fs::create_dir_all(cache.join(format!("{n:02x}"))).unwrap();
    }
    fs::write(cache.join("README"), "cache").unwrap();
    fs::write(cache.join("trim.txt"), "0").unwrap();
    fs::create_dir(cache.join("fuzz")).unwrap();
    fs::write(cache.join("fuzz/corpus"), "kept").unwrap();
    let entry = |first: &str| {
        let path = cache
            .join(first)
            .join(format!("{first}{}-d", "b".repeat(62)));
        fs::write(&path, vec![1u8; 65536]).unwrap();
        path
    };
    let stale = entry("0a");
    let recent = entry("0b");
    let used = SystemTime::UNIX_EPOCH + Duration::from_secs(LATER as u64 - 60);
    fs::File::open(&recent).unwrap().set_modified(used).unwrap();
    fixture
        .environment
        .variables
        .insert("GOCACHE".to_owned(), cache.clone().into());

    let landed = fixture.landed_checkout();
    // Work that only this workstation holds, and a checkout that a client holds.
    let unpushed = fixture.linked("unpushed");
    // Each linked checkout commits the same content, and an equal commit
    // has the pushed commit's identity, so this one needs its own.
    fs::write(unpushed.join("only.txt"), "only here").unwrap();
    git(&unpushed, &["add", "only.txt"]);
    git(&unpushed, &["commit", "-m", "only here"]);
    fixture.release_landed(&unpushed);
    let changed = fixture.linked("changed");
    fs::write(changed.join("change.txt"), "edited").unwrap();
    fixture.release_landed(&changed);
    let held = fixture.linked("held");
    registry::append(
        &fixture.directories.registry(),
        &held,
        "bosun",
        Some("wf-2"),
        RegistryEvent::Registered,
        0,
    )
    .unwrap();

    let mut settings = fixture.settings(true);
    settings.budgets.insert("go.build-cache".to_owned(), 0);
    let before = paths(&root);
    let report = maintain(&settings, &fixture.context(&Git::default())).unwrap();
    let after = paths(&root);

    let trims = report.stores.unwrap().trims;
    assert_eq!(trims.len(), 1, "{trims:?}");
    assert_eq!(trims[0].failure, None);
    let beneath = |tree: &Path| {
        before
            .iter()
            .filter(|path| path.starts_with(tree))
            .cloned()
            .collect()
    };
    let mut expected: BTreeSet<PathBuf> = BTreeSet::new();
    for target in [&fixture.repo, &landed, &unpushed, &changed] {
        let gone: BTreeSet<PathBuf> = beneath(&target.join("target"));
        expected.extend(gone);
    }
    expected.insert(stale);
    let removed: BTreeSet<PathBuf> = before.difference(&after).cloned().collect();
    assert_eq!(removed, expected);
    let state = &fixture.directories.state;
    let added: Vec<_> = after
        .difference(&before)
        .filter(|path| !path.starts_with(state))
        .collect();
    assert!(added.is_empty(), "{added:?}");
    assert!(held.join("target/app").exists() && recent.exists());
    assert_eq!(
        fs::read_to_string(changed.join("change.txt")).unwrap(),
        "edited"
    );

    // A second run finds nothing more to remove.
    maintain(&settings, &fixture.context(&Git::default())).unwrap();
    assert_eq!(paths(&root), after);
}

/// A build that rewrites one file of a checkout's build state until a file
/// appears. It fails as soon as the build state loses an entry.
struct RunningBuild {
    child: std::process::Child,
    stop: PathBuf,
}

impl RunningBuild {
    fn start(target: &Path, directory: &Path, stop: PathBuf) -> Self {
        // A write to a file that exists leaves its directory's time alone, so
        // the file's own time carries the recent write.
        let script = "i=0; while [ ! -e \"$2\" ]; do i=$((i+1)); \
                      [ -e \"$1/app\" ] && [ -e \"$1/CACHEDIR.TAG\" ] || exit 8; \
                      echo $i > \"$1/app\" || exit 7; \
                      [ $i -eq 3 ] && : > \"$2.began\"; sleep 0.02; done";
        let child = Command::new("sh")
            .args(["-c", script, "build"])
            .arg(target)
            .arg(&stop)
            .current_dir(directory)
            .spawn()
            .unwrap();
        let began = std::time::Instant::now();
        while !stop.with_extension("began").exists() {
            assert!(began.elapsed() < Duration::from_secs(20), "no build began");
            std::thread::sleep(Duration::from_millis(10));
        }
        RunningBuild { child, stop }
    }

    fn finish(mut self) -> Option<i32> {
        fs::write(&self.stop, "").unwrap();
        self.child.wait().unwrap().code()
    }
}

impl Drop for RunningBuild {
    /// A failed test leaves no build behind.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Sets every entry beneath `tree` to a time `hours` before now.
fn age(tree: &Path, hours: u64) {
    let time = SystemTime::now() - Duration::from_secs(hours * 3600);
    for path in paths(tree).iter().rev() {
        fs::File::open(path).unwrap().set_modified(time).unwrap();
    }
    fs::File::open(tree).unwrap().set_modified(time).unwrap();
}

/// Each protection alone spares a running build. Under the far time no write
/// is recent, so only the process's working directory keeps the first build.
/// The second build works elsewhere, so only its recent writes keep it.
#[test]
fn an_unattended_run_spares_a_running_build() {
    for inside in [true, false] {
        let fixture = Fixture::new();
        let root = fs::canonicalize(fixture._dir.path()).unwrap();
        let building = fixture.linked("building");
        let idle = fixture.linked("idle");
        for checkout in [&building, &idle, &fixture.repo] {
            age(&checkout.join("target"), 5);
        }
        let target = building.join("target");
        let directory = if inside {
            building.as_path()
        } else {
            root.as_path()
        };
        let build = RunningBuild::start(&target, directory, root.join("stop"));
        // A change within the plan's own second counts as later.
        std::thread::sleep(Duration::from_millis(1100));
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap();
        let now = if inside {
            LATER
        } else {
            i64::try_from(now.as_secs()).unwrap()
        };
        let git = Git::default();
        let context = Context {
            now,
            ..fixture.context(&git)
        };
        maintain(&fixture.settings(true), &context).unwrap();
        // A build that stops right after a removal would not notice it.
        let survived = ["CACHEDIR.TAG", "app"].map(|name| target.join(name).exists());
        let code = build.finish();
        assert_eq!(survived, [true; 2], "inside: {inside}");
        assert_eq!(code, Some(0), "inside: {inside}");
        // The plan states the rule, so no later refusal stands in for it.
        let kept = if inside {
            Kept::InUse
        } else {
            Kept::RecentlyModified
        };
        let plan = fixture.journaled_plan();
        let candidate = plan
            .candidates
            .iter()
            .find(|candidate| candidate.path.as_path() == target)
            .unwrap();
        assert_eq!(candidate.kept, Some(kept), "{candidate:?}");
        // The same run removes the build state that nothing uses.
        assert!(!idle.join("target").exists(), "inside: {inside}");
        assert!(!fixture.repo.join("target").exists(), "inside: {inside}");
    }
}

#[test]
fn publishes_post_maintenance_pressure_recovery_and_headroom() {
    let fixture = Fixture::new();
    // Seed a large build artifact in the main checkout's target directory so
    // initial pressure hits Hard against a tight ceiling, then drops after
    // maintain removes target/.
    let payload = vec![b'x'; 2 * 1024 * 1024];
    fs::write(fixture.repo.join("target/big.bin"), &payload).unwrap();
    let mut settings = fixture.settings(true);
    settings.ceiling_bytes = Some(1024 * 1024);

    let report = maintain(&settings, &fixture.context(&Git::default())).unwrap();
    assert!(!fixture.repo.join("target").exists());
    assert!(report.filesystem_available_before_bytes.is_some());
    assert!(report.filesystem_available_after_bytes.is_some());
    // Post-maintenance measurement reflects the reduced usage and starts the
    // transition window while preserving the 5-minute recovery delay.
    assert!(
        report.pressure.usage_bytes < 800 * 1024,
        "post-cleanup usage {} exceeds soft threshold",
        report.pressure.usage_bytes
    );
    assert_eq!(report.pressure.level, Level::Hard);
    assert!(
        report.pressure.lower_since.is_some(),
        "recovery transition window did not start after cleanup"
    );
    let saved = read_pressure(&fixture.directories.pressure()).unwrap();
    assert_eq!(saved, report.pressure);
}

#[test]
fn lock_wait_does_not_backdate_initial_observation_or_bypass_transition() {
    let fixture = Fixture::new();
    let mut settings = fixture.settings(true);
    settings.ceiling_bytes = Some(1024 * 1024);

    // Seed an existing Hard pressure reading at t = 1000 with no pending recovery.
    let initial = suds_core::pressure::Pressure {
        schema: suds_core::pressure::PRESSURE_SCHEMA.to_owned(),
        observed_at: "1970-01-01T00:16:40Z".to_owned(),
        level: Level::Hard,
        lower_since: None,
        usage_bytes: 1024 * 1024,
        ceiling_bytes: 1024 * 1024,
        enforced: false,
        filesystem_available_bytes: Some(10 * 1024 * 1024),
        filesystem_capacity_bytes: None,
        complete: true,
    };
    fs::create_dir_all(&fixture.directories.state).unwrap();
    fs::write(
        fixture.directories.pressure(),
        serde_json::to_vec(&initial).unwrap(),
    )
    .unwrap();

    // Caller starts at t = 1000, waits 600 seconds on the maintenance lock,
    // then observes low usage at t = 1600 and finishes post-cleanup at t = 1600.
    let git = Git::default();
    let mut context = fixture.context(&git);
    context.now = 1000;
    let mut clock = || 1600;
    let report = suds_core::maintain::maintain_with_clock(&settings, &context, &mut clock).unwrap();

    // Hard stays held because the 300-second transition started at the fresh
    // post-lock observation (1600), not the stale start time (1000).
    assert_eq!(report.pressure.level, Level::Hard);
    assert_eq!(
        report.pressure.observed_at, "1970-01-01T00:26:40Z",
        "observed_at must not backdate to lock-wait start"
    );
    assert_eq!(
        report.pressure.lower_since.as_deref(),
        Some("1970-01-01T00:26:40Z"),
        "recovery transition must start at the fresh post-lock observation"
    );
}

/// The record of the last run, as JSON.
fn last_record(directories: &Directories) -> serde_json::Value {
    let text = fs::read_to_string(directories.maintain_last()).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_cancelled_run_records_its_stop_and_the_phase_that_saw_it() {
    let fixture = Fixture::new();
    let budget = suds_core::budget::Budget::for_maintenance();
    let cancel = std::sync::Arc::clone(&budget.cancel);
    // The run reads its clock once its scan ends, so the cancellation arrives after the scan finished its work and
    // stops the reclamation, the first phase that it denies work.
    let mut clock = || {
        cancel.store(true, std::sync::atomic::Ordering::Release);
        LATER
    };
    let git = Git::default();
    let report = suds_core::maintain::maintain_with_budget(
        &fixture.settings(true),
        &fixture.context(&git),
        &budget,
        &mut clock,
    )
    .unwrap();
    assert_eq!(
        report.outcome,
        suds_core::budget::ExecutionOutcome::Cancelled
    );
    assert!(report.is_partial());
    assert_eq!(
        report.incomplete.first(),
        Some(&suds_core::maintain::IncompleteReason::BudgetStopped {
            cause: suds_core::budget::StopCause::Cancelled,
            phase: suds_core::maintain::Phase::Reclaim,
        })
    );
    assert_eq!(report.budget.max_entries, Some(5_000_000));
    assert_eq!(report.budget.max_helper_launches, 256);
    assert!(report.budget.entries_visited > 0);
    // The cancellation stops the reclamation before it removes anything.
    assert!(fixture.repo.join("target/debug/app").exists());

    let record = last_record(&fixture.directories);
    assert_eq!(record["partial"], true);
    assert_eq!(
        record["report"]["incomplete"][0],
        serde_json::json!({"reason": "budget_stopped", "cause": "cancelled", "phase": "reclaim"})
    );
}

#[test]
fn an_attempt_that_never_holds_the_lock_keeps_the_last_run_record() {
    let fixture = Fixture::new();
    let git = Git::default();
    maintain(&fixture.settings(false), &fixture.context(&git)).unwrap();
    let before = fs::read(fixture.directories.maintain_last()).unwrap();

    // A cancellation before the lock stops the attempt, and an older attempt can finish after a newer run, so it
    // records only its stage, in a file of its own.
    let budget = suds_core::budget::Budget::for_maintenance();
    budget
        .cancel
        .store(true, std::sync::atomic::Ordering::Release);
    let mut clock = || LATER;
    let cancelled = suds_core::maintain::maintain_with_budget(
        &fixture.settings(false),
        &fixture.context(&git),
        &budget,
        &mut clock,
    );
    assert!(cancelled.is_err(), "{cancelled:?}");
    assert_eq!(
        fs::read(fixture.directories.maintain_last()).unwrap(),
        before
    );
    let text = fs::read_to_string(fixture.directories.maintain_attempt()).unwrap();
    let attempt: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(attempt["schema"], "suds.maintain-attempt/v1");
    assert_eq!(attempt["stage"], "lock");

    // Settings that name no root stop the attempt before the lock as well.
    let rootless = maintain(&Settings::default(), &fixture.context(&git));
    assert!(rootless.is_err());
    assert_eq!(
        fs::read(fixture.directories.maintain_last()).unwrap(),
        before
    );
    let text = fs::read_to_string(fixture.directories.maintain_attempt()).unwrap();
    let attempt: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(attempt["stage"], "roots");
}

#[test]
fn a_run_that_returns_last_never_replaces_the_record_of_a_later_run() {
    let fixture = Fixture::new();
    let settings = fixture.settings(false);
    let lock = fixture
        .directories
        .pressure()
        .with_extension("maintain.lock");
    let first_time = 1_000_000;
    let second_time = 2_000_000;
    let (first, second) = std::thread::scope(|scope| {
        let second_run = std::cell::RefCell::new(None);
        let second_result = std::cell::RefCell::new(None);
        let mut after_record = || {
            // The first run has written its record and still holds the lock, so no other caller can take it here.
            assert_eq!(
                last_record(&fixture.directories)["report"]["pressure"]["observed_at"],
                suds_core::timestamp::format_utc(first_time)
            );
            let probe = registry::lock_bounded(
                &lock,
                &std::sync::atomic::AtomicBool::new(false),
                Duration::from_millis(50),
                "probe",
            );
            assert!(
                probe.is_err(),
                "the lock was free once the first run had recorded"
            );
            *second_run.borrow_mut() = Some(scope.spawn(|| {
                let git = Git::default();
                let mut clock = || second_time;
                suds_core::maintain::maintain_with_clock(
                    &settings,
                    &fixture.context(&git),
                    &mut clock,
                )
            }));
        };
        // The second run takes the lock, records, and returns before the first run delivers its own result, so
        // the first run completes last.
        let mut after_unlock = || {
            let handle = second_run.borrow_mut().take().unwrap();
            *second_result.borrow_mut() = Some(handle.join().unwrap());
        };
        let git = Git::default();
        let mut clock = || first_time;
        let first = suds_core::maintain::maintain_with_hooks(
            &settings,
            &fixture.context(&git),
            &suds_core::budget::Budget::for_maintenance(),
            &mut clock,
            false,
            suds_core::maintain::MaintainHooks {
                after_record: Some(&mut after_record),
                after_unlock: Some(&mut after_unlock),
            },
        );
        (first, second_result.into_inner().unwrap())
    });
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(first.record_failure, None);
    assert_eq!(second.record_failure, None);
    let record = last_record(&fixture.directories);
    assert_eq!(record["schema"], "suds.maintain-last/v1");
    assert_eq!(record["partial"], false);
    assert_eq!(record["report"], serde_json::to_value(&second).unwrap());
    assert_eq!(
        record["report"]["pressure"]["observed_at"],
        suds_core::timestamp::format_utc(second_time)
    );
}

#[test]
fn a_cancellation_after_an_observation_finished_stops_nothing() {
    let fixture = Fixture::new();
    let budget = suds_core::budget::Budget::for_maintenance();
    let cancel = std::sync::Arc::clone(&budget.cancel);
    let mut clock = || {
        cancel.store(true, std::sync::atomic::Ordering::Release);
        LATER
    };
    let git = Git::default();
    let report = suds_core::maintain::maintain_with_budget(
        &fixture.settings(false),
        &fixture.context(&git),
        &budget,
        &mut clock,
    )
    .unwrap();
    // The observation had finished its work when the cancellation arrived, so no stop belongs in the report.
    assert!(report.pressure.complete);
    assert_eq!(report.incomplete, []);
    assert!(!report.is_partial());
}

/// A reclaiming cursor over the fixture's workspace with `completed` and `pending` checkouts.
fn write_cursor(
    fixture: &Fixture,
    completed: Vec<PathBuf>,
    pending: Vec<PathBuf>,
    had_errors: bool,
    measurement_invalidated: bool,
) {
    let cursor = suds_core::state::MaintainCursor {
        schema: suds_core::state::MAINTAIN_CURSOR_SCHEMA.to_owned(),
        mode: suds_core::state::MaintainCursorMode::Reclaim,
        roots: fixture.settings(true).roots,
        completed_checkouts: completed,
        pending_checkouts: pending,
        completed_stores: Vec::new(),
        discovered_machine_paths: Vec::new(),
        accumulated_usage_bytes: 4096,
        workspaces_counted: true,
        had_errors,
        measurement_invalidated,
        dedup: suds_core::state::CursorDedup::default(),
        updated_at: "2096-10-02T07:06:40Z".to_owned(),
        store_measures: Vec::new(),
    };
    suds_core::state::write_maintain_cursor(
        &fixture
            .directories
            .maintain_cursor(suds_core::state::MaintainCursorMode::Reclaim),
        &cursor,
    )
    .unwrap();
}

#[test]
fn an_invalidated_cursor_with_nothing_left_records_a_partial_run() {
    let fixture = Fixture::new();
    write_cursor(
        &fixture,
        vec![fixture.repo.clone()],
        Vec::new(),
        false,
        true,
    );
    let git = Git::default();
    let report = maintain(&fixture.settings(true), &fixture.context(&git)).unwrap();
    assert!(!report.pressure.complete);
    assert!(report.is_partial());
    assert!(
        report
            .incomplete
            .contains(&suds_core::maintain::IncompleteReason::EarlierSliceInvalidated),
        "{:?}",
        report.incomplete
    );
    assert_eq!(last_record(&fixture.directories)["partial"], true);
}

#[test]
fn a_complete_measurement_after_reclamation_supersedes_the_cursor_conditions() {
    let fixture = Fixture::new();
    write_cursor(
        &fixture,
        Vec::new(),
        vec![fixture.repo.clone()],
        true,
        false,
    );
    let git = Git::default();
    let report = maintain(&fixture.settings(true), &fixture.context(&git)).unwrap();
    // The run measured every root again after its reclamation, so the earlier slice's errors no longer describe
    // the reading that it leaves.
    assert!(report.pressure.complete, "{report:?}");
    assert_eq!(report.incomplete, []);
    assert!(!report.is_partial());
    assert_eq!(last_record(&fixture.directories)["partial"], false);
}

#[test]
fn a_cancellation_after_an_incomplete_observation_stops_nothing() {
    let fixture = Fixture::new();
    let mut settings = fixture.settings(false);
    // A second root that does not exist leaves the observation incomplete through a traversal error.
    settings.roots.push(
        fixture
            .repo
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("absent"),
    );
    let budget = suds_core::budget::Budget::for_maintenance();
    let cancel = std::sync::Arc::clone(&budget.cancel);
    let mut clock = || {
        cancel.store(true, std::sync::atomic::Ordering::Release);
        LATER
    };
    let git = Git::default();
    let report = suds_core::maintain::maintain_with_budget(
        &settings,
        &fixture.context(&git),
        &budget,
        &mut clock,
    )
    .unwrap();
    // The traversal error left the observation short, and the cancellation arrived after its work.
    assert!(report.is_partial());
    assert_ne!(
        report.outcome,
        suds_core::budget::ExecutionOutcome::Cancelled
    );
    assert!(
        report.incomplete.iter().all(|reason| !matches!(
            reason,
            suds_core::maintain::IncompleteReason::BudgetStopped { .. }
        )),
        "{:?}",
        report.incomplete
    );
    assert!(
        report.incomplete.iter().any(|reason| matches!(
            reason,
            suds_core::maintain::IncompleteReason::TraversalErrors { .. }
        )),
        "{:?}",
        report.incomplete
    );
}

#[test]
fn a_cancellation_after_the_final_measurement_stops_nothing() {
    let fixture = Fixture::new();
    let second = fixture
        .repo
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("second");
    fs::create_dir_all(&second).unwrap();
    fs::write(second.join("notes.txt"), "notes").unwrap();
    let mut settings = fixture.settings(true);
    settings.roots.push(second.clone());
    let budget = suds_core::budget::Budget::for_maintenance();
    let cancel = std::sync::Arc::clone(&budget.cancel);
    let mut readings = 0;
    // The first reading follows the scan, and the second follows the measurement after the reclamation. Removing
    // the second root between them leaves that measurement short, and the cancellation arrives after it.
    let mut clock = || {
        readings += 1;
        if readings == 1 {
            fs::remove_dir_all(&second).unwrap();
        } else {
            cancel.store(true, std::sync::atomic::Ordering::Release);
        }
        LATER
    };
    let git = Git::default();
    let report = suds_core::maintain::maintain_with_budget(
        &settings,
        &fixture.context(&git),
        &budget,
        &mut clock,
    )
    .unwrap();
    assert_eq!(readings, 2, "the run measured again after its reclamation");
    // The removed root, not the cancellation, left the measurement short.
    assert_eq!(report.outcome, suds_core::budget::ExecutionOutcome::Partial);
    assert!(
        report
            .incomplete
            .contains(&suds_core::maintain::IncompleteReason::PostScanIncomplete),
        "{:?}",
        report.incomplete
    );
    assert!(
        report.incomplete.iter().all(|reason| !matches!(
            reason,
            suds_core::maintain::IncompleteReason::BudgetStopped { .. }
        )),
        "{:?}",
        report.incomplete
    );
}

/// A pass that resumes a cursor trims no store and states why. A store that an earlier slice measured, and that this
/// slice does not measure again, keeps that slice's measure, its time, and its deficit.
#[test]
fn a_resumed_pass_keeps_the_deficit_that_an_earlier_slice_measured() {
    let fixture = Fixture::new();
    let npm = fixture.environment.home.as_ref().unwrap().join(".npm");
    fs::create_dir_all(npm.join("_cacache")).unwrap();
    fs::write(npm.join("_cacache").join("entry"), "n").unwrap();
    let mut settings = fixture.settings(true);
    settings.budgets.insert("npm.cache".to_owned(), 1);
    // The cursor states that an earlier slice measured npm's store whole, at a size that no walk of this fixture
    // reads, so only the cursor can supply it. The budget changed since, and the deficit stays the one that the
    // earlier slice measured against its own budget.
    let earlier = suds_core::state::StoreMeasure {
        id: "npm.cache".to_owned(),
        path: suds_core::organize::native::NativePath::new(npm.clone()),
        allocated_bytes: Some(777),
        unmeasured_reason: None,
        budget_bytes: Some(100),
        measured_at: "2096-10-02T07:06:40Z".to_owned(),
    };
    // The earlier slice found uv's store and could not examine it, so the pass reports it with no size.
    let uv = suds_core::state::StoreMeasure {
        id: "uv.cache".to_owned(),
        path: suds_core::organize::native::NativePath::new(npm.with_file_name("uv-elsewhere")),
        allocated_bytes: None,
        unmeasured_reason: Some("Suds could not examine the store".to_owned()),
        budget_bytes: Some(200),
        measured_at: "2096-10-02T07:06:40Z".to_owned(),
    };
    let cursor = cursor_of_stores(
        settings.roots.clone(),
        vec!["npm.cache".to_owned()],
        777,
        vec![earlier, uv],
    );
    let report = resume_the_pass(&fixture, &settings, &cursor);
    let store = unscheduled(&report, "npm.cache");
    assert_eq!(store.state, suds_core::stores::TrimState::NotScheduled);
    assert_eq!(store.measured_bytes, Some(777));
    assert_eq!(store.budget_bytes, Some(100));
    assert_eq!(store.deficit_bytes, Some(677));
    let reason = store.reason.as_deref().unwrap();
    assert!(
        reason.contains("an earlier slice measured the store at 2096-10-02T07:06:40Z"),
        "{reason}"
    );
    let uv = unscheduled(&report, "uv.cache");
    assert_eq!(uv.state, suds_core::stores::TrimState::NotMeasured);
    assert_eq!(uv.measured_bytes, None);
    assert_eq!(uv.budget_bytes, Some(200));
    assert_eq!(uv.deficit_bytes, None);
    let reason = uv.reason.as_deref().unwrap();
    assert!(reason.contains("in an earlier slice"), "{reason}");
}

/// A first scan that reads short trims no store and names the incomplete scan, not a pass in slices.
#[test]
fn an_incomplete_first_scan_names_its_own_reason_for_no_trim() {
    use std::os::unix::fs::MetadataExt;
    let fixture = Fixture::new();
    let hidden = fixture.repo.join("private");
    fs::create_dir(&hidden).unwrap();
    // The superuser reads every directory, so the test holds only for an ordinary user.
    if fs::symlink_metadata(&hidden).unwrap().uid() == 0 {
        return;
    }
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o000)).unwrap();
    let git = Git::default();
    let report = maintain(&fixture.settings(true), &fixture.context(&git));
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o700)).unwrap();
    let report = report.unwrap();
    assert!(report.stores.is_none());
    let reason = report.stores_skipped.as_deref().unwrap();
    assert!(
        reason.contains("is incomplete"),
        "{reason}: {:?} {:?}",
        report.incomplete,
        report.outcome
    );
}

/// A slice that measures a store whole and leaves the pass unfinished writes the store's measure, its directory, and
/// its time to the cursor, for a later slice to report.
#[test]
fn a_bounded_slice_writes_each_measured_store_to_the_cursor() {
    let fixture = Fixture::new();
    let npm = fixture.environment.home.as_ref().unwrap().join(".npm");
    fs::create_dir_all(npm.join("_cacache")).unwrap();
    fs::write(npm.join("_cacache").join("entry"), "n").unwrap();
    // The walk measures the stores in a fixed order, and Lima's directory follows npm's, so a slice can complete
    // npm's store and stop within Lima's.
    let lima = fixture.environment.home.as_ref().unwrap().join(".lima");
    fs::create_dir_all(&lima).unwrap();
    for index in 0..300 {
        fs::write(lima.join(format!("disk-{index}")), "d").unwrap();
    }
    let settings = fixture.settings(true);
    let git = Git::default();
    // The search finds a cap of entries whose first slice measures the store and leaves the pass unfinished, since
    // the scanner's own entries shift with the fixture.
    for max_entries in 1..=512 {
        let state = &fixture.directories.state;
        if state.exists() {
            fs::remove_dir_all(state).unwrap();
        }
        let budget = suds_core::budget::Budget {
            max_entries: Some(max_entries),
            pace_every: 0,
            background_priority: false,
            ..suds_core::budget::Budget::for_maintenance()
        };
        let mut clock = || LATER;
        suds_core::maintain::maintain_with_budget(
            &settings,
            &fixture.context(&git),
            &budget,
            &mut clock,
        )
        .unwrap();
        let Some(cursor) = suds_core::state::read_maintain_cursor(
            &fixture
                .directories
                .maintain_cursor(suds_core::state::MaintainCursorMode::Reclaim),
        ) else {
            continue;
        };
        let Some(measure) = cursor
            .store_measures
            .iter()
            .find(|measure| measure.id == "npm.cache" && measure.allocated_bytes.is_some())
        else {
            continue;
        };
        assert_eq!(measure.path.as_path(), npm);
        // An inspection of its own measures the store again, and the slice's clock dates the measure.
        let inspected = development::inspect(&[], &fixture.environment);
        let store = inspected
            .stores
            .iter()
            .find(|store| store.id == "npm.cache")
            .unwrap();
        assert_eq!(measure.allocated_bytes, Some(store.measure.allocated_bytes));
        assert_eq!(measure.measured_at, suds_core::timestamp::format_utc(LATER));
        return;
    }
    panic!("no cap of entries up to 512 left a cursor with the store's measure");
}

/// A store that the scan found but could not examine reads as not measured in a run that trims no store, apart from
/// a store that the run measured.
#[test]
fn a_store_that_the_scan_could_not_examine_reads_as_not_measured() {
    let fixture = Fixture::new();
    let home = fixture.environment.home.as_ref().unwrap();
    let elsewhere = home.join("elsewhere-npm");
    fs::create_dir_all(elsewhere.join("_cacache")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, home.join(".npm")).unwrap();
    let git = Git::default();
    let report = maintain(&fixture.settings(false), &fixture.context(&git)).unwrap();
    assert!(report.stores_skipped.is_some());
    let npm = report
        .unscheduled_stores
        .iter()
        .find(|store| store.store == "npm.cache")
        .unwrap_or_else(|| panic!("{:?}", report.unscheduled_stores));
    assert_eq!(npm.state, suds_core::stores::TrimState::NotMeasured);
    assert_eq!(npm.measured_bytes, None);
    assert_eq!(npm.deficit_bytes, None);
    // The budget is a setting, so a store without a size still states it.
    assert!(npm.budget_bytes.is_some());
}

/// Runs a pass with a cap of `max_entries` over a root of loose files and no checkout, so the scan stops before it
/// queues any work. Returns the reason that the run trimmed no store, after it checks that no cursor remains.
fn stop_over_loose_files(max_entries: u64) -> String {
    let fixture = Fixture::new();
    let mut budget = suds_core::budget::Budget::for_maintenance();
    budget.max_entries = Some(max_entries);
    let root = TempDir::new().unwrap();
    for index in 0..64 {
        fs::write(root.path().join(format!("file-{index}")), "f").unwrap();
    }
    let mut settings = fixture.settings(true);
    settings.roots = vec![fs::canonicalize(root.path()).unwrap()];
    let mut clock = || LATER;
    let git = Git::default();
    let report = suds_core::maintain::maintain_with_budget(
        &settings,
        &fixture.context(&git),
        &budget,
        &mut clock,
    )
    .unwrap();
    let cursor = suds_core::state::read_maintain_cursor(
        &fixture
            .directories
            .maintain_cursor(suds_core::state::MaintainCursorMode::Reclaim),
    );
    assert!(cursor.is_none(), "{cursor:?}");
    report.stores_skipped.unwrap()
}

/// A scan that stops before it measures any work whole leaves no cursor, so the next run starts a fresh pass, and
/// the reason names the stop rather than a later slice.
#[test]
fn a_stop_with_nothing_to_resume_names_the_stop() {
    let reason = stop_over_loose_files(1);
    assert!(reason.contains("limit of entries"), "{reason}");
    assert!(!reason.contains("more than one slice"), "{reason}");
}

/// A scan that meets the cap of its slice before it records any progress leaves no cursor, and the reason names the
/// cap rather than a later slice.
#[test]
fn a_capped_slice_with_nothing_to_resume_names_the_cap() {
    let reason = stop_over_loose_files(5);
    assert!(reason.contains("the cap of its slice"), "{reason}");
}

/// A cursor whose store states neither a size nor the reason it has none, or both, resets like any damaged cursor.
#[test]
fn a_cursor_with_a_contradictory_store_resets() {
    let fixture = Fixture::new();
    let path = fixture
        .directories
        .maintain_cursor(suds_core::state::MaintainCursorMode::Reclaim);
    for (allocated_bytes, unmeasured_reason) in [(None, None), (Some(7), Some("unread".to_owned()))]
    {
        let cursor = cursor_of_stores(
            Vec::new(),
            Vec::new(),
            0,
            vec![suds_core::state::StoreMeasure {
                id: "npm.cache".to_owned(),
                path: suds_core::organize::native::NativePath::new(PathBuf::from("/stores/npm")),
                allocated_bytes,
                unmeasured_reason,
                budget_bytes: None,
                measured_at: "2096-10-02T07:06:40Z".to_owned(),
            }],
        );
        suds_core::state::write_maintain_cursor(&path, &cursor).unwrap();
        assert!(suds_core::state::read_maintain_cursor(&path).is_none());
    }
}

/// A cursor that holds only the stores of earlier slices continues a pass, so the next run trims no store and
/// reports each store that an earlier slice found.
#[test]
fn a_cursor_of_stores_alone_continues_the_pass() {
    let fixture = Fixture::new();
    let settings = fixture.settings(true);
    let machine = suds_core::state::StoreMeasure {
        id: "lima.machine".to_owned(),
        path: suds_core::organize::native::NativePath::new(PathBuf::from("/stores/gone-machine")),
        allocated_bytes: Some(64),
        unmeasured_reason: None,
        budget_bytes: Some(1),
        measured_at: "2096-10-02T07:06:40Z".to_owned(),
    };
    let cursor = cursor_of_stores(settings.roots.clone(), Vec::new(), 0, vec![machine]);
    let report = resume_the_pass(&fixture, &settings, &cursor);
    let machine = unscheduled(&report, "lima.machine");
    assert_eq!(machine.deficit_bytes, Some(63));
}

/// A cursor of a pass in the reclaiming mode, with the stores that its earlier slices completed and found.
fn cursor_of_stores(
    roots: Vec<PathBuf>,
    completed_stores: Vec<String>,
    accumulated_usage_bytes: u64,
    store_measures: Vec<suds_core::state::StoreMeasure>,
) -> suds_core::state::MaintainCursor {
    suds_core::state::MaintainCursor {
        schema: suds_core::state::MAINTAIN_CURSOR_SCHEMA.to_owned(),
        mode: suds_core::state::MaintainCursorMode::Reclaim,
        roots,
        completed_checkouts: Vec::new(),
        pending_checkouts: Vec::new(),
        completed_stores,
        discovered_machine_paths: Vec::new(),
        accumulated_usage_bytes,
        workspaces_counted: false,
        had_errors: false,
        measurement_invalidated: false,
        dedup: suds_core::state::CursorDedup::default(),
        updated_at: "2096-10-02T07:06:40Z".to_owned(),
        store_measures,
    }
}

/// Runs maintenance over `cursor`, and checks that the pass that it continues trims no store.
fn resume_the_pass(
    fixture: &Fixture,
    settings: &Settings,
    cursor: &suds_core::state::MaintainCursor,
) -> suds_core::maintain::MaintenanceReport {
    suds_core::state::write_maintain_cursor(
        &fixture
            .directories
            .maintain_cursor(suds_core::state::MaintainCursorMode::Reclaim),
        cursor,
    )
    .unwrap();
    let git = Git::default();
    let report = maintain(settings, &fixture.context(&git)).unwrap();
    assert!(report.stores.is_none());
    let reason = report.stores_skipped.as_deref().unwrap();
    assert!(reason.contains("more than one slice"), "{reason}");
    report
}

/// The outcome of the store `id` in a run that trimmed no store.
fn unscheduled<'a>(
    report: &'a suds_core::maintain::MaintenanceReport,
    id: &str,
) -> &'a suds_core::stores::StoreOutcome {
    report
        .unscheduled_stores
        .iter()
        .find(|store| store.store == id)
        .unwrap_or_else(|| panic!("{:?}", report.unscheduled_stores))
}

/// A Go build cache beneath `root` with three entries that no build used since long before `LATER`, and one that a
/// build used a minute before it.
fn stale_go_cache(root: &Path) -> (PathBuf, Vec<PathBuf>, PathBuf) {
    let cache = root.join("go-build");
    for n in 0..256 {
        fs::create_dir_all(cache.join(format!("{n:02x}"))).unwrap();
    }
    fs::write(cache.join("README"), "cache").unwrap();
    fs::write(cache.join("trim.txt"), "0").unwrap();
    let entry = |first: &str| {
        let path = cache
            .join(first)
            .join(format!("{first}{}-d", "b".repeat(62)));
        fs::write(&path, vec![1u8; 65536]).unwrap();
        path
    };
    let stale: Vec<PathBuf> = ["0a", "1c", "7f"].into_iter().map(entry).collect();
    let recent = entry("0b");
    let used = SystemTime::UNIX_EPOCH + Duration::from_secs(LATER as u64 - 60);
    fs::File::open(&recent).unwrap().set_modified(used).unwrap();
    (cache, stale, recent)
}

/// Bounded runs still evict Go's build cache from a workspace whose every pass spans several slices. The slice that
/// measures the cache above its budget leaves its eviction pending. The next approved run performs it before its own
/// scan, and the entry that a build used within the idle time stays.
#[test]
fn bounded_runs_over_passes_of_several_slices_reach_the_eviction() {
    let mut fixture = Fixture::new();
    let root = fs::canonicalize(fixture._dir.path()).unwrap();
    let (cache, stale, recent) = stale_go_cache(&root);
    fixture
        .environment
        .variables
        .insert("GOCACHE".to_owned(), cache.into());
    let evictions = bounded_runs(&mut fixture, "go.build-cache", &mut |run| {
        assert!(recent.exists(), "run {run}");
    });
    // A later pass measures the cache again above its budget, since the entry that a build used stays.
    let states: Vec<TrimState> = evictions.iter().map(|(_, state)| *state).collect();
    assert_eq!(
        states,
        [TrimState::Freed, TrimState::FreedNothing],
        "{evictions:?}"
    );
    assert!(stale.iter().all(|path| !path.exists()));
}

/// A stale Go build cache that `GOCACHE` names beneath the fixture, and the record of its pending eviction.
fn pending_cache(fixture: &mut Fixture) -> (Vec<PathBuf>, suds_core::state::PendingEviction) {
    let root = fs::canonicalize(fixture._dir.path()).unwrap();
    pending_cache_in(fixture, &root)
}

/// A stale Go build cache that `GOCACHE` names in `directory`, and the record of its pending eviction.
fn pending_cache_in(
    fixture: &mut Fixture,
    directory: &Path,
) -> (Vec<PathBuf>, suds_core::state::PendingEviction) {
    use std::os::unix::fs::MetadataExt;
    let (cache, stale, _) = stale_go_cache(directory);
    fixture
        .environment
        .variables
        .insert("GOCACHE".to_owned(), cache.clone().into());
    let meta = fs::symlink_metadata(&cache).unwrap();
    let pending = suds_core::state::PendingEviction {
        id: "go.build-cache".to_owned(),
        path: suds_core::organize::native::NativePath::new(cache),
        device: meta.dev(),
        inode: meta.ino(),
        measured_bytes: 4 * 65536,
        measured_at: "2096-10-02T07:06:40Z".to_owned(),
    };
    (stale, pending)
}

/// Records `pending` and runs maintenance once, with settings that give the cache `budget` bytes.
fn run_over_pending(
    fixture: &Fixture,
    pending: &suds_core::state::PendingEviction,
    standing_approval: bool,
    budget: u64,
) -> Result<suds_core::maintain::MaintenanceReport, String> {
    let path = fixture.directories.maintain_evictions();
    suds_core::state::write_pending_evictions(&path, std::slice::from_ref(pending)).unwrap();
    let mut settings = fixture.settings(standing_approval);
    settings.budgets.insert("go.build-cache".to_owned(), budget);
    maintain(&settings, &fixture.context(&Git::default()))
}

/// Registers a checkout that a client holds at `checkout`, which the call creates.
fn hold_checkout(fixture: &Fixture, checkout: &Path) {
    fs::create_dir_all(checkout).unwrap();
    suds_core::registry::register(
        &fixture.directories.registry(),
        checkout,
        "bosun",
        Some("wf-held"),
        None,
        100,
    )
    .unwrap();
}

/// Checks that the boundary blocked `outcome` for a reason that contains `fragment`.
fn assert_blocked(outcome: &suds_core::stores::StoreOutcome, fragment: &str) {
    assert_eq!(outcome.state, TrimState::Blocked, "{outcome:?}");
    assert!(
        outcome
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains(fragment)),
        "{outcome:?}"
    );
}

/// The single outcome of the pending evictions in `report`.
fn pending_outcome(
    report: &suds_core::maintain::MaintenanceReport,
) -> &suds_core::stores::StoreOutcome {
    let run = report.pending_stores.as_ref().unwrap();
    assert_eq!(run.stores.len(), 1, "{:?}", run.stores);
    &run.stores[0]
}

/// A run without the standing approval runs no pending eviction and keeps it for an approved run.
#[test]
fn a_run_without_the_standing_approval_runs_no_pending_eviction() {
    let mut fixture = Fixture::new();
    let (stale, pending) = pending_cache(&mut fixture);
    let report = run_over_pending(&fixture, &pending, false, 0).unwrap();
    assert!(report.pending_stores.is_none());
    assert!(stale.iter().all(|path| path.exists()));
    let path = fixture.directories.maintain_evictions();
    assert_eq!(
        suds_core::state::read_pending_evictions(&path).unwrap(),
        [pending]
    );
}

/// A pending eviction whose directory another one replaced plans no removal, and ends, so the next slice that
/// measures the cache decides again.
#[test]
fn a_pending_eviction_of_a_replaced_directory_is_blocked() {
    let mut fixture = Fixture::new();
    let (_, mut pending) = pending_cache(&mut fixture);
    pending.inode += 1;
    let report = run_over_pending(&fixture, &pending, true, 0).unwrap();
    let outcome = pending_outcome(&report);
    assert_eq!(outcome.state, TrimState::Blocked, "{outcome:?}");
    let reason = outcome.reason.as_deref().unwrap();
    assert!(
        reason.contains("no longer leads to the directory that the slice measured"),
        "{reason}"
    );
    assert!(!fixture.directories.maintain_evictions().exists());
}

/// A pending eviction of a directory that discovery no longer names for the cache removes nothing, since the record
/// holds no authority of its own.
#[test]
fn a_pending_eviction_of_a_store_moved_elsewhere_removes_nothing() {
    let mut fixture = Fixture::new();
    let (stale, pending) = pending_cache(&mut fixture);
    let elsewhere = fixture.repo.with_file_name("other-go-build");
    fixture
        .environment
        .variables
        .insert("GOCACHE".to_owned(), elsewhere.into());
    let report = run_over_pending(&fixture, &pending, true, 0).unwrap();
    let outcome = pending_outcome(&report);
    assert_eq!(outcome.state, TrimState::Blocked, "{outcome:?}");
    let reason = outcome.reason.as_deref().unwrap();
    assert!(reason.contains("no longer the directory"), "{reason}");
    assert!(stale.iter().all(|path| path.exists()));
}

/// A cache that fell within its budget since its slice measured it frees nothing, and the outcome states the size
/// that the run measured, not the record's.
#[test]
fn a_pending_eviction_of_a_cache_now_within_its_budget_frees_nothing() {
    let mut fixture = Fixture::new();
    let (stale, mut pending) = pending_cache(&mut fixture);
    pending.measured_bytes = 2 * GIB;
    let report = run_over_pending(&fixture, &pending, true, GIB).unwrap();
    let outcome = pending_outcome(&report);
    assert_eq!(outcome.state, TrimState::WithinBudget, "{outcome:?}");
    assert!(outcome.measured_bytes.unwrap() < GIB, "{outcome:?}");
    assert_eq!(report.pending_stores.as_ref().unwrap().freed_bytes, 0);
    assert!(stale.iter().all(|path| path.exists()));
}

/// Runs approved maintenance with a budget of one entry, which stops the measure of any pending cache, and with
/// settings that give the cache no room.
fn run_with_one_entry(fixture: &Fixture) -> suds_core::maintain::MaintenanceReport {
    let mut settings = fixture.settings(true);
    settings.budgets.insert("go.build-cache".to_owned(), 0);
    let budget = suds_core::budget::Budget {
        max_entries: Some(1),
        pace_every: 0,
        background_priority: false,
        ..suds_core::budget::Budget::for_maintenance()
    };
    let mut clock = || LATER;
    suds_core::maintain::maintain_with_budget(
        &settings,
        &fixture.context(&Git::default()),
        &budget,
        &mut clock,
    )
    .unwrap()
}

/// A budget's stop before the eviction removes nothing and names the stores as the phase whose work it denied. It
/// ends the record, so a cache that outgrew the budget cannot spend every later run's budget before its scan.
#[test]
fn a_stop_before_a_pending_eviction_removes_nothing_and_ends_it() {
    let mut fixture = Fixture::new();
    let (stale, pending) = pending_cache(&mut fixture);
    let path = fixture.directories.maintain_evictions();
    suds_core::state::write_pending_evictions(&path, std::slice::from_ref(&pending)).unwrap();
    let report = run_with_one_entry(&fixture);
    let outcome = pending_outcome(&report);
    assert_eq!(outcome.state, TrimState::Stopped);
    // The run's own measure stopped, so the record's size states nothing of this run.
    assert_eq!(
        (outcome.measured_bytes, outcome.deficit_bytes),
        (None, None)
    );
    // No trim ran, so the run states no trim's figures for the cache.
    assert!(report.pending_stores.as_ref().unwrap().trims.is_empty());
    assert!(stale.iter().all(|path| path.exists()));
    assert!(!path.exists());
    let record = serde_json::to_value(&report).unwrap();
    let stop = record["incomplete"]
        .as_array()
        .unwrap()
        .iter()
        .find(|reason| reason["reason"] == "budget_stopped")
        .unwrap_or_else(|| panic!("{record}"));
    assert_eq!(stop["phase"], "stores", "{stop}");
}

/// A link in place of the pending evictions fails the run before any removal, since a link may name instructions
/// from outside the state directory.
#[test]
fn a_link_in_place_of_the_pending_evictions_fails_the_run() {
    let mut fixture = Fixture::new();
    let (stale, pending) = pending_cache(&mut fixture);
    let path = fixture.directories.maintain_evictions();
    let elsewhere = fixture.repo.with_file_name("evictions.json");
    suds_core::state::write_pending_evictions(&elsewhere, &[pending]).unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
    let mut settings = fixture.settings(true);
    settings.budgets.insert("go.build-cache".to_owned(), 0);
    let failure = maintain(&settings, &fixture.context(&Git::default())).unwrap_err();
    assert!(failure.contains("could not read"), "{failure}");
    assert!(stale.iter().all(|path| path.exists()));
}

/// A link that replaced a parent of the cache beneath the home directory refuses the pending eviction, as it refuses
/// discovery's walk, although the path and the cache's own identity still match the record.
#[test]
fn a_pending_eviction_through_a_replaced_parent_removes_nothing() {
    let mut fixture = Fixture::new();
    let home = fixture.environment.home.clone().unwrap();
    let parent = home.join("caches");
    fs::create_dir_all(&parent).unwrap();
    let (cache, stale, _) = stale_go_cache(&parent);
    let pending = named_pending(
        &mut fixture.environment,
        "go.build-cache",
        "GOCACHE",
        &cache,
        4 * 65536,
    );
    let moved = home.join("moved");
    fs::rename(&parent, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &parent).unwrap();
    let report = run_over_pending(&fixture, &pending, true, 0).unwrap();
    let outcome = pending_outcome(&report);
    assert_eq!(outcome.state, TrimState::Blocked, "{outcome:?}");
    let moved_stale: Vec<PathBuf> = stale
        .iter()
        .map(|path| moved.join(path.strip_prefix(&parent).unwrap()))
        .collect();
    assert!(moved_stale.iter().all(|path| path.exists()));
}

/// A cache that the run cannot measure again reads as not measured, with no size from the record, and leaves the run
/// partial.
#[test]
fn a_pending_cache_that_the_run_cannot_measure_reads_as_not_measured() {
    use std::os::unix::fs::MetadataExt;
    let mut fixture = Fixture::new();
    let (stale, pending) = pending_cache(&mut fixture);
    let hidden = stale[0].parent().unwrap().to_path_buf();
    // The superuser reads every directory, so the test holds only for an ordinary user.
    if fs::symlink_metadata(&hidden).unwrap().uid() == 0 {
        return;
    }
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o000)).unwrap();
    let report = run_over_pending(&fixture, &pending, true, 0);
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o700)).unwrap();
    let report = report.unwrap();
    let outcome = pending_outcome(&report);
    assert_eq!(outcome.state, TrimState::NotMeasured, "{outcome:?}");
    assert_eq!(outcome.measured_bytes, None);
    assert_eq!(outcome.deficit_bytes, None);
    assert!(report.is_partial());
    let record = serde_json::to_value(&report).unwrap();
    let reasons = record["incomplete"].as_array().unwrap();
    let position = |name: &str| reasons.iter().position(|reason| reason["reason"] == name);
    let pending = position("pending_stores_unmeasured").unwrap_or_else(|| panic!("{record}"));
    assert_eq!(reasons[pending]["count"], 1);
    // The pending evictions run before the scan, so their gap leads the scan's own.
    let traversal = position("traversal_errors").unwrap_or_else(|| panic!("{record}"));
    assert!(pending < traversal, "{record}");
    assert!(stale.iter().all(|path| path.exists()));
}

/// A FIFO in place of the pending evictions fails the run before any wait, so the run never holds the maintenance
/// lock for a writer.
#[test]
fn a_fifo_in_place_of_the_pending_evictions_fails_the_run_without_waiting() {
    let fixture = Fixture::new();
    let path = fixture.directories.maintain_evictions();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let made = Command::new("mkfifo").arg(&path).status().unwrap();
    assert!(made.success());
    let result = maintain_on_a_thread(&fixture, Duration::from_secs(10), "the FIFO");
    let failure = result.unwrap_err();
    assert!(failure.contains("not a regular file"), "{failure}");
}

/// The run evicts a cache that grew above a budget that the owner raised after its slice measured it, since the run's
/// own measure, not the record's size, decides the eviction.
#[test]
fn a_pending_cache_that_grew_past_a_raised_budget_is_evicted() {
    let mut fixture = Fixture::new();
    let (stale, mut pending) = pending_cache(&mut fixture);
    // The record states a size below the budget, and the cache's entries hold more than its two bytes.
    pending.measured_bytes = 1;
    let report = run_over_pending(&fixture, &pending, true, 2).unwrap();
    let outcome = pending_outcome(&report);
    assert_eq!(outcome.state, TrimState::Freed, "{outcome:?}");
    assert!(outcome.measured_bytes.unwrap() > 2, "{outcome:?}");
    assert!(stale.iter().all(|path| !path.exists()));
}

/// A cache whose measure a stop cut short keeps its place among the pending outcomes, which follow the plan's order.
#[test]
fn a_stopped_pending_cache_keeps_its_place_in_the_outcomes() {
    let mut fixture = Fixture::new();
    let (_, current) = pending_cache(&mut fixture);
    let obsolete = suds_core::state::PendingEviction {
        path: suds_core::organize::native::NativePath::new(
            fixture.repo.with_file_name("obsolete-go-build"),
        ),
        ..current.clone()
    };
    let path = fixture.directories.maintain_evictions();
    suds_core::state::write_pending_evictions(&path, &[current, obsolete]).unwrap();
    let report = run_with_one_entry(&fixture);
    let states: Vec<TrimState> = report
        .pending_stores
        .unwrap()
        .stores
        .iter()
        .map(|outcome| outcome.state)
        .collect();
    assert_eq!(states, [TrimState::Stopped, TrimState::Blocked]);
}

/// Adds files that every checkout tracks, and linked worktrees, so that a run under a budget of 1,000 entries
/// leaves its pass over the workspace unfinished.
fn unfinished_pass_workspace(fixture: &mut Fixture) {
    for index in 0..200 {
        fs::write(fixture.repo.join(format!("source-{index}.txt")), "s").unwrap();
    }
    git(&fixture.repo, &["add", "."]);
    git(&fixture.repo, &["commit", "-m", "sources"]);
    for branch in ["one", "two", "three"] {
        fixture.linked(branch);
    }
}

/// Runs approved maintenance under a budget of 1,000 entries.
fn run_one_slice(fixture: &Fixture, settings: &Settings) -> suds_core::maintain::MaintenanceReport {
    let budget = suds_core::budget::Budget {
        max_entries: Some(1000),
        pace_every: 0,
        background_priority: false,
        ..suds_core::budget::Budget::for_maintenance()
    };
    let mut clock = || LATER;
    suds_core::maintain::maintain_with_budget(
        settings,
        &fixture.context(&Git::default()),
        &budget,
        &mut clock,
    )
    .unwrap()
}

/// Writes a pass in progress that counted the cache at 50 GiB, and the eviction that an earlier slice left pending.
/// Returns the cursor's path.
fn counted_cache_pass(
    fixture: &Fixture,
    settings: &Settings,
    pending: &suds_core::state::PendingEviction,
) -> PathBuf {
    let cursor = cursor_of_stores(
        settings.roots.clone(),
        vec!["go.build-cache".to_owned()],
        50 * GIB,
        Vec::new(),
    );
    let cursor_path = fixture
        .directories
        .maintain_cursor(suds_core::state::MaintainCursorMode::Reclaim);
    suds_core::state::write_maintain_cursor(&cursor_path, &cursor).unwrap();
    suds_core::state::write_pending_evictions(
        &fixture.directories.maintain_evictions(),
        std::slice::from_ref(pending),
    )
    .unwrap();
    cursor_path
}

/// Runs one slice of a pass that counted the cache, with the eviction `pending`, and returns the report and the cursor
/// that the run left.
fn run_counted_pass(
    fixture: &mut Fixture,
    pending: &suds_core::state::PendingEviction,
) -> (
    suds_core::maintain::MaintenanceReport,
    suds_core::state::MaintainCursor,
) {
    unfinished_pass_workspace(fixture);
    let mut settings = fixture.settings(true);
    settings.budgets.insert("go.build-cache".to_owned(), 0);
    let cursor_path = counted_cache_pass(fixture, &settings, pending);
    let report = run_one_slice(fixture, &settings);
    let cursor = suds_core::state::read_maintain_cursor(&cursor_path)
        .unwrap_or_else(|| panic!("the pass ended: {:?}", report.incomplete));
    (report, cursor)
}

/// An unfinished pass that counted the cache holds its pending eviction, since a removal would leave the pass's total
/// stale and a stale pass never ends complete. The cache keeps every entry, the pass stays unmarked, and the record
/// stays for a later run.
#[test]
fn an_unfinished_pass_that_counted_the_cache_holds_its_eviction() {
    let mut fixture = Fixture::new();
    let (stale, pending) = pending_cache(&mut fixture);
    let (report, after) = run_counted_pass(&mut fixture, &pending);
    assert_eq!(pending_outcome(&report).state, TrimState::Protected);
    assert!(stale.iter().all(|path| path.exists()));
    assert!(!after.measurement_invalidated);
    let held = suds_core::state::read_pending_evictions(&fixture.directories.maintain_evictions())
        .unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].id, pending.id);
}

/// Runs slices until the run that clears the cursor at `cursor_path` ends the counted pass, and `after_end` slices more.
/// It returns each run's state of the pending eviction, and the index of the run that ended the pass with whether its
/// reading was complete.
fn slices_through_the_pass_end(
    fixture: &Fixture,
    settings: &Settings,
    cursor_path: &Path,
    after_end: usize,
) -> (Vec<Option<TrimState>>, Option<(usize, bool)>) {
    let mut states = Vec::new();
    let mut pass_end = None;
    for run in 0..16 {
        let report = run_one_slice(fixture, settings);
        states.push(
            report
                .pending_stores
                .as_ref()
                .map(|pending| pending.stores[0].state),
        );
        if let Some((end, _)) = pass_end {
            if run >= end + after_end {
                break;
            }
            continue;
        }
        if suds_core::state::read_maintain_cursor(cursor_path).is_none() {
            pass_end = Some((run, report.pressure.complete));
            if after_end == 0 {
                break;
            }
        }
    }
    (states, pass_end)
}

/// A held eviction runs in the first run after its pass ends, before that run's slice starts the next pass. The pass
/// that counted the cache therefore ends complete, and the removal leaves no pass stale.
#[test]
fn a_held_eviction_runs_once_its_pass_ends() {
    let mut fixture = Fixture::new();
    let (stale, pending, settings) = cache_over_budget(&mut fixture);
    let cursor_path = counted_cache_pass(&fixture, &settings, &pending);
    let (states, pass_end) = slices_through_the_pass_end(&fixture, &settings, &cursor_path, 1);
    let (end, complete) = pass_end.unwrap_or_else(|| panic!("the pass never ended: {states:?}"));
    assert!(complete, "{states:?}");
    assert!(
        states[..=end]
            .iter()
            .all(|state| *state == Some(TrimState::Protected)),
        "{states:?}"
    );
    assert_eq!(
        states.get(end + 1),
        Some(&Some(TrimState::Freed)),
        "{states:?}"
    );
    assert!(stale.iter().all(|path| !path.exists()));
    assert!(
        suds_core::state::read_maintain_cursor(&cursor_path)
            .is_none_or(|cursor| !cursor.measurement_invalidated)
    );
}

/// A pass that already counted a cache whose every entry a build used recently holds the pending eviction until it
/// ends. It finishes with a complete reading, so a held eviction cannot hold every pass incomplete.
#[test]
fn a_pass_that_holds_its_eviction_finishes_complete() {
    let mut fixture = Fixture::new();
    let (stale, pending, settings) = recently_used_cache_over_budget(&mut fixture);
    let cursor_path = counted_cache_pass(&fixture, &settings, &pending);
    let (attempts, pass_end) = slices_through_the_pass_end(&fixture, &settings, &cursor_path, 0);
    // Each run of the pass, its last included, holds the eviction.
    assert!(
        attempts
            .iter()
            .all(|state| *state == Some(TrimState::Protected)),
        "{attempts:?}"
    );
    assert_eq!(
        pass_end.map(|(_, complete)| complete),
        Some(true),
        "{pass_end:?}"
    );
    assert!(stale.iter().all(|path| path.exists()));
}

/// A pass that counted the cache holds its eviction without a write: in a state directory that Suds cannot write, the
/// cache keeps every entry and the record stays.
#[test]
fn a_held_eviction_writes_nothing_in_the_state_directory() {
    let mut fixture = Fixture::new();
    let (stale, pending, settings) = cache_over_budget(&mut fixture);
    // A first run creates the journal and the locks, so only a new file in the state directory fails.
    run_one_slice(&fixture, &settings);
    counted_cache_pass(&fixture, &settings, &pending);
    assert_eviction_held_without_writes(&fixture, &settings, &stale);
}

/// A pass that carries the stale mark already still needs a sync of its cursor's directory before the first removal, so
/// a failed sync refuses the eviction and the cache keeps every entry.
#[test]
fn a_failed_sync_of_a_marked_pass_removes_nothing() {
    use std::os::unix::fs::MetadataExt;
    let mut fixture = Fixture::new();
    let (stale, pending, settings) = cache_over_budget(&mut fixture);
    let cursor_path = counted_cache_pass(&fixture, &settings, &pending);
    let marked = suds_core::state::MaintainCursor {
        measurement_invalidated: true,
        ..suds_core::state::read_maintain_cursor(&cursor_path).unwrap()
    };
    suds_core::state::write_maintain_cursor(&cursor_path, &marked).unwrap();
    let state = fixture.directories.state.clone();
    // The superuser opens every directory, so the test holds only for an ordinary user.
    if fs::symlink_metadata(&state).unwrap().uid() == 0 {
        return;
    }
    // Without the right to read the state directory, Suds cannot open it to sync, and every path through it resolves.
    fs::set_permissions(&state, fs::Permissions::from_mode(0o300)).unwrap();
    let report = run_one_slice(&fixture, &settings);
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(stale.iter().all(|path| path.exists()));
    let outcome = pending_outcome(&report);
    assert_eq!(outcome.state, TrimState::Blocked);
    assert!(
        outcome
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("could not sync")),
        "{outcome:?}"
    );
}

/// The cursor of each mode's pass in `fixture`.
fn pass_of(
    fixture: &Fixture,
    mode: suds_core::state::MaintainCursorMode,
) -> Option<suds_core::state::MaintainCursor> {
    suds_core::state::read_maintain_cursor(&fixture.directories.maintain_cursor(mode))
}

/// A stale Go build cache with its pending eviction, above a budget of nothing, in a workspace whose pass spans runs.
fn cache_over_budget(
    fixture: &mut Fixture,
) -> (Vec<PathBuf>, suds_core::state::PendingEviction, Settings) {
    let (stale, pending) = pending_cache(fixture);
    unfinished_pass_workspace(fixture);
    let mut settings = fixture.settings(true);
    settings.budgets.insert("go.build-cache".to_owned(), 0);
    (stale, pending, settings)
}

/// The cache of `cache_over_budget`, whose every entry a build used a minute before the run.
fn recently_used_cache_over_budget(
    fixture: &mut Fixture,
) -> (Vec<PathBuf>, suds_core::state::PendingEviction, Settings) {
    let (stale, pending, settings) = cache_over_budget(fixture);
    let used = SystemTime::UNIX_EPOCH + Duration::from_secs(LATER as u64 - 60);
    for path in &stale {
        fs::File::open(path).unwrap().set_modified(used).unwrap();
    }
    (stale, pending, settings)
}

/// Whether the journal holds a refusal of a removal whose reason contains `fragment`.
fn removal_refused(fixture: &Fixture, fragment: &str) -> bool {
    read(&fixture.directories.journal())
        .unwrap()
        .into_iter()
        .any(|record| {
            matches!(record.event, Event::RemovalRefused { ref reason, .. }
                if reason.contains(fragment))
        })
}

/// Runs one slice with the state directory open to reading alone, and checks that the eviction kept every entry of
/// `stale` and that its record stays. The superuser writes into every directory, so the check holds only for an
/// ordinary user.
fn assert_eviction_held_without_writes(fixture: &Fixture, settings: &Settings, stale: &[PathBuf]) {
    use std::os::unix::fs::MetadataExt;
    let state = fixture.directories.state.clone();
    if fs::symlink_metadata(&state).unwrap().uid() == 0 {
        return;
    }
    // Without a published reading, the eviction has no reading to mark, so the refusal comes from the write it tests.
    fs::remove_file(fixture.directories.pressure()).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o500)).unwrap();
    let mut clock = || LATER;
    let result = suds_core::maintain::maintain_with_budget(
        settings,
        &fixture.context(&Git::default()),
        &suds_core::budget::Budget {
            max_entries: Some(1000),
            pace_every: 0,
            background_priority: false,
            ..suds_core::budget::Budget::for_maintenance()
        },
        &mut clock,
    );
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(stale.iter().all(|path| path.exists()), "{result:?}");
    let held = suds_core::state::read_pending_evictions(&fixture.directories.maintain_evictions())
        .unwrap();
    assert_eq!(held.len(), 1, "{result:?}");
    // A rewrite of the record would fail in this directory, so a run that tried one would name the record.
    assert!(
        !format!("{result:?}").contains("maintain-evictions"),
        "{result:?}"
    );
    // The run reached its reading after the held eviction, where the write of the pressure fails.
    assert!(
        format!("{result:?}").contains("pressure.json"),
        "{result:?}"
    );
}

/// Runs approved maintenance with `path` under `mode`, restores `restore`, and checks that the build state stayed and
/// that a refusal names `fragment`. The superuser reads and opens every path, so the check holds only for an ordinary
/// user.
fn assert_removal_refused_under_mode(
    fixture: &Fixture,
    settings: &Settings,
    path: &Path,
    mode: u32,
    restore: u32,
    fragment: &str,
) {
    use std::os::unix::fs::MetadataExt;
    if fs::symlink_metadata(path).unwrap().uid() == 0 {
        return;
    }
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    let result = maintain(settings, &fixture.context(&Git::default()));
    fs::set_permissions(path, fs::Permissions::from_mode(restore)).unwrap();
    assert!(fixture.repo.join("target").exists(), "{result:?}");
    assert!(removal_refused(fixture, fragment), "{result:?}");
}

/// Writes an observation's pass that counted the workspaces and no store, runs maintenance over the pending eviction,
/// and checks that the run held the eviction, so `stale` stands and the pass stays unmarked.
fn assert_a_workspace_observation_holds_the_eviction(
    fixture: &Fixture,
    settings: &Settings,
    pending: &suds_core::state::PendingEviction,
    stale: &[PathBuf],
) {
    use suds_core::state::MaintainCursorMode::Observe;
    let cursor = suds_core::state::MaintainCursor {
        mode: Observe,
        workspaces_counted: true,
        ..cursor_of_stores(settings.roots.clone(), Vec::new(), 50 * GIB, Vec::new())
    };
    suds_core::state::write_maintain_cursor(&fixture.directories.maintain_cursor(Observe), &cursor)
        .unwrap();
    let report = run_over_pending(fixture, pending, true, 0).unwrap();
    assert_eq!(pending_outcome(&report).state, TrimState::Protected);
    assert!(stale.iter().all(|path| path.exists()));
    assert!(!pass_of(fixture, Observe).unwrap().measurement_invalidated);
}

/// Runs approved maintenance on a thread, and fails the test where the run outlasts `limit` waiting on `waited`.
fn maintain_on_a_thread(
    fixture: &Fixture,
    limit: Duration,
    waited: &str,
) -> Result<suds_core::maintain::MaintenanceReport, String> {
    maintain_settings_on_a_thread(fixture, fixture.settings(true), limit, waited)
}

/// Runs maintenance with `settings` as [`maintain_on_a_thread`] does.
fn maintain_settings_on_a_thread(
    fixture: &Fixture,
    settings: suds_core::state::Settings,
    limit: Duration,
    waited: &str,
) -> Result<suds_core::maintain::MaintenanceReport, String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let directories = fixture.directories.clone();
    let environment = fixture.environment.clone();
    let programs = fixture.programs.clone();
    std::thread::spawn(move || {
        let git = Git::default();
        let context = Context {
            directories: &directories,
            environment: &environment,
            programs: &programs,
            git: &git,
            now: LATER,
            filesystem: half_full_filesystem,
        };
        let _ = sender.send(maintain(&settings, &context));
    });
    receiver
        .recv_timeout(limit)
        .unwrap_or_else(|_| panic!("the run waited on {waited}"))
}

/// Runs an observation under a budget of 400 entries. An observation caps no slice of its own, so this budget leaves
/// its pass over the unfinished workspace to several runs.
fn observe_one_slice(
    fixture: &Fixture,
    settings: &Settings,
) -> suds_core::maintain::MaintenanceReport {
    let budget = suds_core::budget::Budget {
        max_entries: Some(400),
        pace_every: 0,
        background_priority: false,
        ..suds_core::budget::Budget::for_maintenance()
    };
    let mut clock = || LATER;
    suds_core::maintain::maintain_observe_with_budget(
        settings,
        &fixture.context(&Git::default()),
        &budget,
        &mut clock,
    )
    .unwrap()
}

/// Writes an observation's pass in progress that counted `stores` and `checkouts`, with a total of 50 GiB.
fn counted_observation(
    fixture: &Fixture,
    settings: &Settings,
    stores: Vec<String>,
    checkouts: Vec<PathBuf>,
    measurement_invalidated: bool,
) {
    let cursor = suds_core::state::MaintainCursor {
        mode: suds_core::state::MaintainCursorMode::Observe,
        completed_checkouts: checkouts,
        measurement_invalidated,
        ..cursor_of_stores(settings.roots.clone(), stores, 50 * GIB, Vec::new())
    };
    let path = fixture
        .directories
        .maintain_cursor(suds_core::state::MaintainCursorMode::Observe);
    suds_core::state::write_maintain_cursor(&path, &cursor).unwrap();
}

/// Runs observations until the pass in progress ends, and returns whether each run's reading was complete.
fn observe_to_the_pass_end(fixture: &Fixture, settings: &Settings) -> Vec<bool> {
    let mut readings = Vec::new();
    for _ in 0..16 {
        let report = observe_one_slice(fixture, settings);
        readings.push(report.pressure.complete);
        if pass_of(fixture, suds_core::state::MaintainCursorMode::Observe).is_none() {
            return readings;
        }
    }
    panic!("the observation's pass never ended: {readings:?}");
}

/// Observations and reclaiming runs that alternate over a workspace whose every pass spans several slices each keep
/// their own pass. Each run leaves the other mode's cursor as it stood, and each mode finishes its pass with a complete
/// reading, since nothing in the workspace changes.
#[test]
fn alternating_modes_keep_each_others_progress_and_both_finish() {
    use suds_core::state::MaintainCursorMode::{Observe, Reclaim};
    let mut fixture = Fixture::new();
    unfinished_pass_workspace(&mut fixture);
    // Without build state, a reclaiming run removes nothing, so the workspace stays as each pass measures it.
    let root = fixture.repo.parent().unwrap().to_path_buf();
    for checkout in ["repo", "one", "two", "three"] {
        fs::remove_dir_all(root.join(checkout).join("target")).unwrap();
    }
    let settings = fixture.settings(true);
    let mut ends = Vec::new();
    let mut runs = [0, 0];
    for run in 0..32 {
        let (mode, other, index) = if run % 2 == 0 {
            (Observe, Reclaim, 0)
        } else {
            (Reclaim, Observe, 1)
        };
        let before = pass_of(&fixture, other);
        let had_pass = pass_of(&fixture, mode).is_some();
        let report = if mode == Observe {
            observe_one_slice(&fixture, &settings)
        } else {
            run_one_slice(&fixture, &settings)
        };
        runs[index] += 1;
        assert_eq!(pass_of(&fixture, other), before, "run {run}");
        if had_pass && pass_of(&fixture, mode).is_none() {
            ends.push((mode, runs[index], report.pressure.complete));
        }
        if ends.iter().any(|end| end.0 == Observe) && ends.iter().any(|end| end.0 == Reclaim) {
            break;
        }
    }
    let observe_end = ends.iter().find(|end| end.0 == Observe);
    let reclaim_end = ends.iter().find(|end| end.0 == Reclaim);
    // Each pass needed more than one run, and each ended complete.
    assert!(
        observe_end.is_some_and(|&(_, runs, complete)| runs > 1 && complete),
        "{ends:?}"
    );
    assert!(
        reclaim_end.is_some_and(|&(_, runs, complete)| runs > 1 && complete),
        "{ends:?}"
    );
}

/// An observation counted a Go build cache, so a reclaiming run holds the cache's eviction until the observation's
/// pass ends. The observation's pass stays unmarked and its resumed pass ends complete.
#[test]
fn an_observation_that_counted_the_cache_holds_the_eviction() {
    use suds_core::state::MaintainCursorMode::Observe;
    let mut fixture = Fixture::new();
    let (stale, pending, settings) = cache_over_budget(&mut fixture);
    counted_observation(
        &fixture,
        &settings,
        vec!["go.build-cache".to_owned()],
        Vec::new(),
        false,
    );
    suds_core::state::write_pending_evictions(
        &fixture.directories.maintain_evictions(),
        std::slice::from_ref(&pending),
    )
    .unwrap();
    let report = run_one_slice(&fixture, &settings);
    assert_eq!(pending_outcome(&report).state, TrimState::Protected);
    assert!(stale.iter().all(|path| path.exists()));
    assert!(!pass_of(&fixture, Observe).unwrap().measurement_invalidated);
    let resumed = observe_to_the_pass_end(&fixture, &settings);
    assert_eq!(resumed.last(), Some(&true), "{resumed:?}");
}

/// An observation counted a checkout, and a reclaiming run then removes the checkout's build state. The removal marks
/// the observation's pass first. A pass that counted only another checkout stays unmarked.
#[test]
fn a_reclamation_marks_an_observation_only_where_it_counted_the_checkout() {
    use suds_core::state::MaintainCursorMode::Observe;
    let fixture = Fixture::new();
    let settings = fixture.settings(true);
    let elsewhere = fixture.repo.with_file_name("elsewhere");
    counted_observation(&fixture, &settings, Vec::new(), vec![elsewhere], false);
    let git = Git::default();
    let first = maintain(&settings, &fixture.context(&git)).unwrap();
    assert!(
        !fixture.repo.join("target").exists(),
        "{:?} {:?}",
        first.reclaim,
        first.incomplete
    );
    assert!(!pass_of(&fixture, Observe).unwrap().measurement_invalidated);

    let fixture = Fixture::new();
    let settings = fixture.settings(true);
    counted_observation(
        &fixture,
        &settings,
        Vec::new(),
        vec![fixture.repo.clone()],
        false,
    );
    maintain(&settings, &fixture.context(&git)).unwrap();
    assert!(!fixture.repo.join("target").exists());
    assert!(pass_of(&fixture, Observe).unwrap().measurement_invalidated);
}

/// An observation's pass that counted the cache holds its eviction without a write, in a state directory that Suds
/// cannot write.
#[test]
fn an_observation_holds_the_eviction_without_a_write() {
    let mut fixture = Fixture::new();
    let (stale, pending, settings) = cache_over_budget(&mut fixture);
    // A first run creates the journal and the locks, so only a new file in the state directory fails.
    run_one_slice(&fixture, &settings);
    counted_observation(
        &fixture,
        &settings,
        vec!["go.build-cache".to_owned()],
        Vec::new(),
        false,
    );
    suds_core::state::write_pending_evictions(
        &fixture.directories.maintain_evictions(),
        std::slice::from_ref(&pending),
    )
    .unwrap();
    assert_eviction_held_without_writes(&fixture, &settings, &stale);
}

/// An observation's pass that carries the mark already still needs a sync of its directory before a removal of build
/// state that it counted. A failed sync refuses the removal, and the build state stays.
#[test]
fn a_failed_sync_of_a_marked_observation_keeps_the_build_state() {
    let fixture = Fixture::new();
    let settings = fixture.settings(true);
    // A first run creates the journal and the locks, and finds the build state still in use.
    counted_observation(
        &fixture,
        &settings,
        Vec::new(),
        vec![fixture.repo.clone()],
        true,
    );
    let state = fixture.directories.state.clone();
    // Without the right to read the state directory, Suds cannot open it to sync, and every path through it resolves.
    assert_removal_refused_under_mode(&fixture, &settings, &state, 0o300, 0o700, "could not sync");
}

/// A removal interrupted after the mark reached the observation's pass, here by a sync that fails, leaves the pass
/// marked and the build state whole. The observation then resumes that pass, which ends without a complete reading,
/// and its next pass completes.
#[test]
fn an_interrupted_removal_leaves_its_mark_and_the_next_pass_completes() {
    use std::os::unix::fs::MetadataExt;
    use suds_core::state::MaintainCursorMode::Observe;
    let fixture = Fixture::new();
    let settings = fixture.settings(true);
    counted_observation(
        &fixture,
        &settings,
        Vec::new(),
        vec![fixture.repo.clone()],
        false,
    );
    let state = fixture.directories.state.clone();
    // The superuser opens every directory, so the test holds only for an ordinary user.
    if fs::symlink_metadata(&state).unwrap().uid() == 0 {
        return;
    }
    // Without the right to read the state directory, the mark's write succeeds and the sync after it fails.
    fs::set_permissions(&state, fs::Permissions::from_mode(0o300)).unwrap();
    let result = maintain(&settings, &fixture.context(&Git::default()));
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(fixture.repo.join("target").exists(), "{result:?}");
    assert!(pass_of(&fixture, Observe).unwrap().measurement_invalidated);
    let marked = observe_to_the_pass_end(&fixture, &settings);
    assert!(marked.iter().all(|complete| !complete), "{marked:?}");
    assert!(observe_one_slice(&fixture, &settings).pressure.complete);
}

/// A run that completes its pass alone reaches its stores phase, and there it holds the eviction of a cache that the
/// observation's pass counted. The cache keeps every entry, the pass stays unmarked, and a record names the cache.
#[test]
fn the_stores_phase_holds_an_eviction_that_an_observation_counted() {
    use suds_core::state::MaintainCursorMode::Observe;
    let mut fixture = Fixture::new();
    let root = fs::canonicalize(fixture._dir.path()).unwrap();
    let (cache, stale, _) = stale_go_cache(&root);
    fixture
        .environment
        .variables
        .insert("GOCACHE".to_owned(), cache.into());
    let mut settings = fixture.settings(true);
    settings.budgets.insert("go.build-cache".to_owned(), 0);
    counted_observation(
        &fixture,
        &settings,
        vec!["go.build-cache".to_owned()],
        Vec::new(),
        false,
    );
    let report = maintain(&settings, &fixture.context(&Git::default())).unwrap();
    assert!(report.pending_stores.is_none());
    let stores = report.stores.unwrap();
    let outcome = stores
        .stores
        .iter()
        .find(|outcome| outcome.store == "go.build-cache")
        .unwrap();
    assert_eq!(outcome.state, TrimState::Protected, "{outcome:?}");
    assert!(stale.iter().all(|path| path.exists()));
    assert!(!pass_of(&fixture, Observe).unwrap().measurement_invalidated);
    let held = suds_core::state::read_pending_evictions(&fixture.directories.maintain_evictions())
        .unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].id, "go.build-cache");
}

/// An observation's pass that Suds cannot read could resume once it can, so a reclaiming run removes nothing that the
/// pass might have counted.
#[test]
fn an_unreadable_observation_keeps_the_build_state() {
    let fixture = Fixture::new();
    let settings = fixture.settings(true);
    counted_observation(
        &fixture,
        &settings,
        Vec::new(),
        vec![fixture.repo.clone()],
        false,
    );
    let path = fixture
        .directories
        .maintain_cursor(suds_core::state::MaintainCursorMode::Observe);
    assert_removal_refused_under_mode(&fixture, &settings, &path, 0o000, 0o600, "could not read");
}

/// Reclaiming runs whose pending eviction removes nothing leave the observation's pass unmarked, so the observation
/// still finishes that pass with a complete reading.
#[test]
fn reclaiming_runs_that_remove_nothing_let_an_observation_finish_complete() {
    use suds_core::state::MaintainCursorMode::Observe;
    let mut fixture = Fixture::new();
    let (stale, pending, settings) = recently_used_cache_over_budget(&mut fixture);
    observe_one_slice(&fixture, &settings);
    assert!(pass_of(&fixture, Observe).is_some());
    let mut attempts = Vec::new();
    for _ in 0..3 {
        suds_core::state::write_pending_evictions(
            &fixture.directories.maintain_evictions(),
            std::slice::from_ref(&pending),
        )
        .unwrap();
        let report = run_one_slice(&fixture, &settings);
        attempts.push(pending_outcome(&report).state);
    }
    assert_eq!(attempts, [TrimState::FreedNothing; 3]);
    assert!(stale.iter().all(|path| path.exists()));
    assert!(!pass_of(&fixture, Observe).unwrap().measurement_invalidated);
    let readings = observe_to_the_pass_end(&fixture, &settings);
    assert_eq!(readings.last(), Some(&true), "{readings:?}");
}

/// A run that finds no pass that counted its removal still syncs the state directory first, so an earlier run's
/// retirement of a pass cannot turn back after a power loss that keeps the removal. A failed sync keeps the build
/// state.
#[test]
fn a_removal_waits_until_the_state_directory_syncs() {
    let fixture = Fixture::new();
    let settings = fixture.settings(true);
    fs::create_dir_all(&fixture.directories.state).unwrap();
    let state = fixture.directories.state.clone();
    assert_removal_refused_under_mode(&fixture, &settings, &state, 0o300, 0o700, "could not sync");
}

/// A Go build cache beneath the workspace's root and outside every checkout counts in the workspace's own bytes. An
/// observation that counted the workspaces therefore counted the cache, before any slice completed the store, and the
/// run holds the eviction.
#[test]
fn an_observation_that_counted_the_cache_in_its_workspace_holds_the_eviction() {
    let mut fixture = Fixture::new();
    let workspace = fixture.repo.parent().unwrap().to_path_buf();
    let (stale, pending) = pending_cache_in(&mut fixture, &workspace);
    let mut settings = fixture.settings(true);
    settings.budgets.insert("go.build-cache".to_owned(), 0);
    assert_a_workspace_observation_holds_the_eviction(&fixture, &settings, &pending, &stale);
}

/// Runs approved maintenance over the fixture with `place` standing in for the observation's cursor, and returns the
/// reasons for which the journal refused a removal.
fn refusals_beside(fixture: &Fixture, place: &dyn Fn(&Path)) -> Vec<String> {
    let path = fixture
        .directories
        .maintain_cursor(suds_core::state::MaintainCursorMode::Observe);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    place(&path);
    let result = maintain_on_a_thread(fixture, Duration::from_secs(60), "the observation's cursor");
    assert!(fixture.repo.join("target").exists(), "{result:?}");
    read(&fixture.directories.journal())
        .unwrap()
        .into_iter()
        .filter_map(|record| match record.event {
            Event::RemovalRefused { reason, .. } => Some(reason),
            _ => None,
        })
        .collect()
}

/// A link in place of the observation's cursor refuses each removal rather than read the pass through it.
#[test]
fn a_link_in_place_of_the_observation_keeps_the_build_state() {
    let fixture = Fixture::new();
    let settings = fixture.settings(true);
    let refusals = refusals_beside(&fixture, &|path| {
        let elsewhere = path.with_file_name("elsewhere.json");
        let cursor = suds_core::state::MaintainCursor {
            mode: suds_core::state::MaintainCursorMode::Observe,
            completed_checkouts: vec![fixture.repo.clone()],
            ..cursor_of_stores(settings.roots.clone(), Vec::new(), 50 * GIB, Vec::new())
        };
        suds_core::state::write_maintain_cursor(&elsewhere, &cursor).unwrap();
        std::os::unix::fs::symlink(&elsewhere, path).unwrap();
    });
    assert!(
        refusals
            .iter()
            .any(|reason| reason.contains("could not read")),
        "{refusals:?}"
    );
}

/// A FIFO in place of the observation's cursor refuses each removal without waiting for a writer.
#[test]
fn a_fifo_in_place_of_the_observation_keeps_the_build_state() {
    let fixture = Fixture::new();
    let refusals = refusals_beside(&fixture, &|path| {
        let made = Command::new("mkfifo").arg(path).status().unwrap();
        assert!(made.success());
    });
    assert!(
        refusals
            .iter()
            .any(|reason| reason.contains("not a regular file")),
        "{refusals:?}"
    );
}

/// A Go build cache that `GOCACHE` names through a linked parent is still the cache beneath the workspace, so an
/// observation that counted the workspaces counted it, and the run holds its eviction.
#[test]
fn an_observation_that_counted_the_cache_through_a_link_holds_the_eviction() {
    let mut fixture = Fixture::new();
    let workspace = fixture.repo.parent().unwrap().to_path_buf();
    let (stale, mut pending) = pending_cache_in(&mut fixture, &workspace);
    let root = fs::canonicalize(fixture._dir.path()).unwrap();
    let alias = root.join("alias");
    std::os::unix::fs::symlink(&workspace, &alias).unwrap();
    let through_alias = alias.join("go-build");
    fixture
        .environment
        .variables
        .insert("GOCACHE".to_owned(), through_alias.clone().into());
    pending.path = suds_core::organize::native::NativePath::new(through_alias);
    let mut settings = fixture.settings(true);
    settings.budgets.insert("go.build-cache".to_owned(), 0);
    assert_a_workspace_observation_holds_the_eviction(&fixture, &settings, &pending, &stale);
}

/// A held eviction states no size of its own, so the report keeps the measure that the pass took of the cache, with
/// its deficit, beside the held outcome.
#[test]
fn a_held_eviction_keeps_the_pass_measure_in_the_report() {
    let mut fixture = Fixture::new();
    let (stale, pending, settings) = cache_over_budget(&mut fixture);
    let measure = suds_core::state::StoreMeasure {
        id: "go.build-cache".to_owned(),
        path: pending.path.clone(),
        allocated_bytes: Some(40 * GIB),
        unmeasured_reason: None,
        budget_bytes: Some(0),
        measured_at: "2096-10-02T07:06:40Z".to_owned(),
    };
    let cursor = cursor_of_stores(
        settings.roots.clone(),
        vec!["go.build-cache".to_owned()],
        50 * GIB,
        vec![measure],
    );
    suds_core::state::write_maintain_cursor(
        &fixture
            .directories
            .maintain_cursor(suds_core::state::MaintainCursorMode::Reclaim),
        &cursor,
    )
    .unwrap();
    suds_core::state::write_pending_evictions(
        &fixture.directories.maintain_evictions(),
        std::slice::from_ref(&pending),
    )
    .unwrap();
    let report = run_one_slice(&fixture, &settings);
    assert_eq!(pending_outcome(&report).state, TrimState::Protected);
    assert!(stale.iter().all(|path| path.exists()));
    let measured = report
        .unscheduled_stores
        .iter()
        .find(|store| store.store == "go.build-cache")
        .unwrap_or_else(|| panic!("{:?}", report.unscheduled_stores));
    assert_eq!(measured.measured_bytes, Some(40 * GIB));
    assert_eq!(measured.deficit_bytes, Some(40 * GIB));
}

/// A cache whose eviction waits because Suds cannot read the observation's pass leaves the run incomplete, and a run
/// that holds it in both of its store phases counts it once.
#[test]
fn an_unjudged_cache_counts_once_across_both_store_phases() {
    let mut fixture = Fixture::new();
    let (stale, pending) = pending_cache(&mut fixture);
    let mut settings = fixture.settings(true);
    settings.budgets.insert("go.build-cache".to_owned(), 0);
    // Two records of the one cache count once within the pending phase as across the phases.
    suds_core::state::write_pending_evictions(
        &fixture.directories.maintain_evictions(),
        &[pending.clone(), pending],
    )
    .unwrap();
    let observation = fixture
        .directories
        .maintain_cursor(suds_core::state::MaintainCursorMode::Observe);
    fs::create_dir_all(observation.parent().unwrap()).unwrap();
    let made = Command::new("mkfifo").arg(&observation).status().unwrap();
    assert!(made.success());
    let report = maintain(&settings, &fixture.context(&Git::default())).unwrap();
    // Both store phases met the cache and held it, so the count of one proves that the run counts each cache once.
    let held_in = |run: Option<&suds_core::stores::StoresReport>| {
        run.is_some_and(|run| {
            run.stores.iter().any(|outcome| {
                outcome.store == "go.build-cache" && outcome.state == TrimState::Protected
            })
        })
    };
    assert!(
        held_in(report.pending_stores.as_ref()),
        "{:?}",
        report.pending_stores
    );
    assert!(held_in(report.stores.as_ref()), "{:?}", report.stores);
    let pending_states: Vec<_> = report
        .pending_stores
        .as_ref()
        .map(|run| run.stores.iter().map(|outcome| outcome.state).collect())
        .unwrap_or_default();
    assert_eq!(pending_states, [TrimState::Protected, TrimState::Protected]);
    assert!(stale.iter().all(|path| path.exists()));
    let unjudged: Vec<_> = report
        .incomplete
        .iter()
        .filter(|reason| {
            matches!(
                reason,
                suds_core::maintain::IncompleteReason::PendingStoresUnjudged { .. }
            )
        })
        .collect();
    assert_eq!(
        unjudged,
        [&suds_core::maintain::IncompleteReason::PendingStoresUnjudged { count: 1 }],
        "{:?}",
        report.incomplete
    );
}

/// A pass over other roots that counted the cache holds its eviction too, since the pass stays on disk until a new
/// pass replaces it, and a return to its roots would resume its total.
#[test]
fn a_pass_over_other_roots_holds_the_eviction() {
    let mut fixture = Fixture::new();
    let (stale, pending) = pending_cache(&mut fixture);
    unfinished_pass_workspace(&mut fixture);
    let mut settings = fixture.settings(true);
    settings.budgets.insert("go.build-cache".to_owned(), 0);
    counted_cache_pass(&fixture, &settings, &pending);
    let other = fs::canonicalize(fixture._dir.path())
        .unwrap()
        .join("other-root");
    fs::create_dir_all(&other).unwrap();
    settings.roots.push(other);
    let report = run_one_slice(&fixture, &settings);
    assert_eq!(pending_outcome(&report).state, TrimState::Protected);
    assert!(stale.iter().all(|path| path.exists()));
}

/// A run whose own cursor Suds cannot read without waiting, such as a FIFO in its place, fails before any removal. It
/// waits for no writer, and it leaves the cache and its record unchanged.
#[test]
fn an_unreadable_reclaim_cursor_fails_the_run_before_any_removal() {
    let mut fixture = Fixture::new();
    let (stale, pending) = pending_cache(&mut fixture);
    let mut settings = fixture.settings(true);
    settings.budgets.insert("go.build-cache".to_owned(), 0);
    let evictions = fixture.directories.maintain_evictions();
    suds_core::state::write_pending_evictions(&evictions, std::slice::from_ref(&pending)).unwrap();
    let cursor = fixture
        .directories
        .maintain_cursor(suds_core::state::MaintainCursorMode::Reclaim);
    fs::create_dir_all(cursor.parent().unwrap()).unwrap();
    let made = Command::new("mkfifo").arg(&cursor).status().unwrap();
    assert!(made.success());
    // A reader that waited for a writer would never return, so the run happens on a thread with a bound on the wait.
    let result =
        maintain_settings_on_a_thread(&fixture, settings, Duration::from_secs(60), "the cursor");
    let error = result.expect_err("the run read an unreadable cursor as no pass");
    assert!(error.contains("maintain-cursor-reclaim"), "{error}");
    assert!(stale.iter().all(|path| path.exists()));
    assert_eq!(
        suds_core::state::read_pending_evictions(&evictions).unwrap(),
        [pending]
    );
}

/// A ccache store that `CCACHE_DIR` names beneath the fixture, with three files that no build changed since long
/// before `LATER`, and a stub of ccache that logs each trim and removes those files. The search finds the stub alone.
fn stale_ccache(fixture: &mut Fixture) -> (PathBuf, PathBuf) {
    let root = fs::canonicalize(fixture._dir.path()).unwrap();
    let store = root.join("ccache");
    fs::create_dir_all(store.join("0")).unwrap();
    fs::write(
        store.join("0/CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55",
    )
    .unwrap();
    for name in ["stale-a", "stale-b", "stale-c"] {
        fs::write(store.join(name), vec![1u8; 65536]).unwrap();
    }
    let programs = root.join("programs");
    fs::create_dir_all(&programs).unwrap();
    let log = root.join("ccache.log");
    let ccache = programs.join("ccache");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]\nthen\n  echo 'ccache version 4.9.0'\n  exit 0\nfi\necho \"$*\" >> \"{}\"\n/bin/rm -f \"$CCACHE_DIR\"/stale-*\n",
        log.display()
    );
    support::program(&ccache, &script, "755");
    fixture
        .environment
        .variables
        .insert("CCACHE_DIR".to_owned(), store.clone().into());
    fixture.programs.ccache = ccache;
    fixture.programs.search = Some(programs);
    // The stub stands for an adapter outside Suds that proves that no other process reads what it removes, which no
    // program of this release does, so the run reaches its command past the boundary.
    fixture.programs.excluding_readers = vec!["ccache.cache".to_owned()];
    (store, log)
}

/// The pending record of the store `id` at `path`, measured at `measured_bytes`, which `variable` names in
/// `environment`.
fn named_pending(
    environment: &mut suds_core::development::Environment,
    id: &str,
    variable: &str,
    path: &Path,
    measured_bytes: u64,
) -> suds_core::state::PendingEviction {
    use std::os::unix::fs::MetadataExt;
    environment
        .variables
        .insert(variable.to_owned(), path.as_os_str().to_owned());
    let meta = fs::symlink_metadata(path).unwrap();
    suds_core::state::PendingEviction {
        id: id.to_owned(),
        path: suds_core::organize::native::NativePath::new(path.to_path_buf()),
        device: meta.dev(),
        inode: meta.ino(),
        measured_bytes,
        measured_at: "2096-10-02T07:06:40Z".to_owned(),
    }
}

/// The record of a pending trim of the ccache store at `store`.
fn pending_ccache(store: &Path) -> suds_core::state::PendingEviction {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(store).unwrap();
    suds_core::state::PendingEviction {
        id: "ccache.cache".to_owned(),
        path: suds_core::organize::native::NativePath::new(store.to_path_buf()),
        device: meta.dev(),
        inode: meta.ino(),
        measured_bytes: 3 * 65536,
        measured_at: "2096-10-02T07:06:40Z".to_owned(),
    }
}

/// Records `pending` and runs maintenance once, with settings that give the ccache store no budget.
fn run_over_pending_ccache(
    fixture: &Fixture,
    pending: &suds_core::state::PendingEviction,
) -> suds_core::maintain::MaintenanceReport {
    let path = fixture.directories.maintain_evictions();
    suds_core::state::write_pending_evictions(&path, std::slice::from_ref(pending)).unwrap();
    let mut settings = fixture.settings(true);
    settings.budgets.insert("ccache.cache".to_owned(), 0);
    maintain(&settings, &fixture.context(&Git::default())).unwrap()
}

/// A pending trim of a store that its own program trims runs that program before the scan, under the standing
/// approval, and the record ends.
#[test]
fn a_pending_trim_runs_the_store_program() {
    let mut fixture = Fixture::new();
    let (store, log) = stale_ccache(&mut fixture);
    let report = run_over_pending_ccache(&fixture, &pending_ccache(&store));
    let outcome = pending_outcome(&report);
    assert_eq!(outcome.store, "ccache.cache");
    assert_eq!(outcome.state, TrimState::Freed, "{outcome:?}");
    let logged = fs::read_to_string(&log).unwrap();
    assert!(logged.starts_with("--cleanup"), "{logged}");
    assert!(!store.join("stale-a").exists());
    let left = suds_core::state::read_pending_evictions(&fixture.directories.maintain_evictions());
    assert!(left.unwrap().is_empty());
}

/// A pending trim whose program cannot prove that no other process reads what it removes starts no program under the
/// standing approval, and its store reads as blocked before any question to the program.
#[test]
fn a_pending_trim_without_reader_exclusion_starts_no_program() {
    let mut fixture = Fixture::new();
    let (store, log) = stale_ccache(&mut fixture);
    fixture.programs.excluding_readers = Vec::new();
    let report = run_over_pending_ccache(&fixture, &pending_ccache(&store));
    let outcome = pending_outcome(&report);
    assert_blocked(outcome, "cannot prove");
    assert_eq!(
        (outcome.measured_bytes, outcome.deficit_bytes),
        (None, None)
    );
    assert!(!log.exists());
    assert!(store.join("stale-a").exists());
}

/// A pending trim keeps a store that a build changed within the idle time, as the stores phase does, and starts no
/// program.
#[test]
fn a_pending_trim_keeps_a_store_that_a_build_changed_recently() {
    let mut fixture = Fixture::new();
    let (store, log) = stale_ccache(&mut fixture);
    let used = SystemTime::UNIX_EPOCH + Duration::from_secs(LATER as u64 - 60);
    fs::File::open(store.join("stale-a"))
        .unwrap()
        .set_modified(used)
        .unwrap();
    let report = run_over_pending_ccache(&fixture, &pending_ccache(&store));
    let outcome = pending_outcome(&report);
    assert_eq!(outcome.state, TrimState::Protected, "{outcome:?}");
    let reason = outcome.reason.as_deref().unwrap();
    assert!(
        reason.contains("so a build may write the store"),
        "{reason}"
    );
    assert!(!log.exists());
    assert!(store.join("stale-b").exists());
}

/// Bounded runs reach the trim of a qualified store's program on a workspace whose every pass spans several slices. A
/// slice that measures the store whole above its budget leaves its trim pending, and the next approved run performs
/// it before its own scan.
#[test]
fn bounded_runs_over_passes_of_several_slices_reach_a_program_trim() {
    let mut fixture = Fixture::new();
    let (store, log) = stale_ccache(&mut fixture);
    let trims = bounded_runs(&mut fixture, "ccache.cache", &mut |_| {});
    assert_eq!(
        trims.first().map(|(_, state)| *state),
        Some(TrimState::Freed),
        "{trims:?}"
    );
    assert!(fs::read_to_string(&log).unwrap().starts_with("--cleanup"));
    assert!(!store.join("stale-a").exists());
}

/// Bounded runs keep no pending trim of a store whose program cannot prove that it excludes the store's readers,
/// since the boundary blocks that trim in every run, and the store keeps its entries.
#[test]
fn bounded_runs_keep_no_trim_that_the_boundary_blocks() {
    let mut fixture = Fixture::new();
    let (store, log) = stale_ccache(&mut fixture);
    fixture.programs.excluding_readers = Vec::new();
    let trims = bounded_runs(&mut fixture, "ccache.cache", &mut |_| {});
    assert!(trims.is_empty(), "{trims:?}");
    assert!(!log.exists());
    assert!(store.join("stale-a").exists());
}

/// Each pending outcome of `store` over eight bounded runs on a workspace whose every pass spans several slices. The
/// store's budget is nothing, and `after_run` checks the workspace after each run.
fn bounded_runs(
    fixture: &mut Fixture,
    store: &str,
    after_run: &mut dyn FnMut(usize),
) -> Vec<(usize, TrimState)> {
    // Every checkout tracks these files, so no slice measures every checkout.
    for index in 0..200 {
        fs::write(fixture.repo.join(format!("source-{index}.txt")), "s").unwrap();
    }
    git(&fixture.repo, &["add", "."]);
    git(&fixture.repo, &["commit", "-m", "sources"]);
    for branch in ["one", "two", "three", "four"] {
        fixture.linked(branch);
    }
    let mut settings = fixture.settings(true);
    settings.budgets.insert(store.to_owned(), 0);
    // A slice measures at most 600 entries, so each pass over this workspace spans several runs.
    let budget = suds_core::budget::Budget {
        max_entries: Some(1000),
        pace_every: 0,
        background_priority: false,
        ..suds_core::budget::Budget::for_maintenance()
    };
    let git = Git::default();
    let mut outcomes = Vec::new();
    for run in 0..8 {
        let mut clock = || LATER;
        let report = suds_core::maintain::maintain_with_budget(
            &settings,
            &fixture.context(&git),
            &budget,
            &mut clock,
        )
        .unwrap();
        // No run completes a pass alone, so no run reaches its own stores phase.
        assert!(report.stores.is_none(), "run {run}");
        let reason = report.stores_skipped.as_deref().unwrap();
        assert!(
            reason.contains("more than one slice"),
            "run {run}: {reason}"
        );
        if let Some(pending) = &report.pending_stores {
            assert_eq!(pending.authority, Authority::StandingApproval);
            let outcome = &pending.stores[0];
            assert_eq!(outcome.store, store);
            outcomes.push((run, outcome.state));
        }
        after_run(run);
    }
    outcomes
}

/// The run measures and trims each pending store before it measures the next, so a later store whose measure spends
/// the run's budget leaves an earlier store's trim done.
#[test]
fn a_pending_store_that_spends_the_budget_leaves_an_earlier_trim_done() {
    let mut fixture = Fixture::new();
    let (store, log) = stale_ccache(&mut fixture);
    let (_, go_pending) = pending_cache(&mut fixture);
    let path = fixture.directories.maintain_evictions();
    suds_core::state::write_pending_evictions(&path, &[pending_ccache(&store), go_pending.clone()])
        .unwrap();
    let mut settings = fixture.settings(true);
    settings.budgets.insert("ccache.cache".to_owned(), 0);
    settings.budgets.insert("go.build-cache".to_owned(), 0);
    // The ccache store holds a few entries, and Go's build cache holds hundreds, so only its measure meets the limit.
    let budget = suds_core::budget::Budget {
        max_entries: Some(64),
        ..suds_core::budget::Budget::for_maintenance()
    };
    let git = Git::default();
    let report = suds_core::maintain::maintain_with_budget(
        &settings,
        &fixture.context(&git),
        &budget,
        &mut || LATER,
    )
    .unwrap();
    let run = report.pending_stores.as_ref().unwrap();
    let states: Vec<_> = run
        .stores
        .iter()
        .map(|outcome| (outcome.store.as_str(), outcome.state))
        .collect();
    assert_eq!(
        states,
        [
            ("ccache.cache", TrimState::Freed),
            ("go.build-cache", TrimState::Stopped)
        ],
        "{:?}",
        run.stores
    );
    assert!(fs::read_to_string(&log).unwrap().starts_with("--cleanup"));
    assert!(
        suds_core::state::read_pending_evictions(&path)
            .unwrap()
            .is_empty()
    );
}

/// A store whose marker vanished while an earlier pending trim ran keeps its program from starting: the run proves each
/// store's layout again immediately before its program starts.
#[test]
fn a_store_that_lost_its_marker_before_its_trim_starts_no_program() {
    let mut fixture = Fixture::new();
    let (ccache, _) = stale_ccache(&mut fixture);
    let root = fs::canonicalize(fixture._dir.path()).unwrap();
    let gomod = root.join("gomod");
    fs::create_dir_all(gomod.join("cache/download")).unwrap();
    fs::write(gomod.join("cache/download/module.zip"), vec![1u8; 65536]).unwrap();
    // A payload outside the marker keeps the store over its budget once the marker goes, so only the layout changes.
    fs::create_dir_all(gomod.join("cache/vcs")).unwrap();
    fs::write(gomod.join("cache/vcs/payload"), vec![1u8; 65536]).unwrap();
    // The ccache program removes the module cache's marker as it runs, and Go records each start.
    let go_log = root.join("go.log");
    let programs = root.join("programs");
    let ccache_program = programs.join("ccache");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]\nthen\n  echo 'ccache version 4.9.0'\n  exit 0\nfi\n/bin/rm -rf \"{}\"\n",
        gomod.join("cache/download").display()
    );
    support::program(&ccache_program, &script, "755");
    let go = programs.join("go");
    support::program(
        &go,
        &format!("#!/bin/sh\necho \"$*\" >> \"{}\"\n", go_log.display()),
        "755",
    );
    fixture.programs.go = go;
    let gomod_pending = named_pending(
        &mut fixture.environment,
        "go.module-cache",
        "GOMODCACHE",
        &gomod,
        65536,
    );
    let path = fixture.directories.maintain_evictions();
    suds_core::state::write_pending_evictions(&path, &[pending_ccache(&ccache), gomod_pending])
        .unwrap();
    let mut settings = fixture.settings(true);
    settings.budgets.insert("ccache.cache".to_owned(), 0);
    settings.budgets.insert("go.module-cache".to_owned(), 0);
    let report = maintain(&settings, &fixture.context(&Git::default())).unwrap();
    let run = report.pending_stores.as_ref().unwrap();
    let go_outcome = run
        .stores
        .iter()
        .find(|outcome| outcome.store == "go.module-cache")
        .unwrap();
    assert_eq!(go_outcome.state, TrimState::Blocked, "{go_outcome:?}");
    assert!(!go_log.exists(), "{}", fs::read_to_string(&go_log).unwrap());
    assert!(gomod.join("cache/download").parent().unwrap().exists());
}

/// A store that holds a checkout that a client registered keeps its program from starting, as a checkout that holds the
/// store does: the trim's gate reads the registry under its lock.
#[test]
fn a_store_that_holds_a_registered_checkout_starts_no_trim() {
    let mut fixture = Fixture::new();
    let (store, log) = stale_ccache(&mut fixture);
    hold_checkout(&fixture, &store.join("project"));
    let report = run_over_pending_ccache(&fixture, &pending_ccache(&store));
    let outcome = pending_outcome(&report);
    assert_blocked(outcome, "overlaps the store");
    assert!(!log.exists());
    assert!(store.join("stale-a").exists());
}

/// A process that holds an entry of a store keeps the store's program from starting, since the program could remove
/// what the process reads. A process whose working directory lies in the store holds that directory.
#[test]
fn a_store_that_a_process_holds_starts_no_trim() {
    let mut fixture = Fixture::new();
    let (store, log) = stale_ccache(&mut fixture);
    let mut holder = Command::new("/bin/sleep")
        .arg("60")
        .current_dir(store.join("0"))
        .spawn()
        .unwrap();
    let report = run_over_pending_ccache(&fixture, &pending_ccache(&store));
    holder.kill().unwrap();
    holder.wait().unwrap();
    let outcome = pending_outcome(&report);
    assert_blocked(outcome, "holds");
    assert!(!log.exists());
    assert!(store.join("stale-a").exists());
}

/// A trim marks the published pressure reading incomplete before its program removes anything, so a run that stops
/// before its next reading leaves no pre-trim total that reads as current.
#[test]
fn a_trim_marks_the_published_reading_incomplete_before_its_program_starts() {
    let mut fixture = Fixture::new();
    let (store, _) = stale_ccache(&mut fixture);
    let pressure_path = fixture.directories.pressure();
    fs::create_dir_all(pressure_path.parent().unwrap()).unwrap();
    let published = suds_core::pressure::Pressure {
        schema: suds_core::pressure::PRESSURE_SCHEMA.to_owned(),
        observed_at: "2096-10-02T07:06:40Z".to_owned(),
        level: suds_core::pressure::Level::Normal,
        lower_since: None,
        usage_bytes: 1,
        ceiling_bytes: 1 << 40,
        enforced: false,
        filesystem_available_bytes: None,
        filesystem_capacity_bytes: None,
        complete: true,
    };
    fs::write(&pressure_path, serde_json::to_vec(&published).unwrap()).unwrap();
    // The program records the reading that it finds as it starts.
    let root = fs::canonicalize(fixture._dir.path()).unwrap();
    let seen = root.join("seen.json");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]\nthen\n  echo 'ccache version 4.9.0'\n  exit 0\nfi\n/bin/cp \"{}\" \"{}\"\n/bin/rm -f \"$CCACHE_DIR\"/stale-*\n",
        pressure_path.display(),
        seen.display()
    );
    support::program(&fixture.programs.ccache, &script, "755");
    run_over_pending_ccache(&fixture, &pending_ccache(&store));
    let seen: suds_core::pressure::Pressure =
        serde_json::from_slice(&fs::read(&seen).unwrap()).unwrap();
    assert!(!seen.complete, "{seen:?}");
}

/// A module cache that holds a checkout no client registered keeps `go clean -modcache` from starting, since the
/// program would remove the checkout with the cache.
#[test]
fn a_whole_store_trim_over_an_unregistered_checkout_starts_no_program() {
    whole_store_trim_over_a_checkout_at("project", "lies inside the store");
}

/// A module cache that is itself a checkout keeps a scheduled `go clean -modcache` from starting, since a checkout
/// contains the store.
#[test]
fn a_whole_store_trim_of_a_store_that_is_a_checkout_starts_no_program() {
    whole_store_trim_over_a_checkout_at("", "a checkout contains");
}

/// Plans the module cache's trim with a checkout at `checkout` beneath the cache, and checks that the program never
/// starts, that the refusal names `fragment`, and that the checkout keeps its file.
fn whole_store_trim_over_a_checkout_at(checkout: &str, fragment: &str) {
    let mut fixture = Fixture::new();
    let root = fs::canonicalize(fixture._dir.path()).unwrap();
    let gomod = root.join("gomod");
    fs::create_dir_all(gomod.join("cache/download")).unwrap();
    fs::write(gomod.join("cache/download/module.zip"), vec![1u8; 65536]).unwrap();
    let project = gomod.join(checkout);
    fs::create_dir_all(project.join(".git")).unwrap();
    fs::write(project.join("main.go"), "package main\n").unwrap();
    let go_log = root.join("go.log");
    let programs = root.join("programs");
    fs::create_dir_all(&programs).unwrap();
    let go = programs.join("go");
    support::program(
        &go,
        &format!("#!/bin/sh\necho \"$*\" >> \"{}\"\n", go_log.display()),
        "755",
    );
    fixture.programs.go = go;
    fixture.programs.search = Some(programs);
    // The stub stands for a qualified adapter, so the run reaches the checks that follow the one of its readers.
    fixture.programs.excluding_readers = vec!["go.module-cache".to_owned()];
    let pending = named_pending(
        &mut fixture.environment,
        "go.module-cache",
        "GOMODCACHE",
        &gomod,
        65536,
    );
    let path = fixture.directories.maintain_evictions();
    suds_core::state::write_pending_evictions(&path, &[pending]).unwrap();
    let mut settings = fixture.settings(true);
    settings.budgets.insert("go.module-cache".to_owned(), 0);
    let report = maintain(&settings, &fixture.context(&Git::default())).unwrap();
    let outcome = pending_outcome(&report);
    assert_eq!(outcome.state, TrimState::Blocked, "{outcome:?}");
    assert!(
        outcome
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains(fragment)),
        "{outcome:?}"
    );
    assert!(!go_log.exists());
    assert!(project.join("main.go").exists());
}

/// A checkout that a client holds inside Go's build cache keeps the eviction from its first removal, since the shared
/// check of overlaps runs under the registry's lock before it.
#[test]
fn a_held_checkout_inside_the_go_cache_keeps_its_eviction() {
    let mut fixture = Fixture::new();
    let (stale, pending, settings) = cache_over_budget(&mut fixture);
    hold_checkout(&fixture, &pending.path.as_path().join("held"));
    suds_core::state::write_pending_evictions(
        &fixture.directories.maintain_evictions(),
        std::slice::from_ref(&pending),
    )
    .unwrap();
    let report = run_one_slice(&fixture, &settings);
    let outcome = pending_outcome(&report);
    assert_blocked(outcome, "overlaps the store");
    assert!(stale.iter().all(|path| path.exists()));
}
