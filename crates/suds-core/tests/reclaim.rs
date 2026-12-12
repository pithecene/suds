//! Tests of reclaim plans against temporary repositories that Git builds.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use suds_core::coordination::Mutation;
use suds_core::development::{Environment, inspect};
use suds_core::organize::journal::{Event, Journal, JournalState, RunKind, RunStatus, read};
use suds_core::reclaim::execute::{Authority, Conditions, ReclaimReport, apply};
use suds_core::reclaim::git::Git;
use suds_core::reclaim::liveness::Liveness;
use suds_core::reclaim::plan::{
    Candidate, CheckoutScope, Decision, Kept, Observed, Policy, ReclaimPlan, Subject, plan_reclaim,
};
use suds_core::registry::{self, Reading, Standings};
use suds_core::state::Directories;
use tempfile::TempDir;

mod support;
use support::git;

/// The plan's idle time in these tests.
const IDLE: u64 = 3600;

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn build_output(checkout: &Path) {
    write(&checkout.join("target/CACHEDIR.TAG"), "Signature: cargo");
    write(&checkout.join("target/debug/app"), "binary");
}

/// A main checkout with a remote that holds its branch, and one linked
/// checkout whose branch the remote holds too. Each checkout holds Cargo's
/// build output, which Git ignores.
struct Fixture {
    _dir: TempDir,
    workspace: PathBuf,
    repo: PathBuf,
    linked: PathBuf,
    journal: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let workspace = root.join("workspace");
        let repo = workspace.join("repo");
        let remote = root.join("remote.git");
        let linked = repo.join(".worktrees/feature");
        fs::create_dir_all(&repo).unwrap();
        git(&root, &["init", "--bare", "remote.git"]);
        git(&repo, &["init"]);
        write(&repo.join("Cargo.toml"), "[package]");
        write(&repo.join(".gitignore"), "target/\n.worktrees/\n");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "first"]);
        git(
            &repo,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(&repo, &["push", "origin", "main"]);
        git(
            &repo,
            &["worktree", "add", "-b", "feature", linked.to_str().unwrap()],
        );
        write(&linked.join("src/lib.rs"), "pub fn f() {}");
        git(&linked, &["add", "."]);
        git(&linked, &["commit", "-m", "feature"]);
        git(&linked, &["push", "origin", "feature"]);
        build_output(&repo);
        build_output(&linked);
        let fixture = Fixture {
            journal: root.join("journal"),
            _dir: dir,
            workspace,
            repo,
            linked,
        };
        // Each test of another rule starts from an ended claim.
        fixture.end_claim(&fixture.linked);
        fixture
    }

    fn end_claim(&self, checkout: &Path) {
        registry::append_ended(&self.registry(), checkout, "session", None, None, 0).unwrap();
    }

    /// Plans as if `IDLE` and one more hour had passed since the fixture's
    /// files changed, so no file counts as recent.
    fn plan(&self, liveness: &Result<Liveness, String>, checkouts: bool) -> ReclaimPlan {
        self.plan_at(liveness, checkouts, now() + 2 * IDLE_SECONDS)
    }

    /// The plan of a scheduled run, which names no checkout.
    fn plan_derived(&self) -> ReclaimPlan {
        self.plan_with_scope(
            &nobody(),
            CheckoutScope::DerivedOnly,
            now() + 2 * IDLE_SECONDS,
        )
    }

    fn plan_at(
        &self,
        liveness: &Result<Liveness, String>,
        checkouts: bool,
        at: i64,
    ) -> ReclaimPlan {
        let scope = if checkouts {
            CheckoutScope::AllLinked
        } else {
            CheckoutScope::Released
        };
        self.plan_with_scope(liveness, scope, at)
    }

    fn plan_with_scope(
        &self,
        liveness: &Result<Liveness, String>,
        scope: CheckoutScope,
        at: i64,
    ) -> ReclaimPlan {
        self.plan_judged(liveness, scope, at, false)
    }

    /// The plan of `suds reclaim`, which names every reason that keeps a
    /// candidate.
    fn plan_every(&self, liveness: &Result<Liveness, String>, at: i64) -> ReclaimPlan {
        self.plan_judged(liveness, CheckoutScope::Released, at, true)
    }

    fn plan_judged(
        &self,
        liveness: &Result<Liveness, String>,
        scope: CheckoutScope,
        at: i64,
        every_reason: bool,
    ) -> ReclaimPlan {
        self.plan_counted(liveness, scope, at, every_reason).0
    }

    /// A plan and the number of times that its planning launched Git.
    fn plan_counted(
        &self,
        liveness: &Result<Liveness, String>,
        scope: CheckoutScope,
        at: i64,
        every_reason: bool,
    ) -> (ReclaimPlan, u64) {
        let scan = inspect(
            std::slice::from_ref(&self.workspace),
            &Environment::default(),
        );
        let policy = Policy {
            idle_seconds: IDLE,
            checkouts: scope,
            tolerate_unreadable_processes: false,
            every_reason,
        };
        let observed = Observed {
            liveness,
            registry: &self.standings(),
        };
        let git = Git::default();
        let plan = plan_reclaim(&scan, &observed, &git, policy, at);
        (plan, git.runner().launches())
    }

    /// The registry's standings in this fixture's state directory.
    fn standings(&self) -> Reading {
        registry::reading(&self.registry())
    }

    fn registry(&self) -> PathBuf {
        self.journal.with_file_name("registry.jsonl")
    }

    /// A run of removals that coordinates through the fixture's own state directory.
    fn mutation(&self) -> Mutation {
        Mutation::begin(&self.state()).unwrap()
    }

    fn record(&self, checkout: &Path, event: registry::Event) {
        if event == registry::Event::Released {
            registry::append_ended(&self.registry(), checkout, "bosun", Some("wf-1"), None, 0)
                .unwrap();
        } else {
            registry::append(&self.registry(), checkout, "bosun", Some("wf-1"), event, 0).unwrap();
        }
    }

    fn release_landed(&self) -> String {
        let head = Git::default().head(&self.linked).unwrap();
        registry::append_ended(
            &self.registry(),
            &self.linked,
            "bosun",
            None,
            Some(&head),
            0,
        )
        .unwrap();
        head
    }

    /// Applies `plan` at the time for which `plan` planned, with the
    /// processes that `observe` reports before each removal.
    fn apply_with(
        &self,
        plan: &ReclaimPlan,
        observe: &mut dyn FnMut() -> Result<Liveness, String>,
    ) -> ReclaimReport {
        self.apply_at(plan, observe, now() + 2 * IDLE_SECONDS)
    }

    fn apply_at(
        &self,
        plan: &ReclaimPlan,
        observe: &mut dyn FnMut() -> Result<Liveness, String>,
        at: i64,
    ) -> ReclaimReport {
        let mut journal = open_journal(&self.journal);
        let registry_path = self.registry();
        let conditions = Conditions {
            authority: Authority::Person,
            observe,
            registry: &mut || self.standings(),
            registry_path: Some(&registry_path),
            git: &Git::default(),
            now: at,
        };
        apply(&mut journal, plan, conditions, &mut self.mutation()).unwrap()
    }

    fn apply(&self, plan: &ReclaimPlan) -> ReclaimReport {
        self.apply_with(plan, &mut nobody)
    }

    fn apply_unattended(&self, plan: &ReclaimPlan, at: i64) -> ReclaimReport {
        let registry_path = self.registry();
        apply(
            &mut open_journal(&self.journal),
            plan,
            Conditions {
                authority: Authority::StandingApproval,
                observe: &mut nobody,
                registry: &mut || self.standings(),
                registry_path: Some(&registry_path),
                git: &Git::default(),
                now: at,
            },
            &mut self.mutation(),
        )
        .unwrap()
    }
}

/// The refusal of a checkout in a run that no person approved.
fn not_covered(checkout: &Path) -> String {
    format!(
        "{} is a checkout, which the standing approval does not cover",
        checkout.display()
    )
}

const IDLE_SECONDS: i64 = 3600;

/// Opens the journal, and waits when it is busy. A test in another thread
/// can start Git between two runs of one test, and the new process holds a
/// copy of this journal's lock until it runs its program.
fn open_journal(directory: &Path) -> Journal {
    for _ in 0..200 {
        match Journal::open(directory) {
            Err(suds_core::organize::journal::JournalError::Busy) => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            opened => return opened.unwrap(),
        }
    }
    panic!("the journal at {} stayed busy", directory.display());
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(since.as_secs()).unwrap()
}

fn nobody() -> Result<Liveness, String> {
    Ok(Liveness::of(Vec::new()))
}

fn find<'a>(plan: &'a ReclaimPlan, path: &Path) -> &'a Candidate {
    plan.candidates
        .iter()
        .find(|candidate| candidate.path.as_path() == path)
        .unwrap_or_else(|| panic!("no candidate {}", path.display()))
}

#[test]
fn removes_idle_build_state_and_leaves_every_source_file() {
    let fixture = Fixture::new();
    let plan = fixture.plan_derived();
    assert_eq!(plan.candidates.len(), 2);
    assert!(
        plan.candidates
            .iter()
            .all(|candidate| candidate.decision == Decision::Remove)
    );
    assert!(matches!(
        plan.candidates[0].subject,
        Subject::BuildState { .. }
    ));

    let report = fixture.apply(&plan);
    assert_eq!(report.status, RunStatus::Complete);
    assert_eq!(report.freed_bytes, plan.removable_bytes());
    assert!(!fixture.repo.join("target").exists());
    assert!(!fixture.linked.join("target").exists());
    assert!(fixture.repo.join("Cargo.toml").exists());
    assert!(fixture.linked.join("src/lib.rs").exists());
    assert!(Git::default().is_clean(&fixture.linked).unwrap());

    let records = read(&fixture.journal).unwrap();
    let removed = records
        .iter()
        .filter(|record| matches!(record.event, Event::Removed { .. }))
        .count();
    assert_eq!(removed, 2);
    assert!(matches!(
        records[1].event,
        Event::ReclaimStarted {
            authority: Authority::Person,
            ..
        }
    ));
}

#[test]
fn keeps_build_state_while_a_process_works_in_its_checkout() {
    let fixture = Fixture::new();
    let busy = Ok(Liveness::of(vec![fixture.linked.join("src")]));
    let plan = fixture.plan(&busy, false);
    let kept = find(&plan, &fixture.linked.join("target"));
    assert_eq!(kept.kept, Some(Kept::InUse));
    // A process in the linked checkout lies beneath the main checkout too.
    assert_eq!(
        find(&plan, &fixture.repo.join("target")).kept,
        Some(Kept::InUse)
    );
}

#[test]
fn keeps_build_state_that_changed_within_the_idle_time() {
    let fixture = Fixture::new();
    let plan = fixture.plan_at(&nobody(), false, now());
    assert!(
        plan.candidates
            .iter()
            .all(|candidate| candidate.kept == Some(Kept::RecentlyModified))
    );
    assert_eq!(plan.removable_bytes(), 0);
}

#[test]
fn keeps_everything_when_the_processes_are_unknown() {
    let fixture = Fixture::new();
    let plan = fixture.plan(&Err("no process table".to_owned()), true);
    assert!(
        plan.candidates
            .iter()
            .all(|candidate| candidate.kept == Some(Kept::Unverified))
    );
}

#[test]
fn never_names_a_main_checkout_for_removal() {
    let fixture = Fixture::new();
    let plan = fixture.plan(&nobody(), true);
    let checkouts: Vec<&Path> = plan
        .candidates
        .iter()
        .filter(|candidate| candidate.subject == Subject::LinkedCheckout)
        .map(|candidate| candidate.path.as_path())
        .collect();
    assert_eq!(checkouts, [fixture.linked.as_path()]);
}

#[test]
fn keeps_a_linked_checkout_with_work_that_no_remote_holds() {
    let fixture = Fixture::new();
    write(&fixture.linked.join("notes.txt"), "unsaved");
    let plan = fixture.plan(&nobody(), true);
    assert_eq!(
        find(&plan, &fixture.linked).kept,
        Some(Kept::UncommittedChanges)
    );

    git(&fixture.linked, &["add", "."]);
    git(&fixture.linked, &["commit", "-m", "local only"]);
    let plan = fixture.plan(&nobody(), true);
    assert_eq!(
        find(&plan, &fixture.linked).kept,
        Some(Kept::UnpushedCommits)
    );
}

#[test]
fn has_git_remove_a_clean_linked_checkout_that_a_remote_holds() {
    let fixture = Fixture::new();
    let plan = fixture.plan(&nobody(), true);
    assert_eq!(find(&plan, &fixture.linked).decision, Decision::Remove);

    let report = fixture.apply(&plan);
    assert_eq!(report.status, RunStatus::Complete);
    assert!(!fixture.linked.exists());
    assert!(fixture.repo.join("Cargo.toml").exists());
    // The branch and its commits stay in the repository and on the remote.
    git(&fixture.repo, &["rev-parse", "--verify", "feature"]);
    git(&fixture.repo, &["rev-parse", "--verify", "origin/feature"]);
}

#[test]
fn refuses_at_apply_what_changed_after_planning() {
    let fixture = Fixture::new();
    let plan = fixture.plan(&nobody(), true);
    // A process starts in the linked checkout, which lies beneath the main
    // one, and a file appears there, after the plan and before the run.
    let busy: Result<Liveness, String> = Ok(Liveness::of(vec![fixture.linked.clone()]));
    let report = fixture.apply_with(&plan, &mut || busy.clone());
    assert_eq!(report.status, RunStatus::Refused);
    assert!(fixture.repo.join("target").exists());
    assert!(fixture.linked.join("target").exists());
    assert!(report.removals.iter().all(|removal| {
        removal
            .refusal
            .as_ref()
            .unwrap()
            .contains("a process works")
    }));

    write(&fixture.linked.join("late.txt"), "late");
    let plan_before = plan;
    let report = fixture.apply(&plan_before);
    assert_eq!(report.status, RunStatus::Partial);
    assert!(fixture.linked.join("late.txt").exists());
    let kept = report
        .removals
        .iter()
        .find(|removal| removal.path.as_path() == fixture.linked)
        .unwrap();
    assert!(!kept.removed);
}

#[test]
fn refuses_build_state_whose_proof_left() {
    let fixture = Fixture::new();
    let plan = fixture.plan(&nobody(), false);
    fs::remove_file(fixture.repo.join("target/CACHEDIR.TAG")).unwrap();
    let report = fixture.apply(&plan);
    assert_eq!(report.status, RunStatus::Partial);
    assert!(fixture.repo.join("target/debug/app").exists());
    assert!(!fixture.linked.join("target").exists());
}

#[test]
fn keeps_build_state_that_holds_a_file_that_git_tracks() {
    let fixture = Fixture::new();
    write(&fixture.repo.join("target/vendored.rs"), "pub fn kept() {}");
    git(&fixture.repo, &["add", "-f", "target/vendored.rs"]);
    git(&fixture.repo, &["commit", "-m", "vendor"]);
    git(&fixture.repo, &["push", "origin", "main"]);

    let plan = fixture.plan(&nobody(), false);
    assert_eq!(
        find(&plan, &fixture.repo.join("target")).kept,
        Some(Kept::TrackedFiles)
    );
    assert_eq!(
        find(&plan, &fixture.linked.join("target")).decision,
        Decision::Remove
    );
    fixture.apply(&plan);
    assert!(fixture.repo.join("target/vendored.rs").exists());
}

#[test]
fn keeps_build_state_that_holds_a_repository() {
    let fixture = Fixture::new();
    let nested = fixture.repo.join("target/checkout");
    fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init"]);
    write(&nested.join("work.txt"), "unpushed");

    let plan = fixture.plan(&nobody(), false);
    assert_eq!(
        find(&plan, &fixture.repo.join("target")).kept,
        Some(Kept::HoldsCheckout)
    );

    // A repository that appears after planning stops the removal as well.
    let late = fixture.linked.join("target/late");
    fs::create_dir_all(&late).unwrap();
    git(&late, &["init"]);
    let report = fixture.apply(&plan);
    assert_eq!(report.status, RunStatus::Refused);
    assert!(late.join(".git").exists());
    assert!(nested.join("work.txt").exists());
}

#[test]
fn keeps_everything_while_the_system_hides_a_process_of_this_user() {
    let fixture = Fixture::new();
    let hidden = Ok(Liveness::of(Vec::new()).with_unreadable(vec!["7 (agent)".to_owned()]));
    let plan = fixture.plan(&hidden, false);
    assert!(
        plan.candidates
            .iter()
            .all(|candidate| candidate.kept == Some(Kept::Unverified))
    );
    assert!(
        plan.candidates[0]
            .evidence
            .last()
            .unwrap()
            .contains("7 (agent)")
    );

    let scan = inspect(
        std::slice::from_ref(&fixture.workspace),
        &Environment::default(),
    );
    let tolerant = Policy {
        idle_seconds: IDLE,
        checkouts: CheckoutScope::DerivedOnly,
        tolerate_unreadable_processes: true,
        every_reason: false,
    };
    let plan = plan_reclaim(
        &scan,
        &Observed {
            liveness: &hidden,
            registry: &Ok(Standings::new()),
        },
        &Git::default(),
        tolerant,
        now() + 2 * IDLE_SECONDS,
    );
    assert_eq!(plan.candidates[0].decision, Decision::Remove);
}

#[test]
fn refuses_at_apply_build_state_that_changed_within_the_idle_time() {
    let fixture = Fixture::new();
    let plan = fixture.plan(&nobody(), false);
    // The run happens now, when the fixture's files are minutes old.
    let report = fixture.apply_at(&plan, &mut nobody, now());
    assert_eq!(report.status, RunStatus::Refused);
    assert!(fixture.repo.join("target/debug/app").exists());
    assert!(
        report.removals[0]
            .refusal
            .as_ref()
            .unwrap()
            .contains("an entry changed at")
    );
}

#[test]
fn observes_the_processes_again_before_each_removal() {
    let fixture = Fixture::new();
    let plan = fixture.plan_derived();
    assert_eq!(plan.candidates.len(), 2);
    // A process starts in the main checkout after the first removal.
    let mut calls = 0;
    let main = fixture.repo.clone();
    let report = fixture.apply_with(&plan, &mut || {
        calls += 1;
        if calls == 1 {
            nobody()
        } else {
            Ok(Liveness::of(vec![main.clone()]))
        }
    });
    assert_eq!(report.status, RunStatus::Partial);
    assert!(!fixture.linked.join("target").exists());
    assert!(fixture.repo.join("target").exists());
}

#[test]
fn the_journal_lists_a_reclaim_run_with_its_removals() {
    let fixture = Fixture::new();
    let plan = fixture.plan_derived();
    let report = fixture.apply(&plan);
    let summaries = JournalState::from_records(&read(&fixture.journal).unwrap()).summaries();
    assert_eq!(summaries.len(), 1);
    let summary = &summaries[0];
    assert_eq!(summary.kind, RunKind::Reclaim);
    assert_eq!(summary.run, report.run);
    assert_eq!(summary.status, Some(RunStatus::Complete));
    assert!(!summary.undoable);
    assert_eq!(summary.removals.len(), 2);
    assert!(summary.removals.iter().all(|removal| removal.removed));
    assert_eq!(
        summary.removals[0].path.as_path(),
        fixture.linked.join("target")
    );
}

#[test]
fn names_each_directory_once_when_roots_overlap() {
    let fixture = Fixture::new();
    let scan = inspect(
        &[fixture.workspace.clone(), fixture.repo.clone()],
        &Environment::default(),
    );
    let policy = Policy {
        idle_seconds: IDLE,
        checkouts: CheckoutScope::AllLinked,
        tolerate_unreadable_processes: false,
        every_reason: false,
    };
    let plan = plan_reclaim(
        &scan,
        &Observed {
            liveness: &nobody(),
            registry: &Ok(Standings::new()),
        },
        &Git::default(),
        policy,
        now() + 2 * IDLE_SECONDS,
    );
    assert_eq!(plan.candidates.len(), 3);
    let report = fixture.apply(&plan);
    assert_eq!(report.status, RunStatus::Complete);
}

#[test]
fn keeps_what_a_client_registered_and_reclaims_what_it_released_first() {
    let fixture = Fixture::new();
    fixture.record(&fixture.linked, registry::Event::Registered);
    let plan = fixture.plan(&nobody(), true);
    assert_eq!(
        find(&plan, &fixture.linked.join("target")).kept,
        Some(Kept::Registered)
    );
    assert_eq!(find(&plan, &fixture.linked).kept, Some(Kept::Registered));
    // The registration covers the linked checkout alone.
    assert_eq!(
        find(&plan, &fixture.repo.join("target")).decision,
        Decision::Remove
    );

    // A released checkout enters the plan without the policy for linked
    // checkouts, and before every other checkout.
    fixture.record(&fixture.linked, registry::Event::Released);
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(plan.candidates[0].checkout.as_path(), fixture.linked);
    assert_eq!(find(&plan, &fixture.linked).decision, Decision::Remove);
    let report = fixture.apply(&plan);
    assert_eq!(report.status, RunStatus::Complete);
    assert!(!fixture.linked.exists());
}

#[test]
fn removes_build_state_that_each_claimant_released_and_keeps_the_claimed_checkout() {
    let fixture = Fixture::new();
    fixture.record(&fixture.linked, registry::Event::Registered);
    registry::append_build_state_released(
        &fixture.registry(),
        &fixture.linked,
        "bosun",
        Some("wf-1"),
        None,
        0,
    )
    .unwrap();
    let plan = fixture.plan(&nobody(), true);
    assert_eq!(
        find(&plan, &fixture.linked.join("target")).decision,
        Decision::Remove
    );
    // The claim keeps the checkout itself.
    assert_eq!(find(&plan, &fixture.linked).kept, Some(Kept::Registered));
    fixture.apply(&plan);
    assert!(!fixture.linked.join("target").exists());
    assert!(fixture.linked.join("src/lib.rs").exists());

    // A later registration of the same claimant protects the build state again.
    build_output(&fixture.linked);
    fixture.record(&fixture.linked, registry::Event::Registered);
    let plan = fixture.plan(&nobody(), true);
    assert_eq!(
        find(&plan, &fixture.linked.join("target")).kept,
        Some(Kept::Registered)
    );
}

#[test]
fn a_registration_during_the_run_keeps_the_checkout() {
    let fixture = Fixture::new();
    fixture.record(&fixture.linked, registry::Event::Released);
    let plan = fixture.plan(&nobody(), false);
    fixture.record(&fixture.linked, registry::Event::Registered);
    let report = fixture.apply(&plan);
    assert!(fixture.linked.join("target").exists());
    assert!(fixture.linked.exists());
    assert!(!fixture.repo.join("target").exists());
    assert_eq!(report.status, RunStatus::Partial);
}

#[test]
fn keeps_everything_while_the_registry_cannot_be_read() {
    let fixture = Fixture::new();
    fs::write(fixture.registry(), b"damaged\n").unwrap();
    let plan = fixture.plan(&nobody(), true);
    assert!(
        plan.candidates
            .iter()
            .all(|candidate| candidate.kept == Some(Kept::Unverified))
    );

    // A registry that breaks after planning stops each removal as well.
    fs::remove_file(fixture.registry()).unwrap();
    let plan = fixture.plan(&nobody(), false);
    fs::write(fixture.registry(), b"damaged\n").unwrap();
    let report = fixture.apply(&plan);
    assert_eq!(report.status, RunStatus::Refused);
    assert!(fixture.repo.join("target").exists());
}

#[test]
fn a_registration_keeps_each_checkout_beneath_its_own() {
    let fixture = Fixture::new();
    // The linked checkout lies beneath the main checkout that a client
    // registered.
    fixture.record(&fixture.repo, registry::Event::Registered);
    let plan = fixture.plan(&nobody(), true);
    assert!(
        plan.candidates
            .iter()
            .all(|candidate| candidate.kept == Some(Kept::Registered))
    );
    assert_eq!(plan.candidates.len(), 3);
}

#[test]
fn reads_a_plan_that_an_earlier_release_recorded() {
    let fixture = Fixture::new();
    let plan = fixture.plan(&nobody(), false);
    let mut document = serde_json::to_value(&plan).unwrap();
    // An earlier release wrote no such field into the journal.
    document
        .as_object_mut()
        .unwrap()
        .remove("tolerate_unreadable_processes");
    let earlier: ReclaimPlan = serde_json::from_value(document).unwrap();
    assert!(!earlier.tolerate_unreadable_processes);
    assert_eq!(earlier.candidates, plan.candidates);
}

#[test]
fn removes_build_state_that_holds_a_repository_that_a_build_fetched() {
    let fixture = Fixture::new();
    let (build, fetched) = cmake_build(&fixture, &fixture.repo);

    let scan = inspect(
        std::slice::from_ref(&fixture.workspace),
        &Environment::default(),
    );
    // The inspection lists the repository as no checkout of its own.
    assert!(
        scan.checkouts
            .iter()
            .all(|checkout| checkout.path != fetched)
    );
    let plan = fixture.plan(&nobody(), false);
    let candidate = find(&plan, &build);
    assert_eq!(
        candidate.decision,
        Decision::Remove,
        "{:?}",
        candidate.evidence
    );
    assert!(
        candidate
            .evidence
            .iter()
            .any(|fact| fact.contains("holds only what a remote holds"))
    );

    // A commit that no remote holds keeps the whole directory.
    write(&fetched.join("patch.txt"), "local");
    git(&fetched, &["add", "."]);
    git(&fetched, &["commit", "-m", "local patch"]);
    let report = fixture.apply(&plan);
    assert!(fetched.join("patch.txt").exists());
    assert!(!fixture.linked.join("target").exists());
    assert_eq!(report.status, RunStatus::Partial);
}

/// A CMake build directory in `checkout` that Git ignores. Its build cloned
/// one dependency in CMake's way, beside the bookkeeping of that fetch. The
/// result is the build directory and the dependency's repository.
fn cmake_build(fixture: &Fixture, checkout: &Path) -> (PathBuf, PathBuf) {
    let remote = fixture.workspace.parent().unwrap().join("remote.git");
    let build = checkout.join("build");
    write(&build.join("CMakeCache.txt"), "");
    write(&build.join("_deps/dependency-subbuild/CMakeLists.txt"), "");
    git(
        &build.join("_deps"),
        &[
            "clone",
            "--quiet",
            remote.to_str().unwrap(),
            "dependency-src",
        ],
    );
    write(&fixture.repo.join(".git/info/exclude"), "build/\n.vcpkg/\n");
    (build.clone(), build.join("_deps/dependency-src"))
}

/// A vcpkg checkout that the linked checkout cloned into its own tree, which
/// Git ignores there.
fn fetched_toolchain(fixture: &Fixture) -> PathBuf {
    let remote = fixture.workspace.parent().unwrap().join("remote.git");
    git(
        &fixture.linked,
        &["clone", "--quiet", remote.to_str().unwrap(), ".vcpkg"],
    );
    let toolchain = fixture.linked.join(".vcpkg");
    write(&toolchain.join(".vcpkg-root"), "");
    write(
        &toolchain.join(".git/info/exclude"),
        ".vcpkg-root\nbuildtrees/\n",
    );
    write(&fixture.repo.join(".git/info/exclude"), "build/\n.vcpkg/\n");
    toolchain
}

#[test]
fn removes_a_toolchain_that_a_checkout_fetched_as_a_repository() {
    let fixture = Fixture::new();
    let toolchain = fetched_toolchain(&fixture);

    let plan = fixture.plan(&nobody(), false);
    let candidate = find(&plan, &toolchain);
    assert!(matches!(
        candidate.subject,
        Subject::FetchedToolchain { .. }
    ));
    assert_eq!(candidate.checkout.as_path(), fixture.linked);
    assert_eq!(
        candidate.decision,
        Decision::Remove,
        "{:?}",
        candidate.evidence
    );

    // A local commit in the toolchain keeps it.
    write(&toolchain.join("port.txt"), "patched");
    git(&toolchain, &["add", "port.txt"]);
    git(&toolchain, &["commit", "-m", "local port"]);
    let report = fixture.apply(&plan);
    assert!(toolchain.join("port.txt").exists());
    let kept = report
        .removals
        .iter()
        .find(|removal| removal.path.as_path() == toolchain)
        .unwrap();
    assert!(!kept.removed);

    // Without the commit, the run removes it.
    git(&toolchain, &["reset", "--quiet", "--hard", "origin/main"]);
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(find(&plan, &toolchain).decision, Decision::Remove);
    fixture.apply(&plan);
    assert!(!toolchain.exists());
    assert!(fixture.linked.join("src/lib.rs").exists());
}

#[test]
fn removes_each_cache_that_a_project_points_into_its_checkout() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    write(&fixture.repo.join(".git/info/exclude"), ".cache/\n");
    let cache = fixture.linked.join(".cache");
    write(
        &cache.join("go-build/README"),
        "This directory holds cached build artifacts from the Go build system.\n",
    );
    write(&cache.join("go-build/trim.txt"), "1");
    write(&cache.join("go-build/00/object-a"), "object");
    write(&cache.join("go-build/ff/object-b"), "object");
    write(
        &cache.join("go-mod/cache/download/example.com/@v/list"),
        "v1",
    );
    // Go lets no one write a module's directory.
    let module = cache.join("go-mod/example.com@v1");
    write(&module.join("lib.go"), "package lib");
    fs::set_permissions(&module, fs::Permissions::from_mode(0o555)).unwrap();
    write(
        &cache.join("ccache/0/CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by ccache.\n",
    );
    write(&cache.join("ccache/0/stats"), "0");
    // A directory with a README of its own is no cache, and a marker behind
    // a symbolic link proves nothing.
    write(&fixture.linked.join("docs/README"), "The documents.");
    let outside = fixture.workspace.join("outside");
    write(&outside.join("download/keep"), "");
    write(&outside.join("CACHEDIR.TAG"), "");
    write(&outside.join("stats"), "");
    fs::create_dir_all(cache.join("linked")).unwrap();
    std::os::unix::fs::symlink(&outside, cache.join("linked/cache")).unwrap();
    std::os::unix::fs::symlink(&outside, cache.join("linked/0")).unwrap();

    let plan = fixture.plan(&nobody(), false);
    for (name, label) in [("go-build", "go"), ("go-mod", "go"), ("ccache", "ccache")] {
        let candidate = find(&plan, &cache.join(name));
        assert_eq!(
            candidate.decision,
            Decision::Remove,
            "{:?}",
            candidate.evidence
        );
        let Subject::BuildState { ecosystem } = candidate.subject else {
            panic!("{name} is build state");
        };
        assert_eq!(ecosystem.label(), label);
    }
    for other in [fixture.linked.join("docs"), cache.join("linked")] {
        assert!(
            plan.candidates
                .iter()
                .all(|candidate| candidate.path.as_path() != other)
        );
    }

    let report = fixture.apply(&plan);
    assert_eq!(report.status, RunStatus::Complete, "{:?}", report.removals);
    assert!(!cache.join("go-build").exists());
    assert!(!cache.join("go-mod").exists());
    assert!(!cache.join("ccache").exists());
    assert!(fixture.linked.join("docs/README").exists());
}

#[test]
fn a_fetched_repository_holds_no_branch_tag_stash_or_worktree_of_its_own() {
    let fixture = Fixture::new();
    let (_, fetched) = cmake_build(&fixture, &fixture.repo);
    let git_adapter = Git::default();
    let only_fetched = || git_adapter.holds_only_fetched(&fetched).unwrap();
    assert!(only_fetched());

    // A commit on another local branch is work, though a remote holds the head.
    git(&fetched, &["checkout", "--quiet", "-b", "local"]);
    write(&fetched.join("patch.txt"), "local");
    git(&fetched, &["add", "."]);
    git(&fetched, &["commit", "-m", "local patch"]);
    git(&fetched, &["checkout", "--quiet", "main"]);
    assert!(!only_fetched());

    // A local tag proves no fetch.
    git(&fetched, &["tag", "kept", "local"]);
    git(&fetched, &["branch", "--quiet", "-D", "local"]);
    assert!(!only_fetched());
    git(&fetched, &["tag", "-d", "kept"]);
    assert!(only_fetched());

    // A second worktree borrows the repository.
    let other = fixture.workspace.join("borrower");
    git(
        &fetched,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            other.to_str().unwrap(),
        ],
    );
    assert!(!only_fetched());
    git(&fetched, &["worktree", "remove", other.to_str().unwrap()]);
    assert!(only_fetched());

    // A directory inside another checkout is no repository of its own.
    assert!(
        !git_adapter
            .holds_only_fetched(&fixture.linked.join("src"))
            .unwrap()
    );
}

#[test]
fn a_shallow_fetch_at_a_tag_holds_only_what_it_fetched() {
    let fixture = Fixture::new();
    let remote = fixture.workspace.parent().unwrap().join("remote.git");
    git(&fixture.repo, &["tag", "v1"]);
    git(&fixture.repo, &["push", "--quiet", "origin", "v1"]);
    let url = format!("file://{}", remote.display());
    git(
        &fixture.workspace,
        &[
            "clone", "--quiet", "--depth", "1", "--branch", "v1", &url, "shallow",
        ],
    );
    let shallow = fixture.workspace.join("shallow");
    let git_adapter = Git::default();
    assert!(git_adapter.holds_only_fetched(&shallow).unwrap());

    write(&shallow.join("patch.txt"), "local");
    git(&shallow, &["add", "."]);
    git(&shallow, &["commit", "-m", "local patch"]);
    assert!(!git_adapter.holds_only_fetched(&shallow).unwrap());
}

#[test]
fn a_repository_that_no_layout_proves_fetched_stays_a_checkout() {
    let fixture = Fixture::new();
    let (build, _) = cmake_build(&fixture, &fixture.repo);
    // A person cloned a repository into the build directory.
    let remote = fixture.workspace.parent().unwrap().join("remote.git");
    write(&build.join("tools/.keep"), "");
    git(
        &build.join("tools"),
        &["clone", "--quiet", remote.to_str().unwrap(), "mine"],
    );
    let mine = build.join("tools/mine");

    let scan = inspect(
        std::slice::from_ref(&fixture.workspace),
        &Environment::default(),
    );
    assert!(scan.checkouts.iter().any(|checkout| checkout.path == mine));
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(find(&plan, &build).kept, Some(Kept::HoldsCheckout));
    fixture.apply(&plan);
    assert!(mine.join(".git").exists());
}

#[test]
fn a_fetched_repository_with_work_keeps_its_linked_checkout() {
    let fixture = Fixture::new();
    let plan = fixture.plan(&nobody(), true);
    assert_eq!(find(&plan, &fixture.linked).decision, Decision::Remove);

    // A repository inside an ignored build directory keeps the checkout. Work
    // in that repository also keeps it when an earlier plan runs.
    let (_, fetched) = cmake_build(&fixture, &fixture.linked);
    let held = fixture.plan(&nobody(), true);
    assert_eq!(find(&held, &fixture.linked).kept, Some(Kept::HoldsCheckout));
    write(&fetched.join("notes.txt"), "untracked");
    let kept = fixture.plan(&nobody(), true);
    assert_eq!(find(&kept, &fixture.linked).kept, Some(Kept::HoldsCheckout));
    fixture.apply(&plan);
    assert!(fetched.join("notes.txt").exists());
}

#[test]
fn a_registration_inside_a_candidate_keeps_the_candidate() {
    let fixture = Fixture::new();
    let (build, fetched) = cmake_build(&fixture, &fixture.repo);
    let toolchain = fetched_toolchain(&fixture);
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(find(&plan, &build).decision, Decision::Remove);
    assert_eq!(find(&plan, &toolchain).decision, Decision::Remove);

    fixture.record(&fetched, registry::Event::Registered);
    fixture.record(&toolchain, registry::Event::Registered);
    let held = fixture.plan(&nobody(), false);
    assert_eq!(find(&held, &build).kept, Some(Kept::Registered));
    assert_eq!(find(&held, &toolchain).kept, Some(Kept::Registered));
    // The earlier plan meets the registrations at its removals.
    fixture.apply(&plan);
    assert!(fetched.exists());
    assert!(toolchain.exists());
}

#[test]
fn keeps_a_toolchain_that_is_no_repository_or_that_holds_one() {
    let fixture = Fixture::new();
    let toolchain = fetched_toolchain(&fixture);
    // A build tree of the toolchain holds a repository of its own.
    let nested = toolchain.join("buildtrees/port");
    fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "--quiet"]);
    write(&nested.join("work.txt"), "work");
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(find(&plan, &toolchain).kept, Some(Kept::HoldsCheckout));
    fs::remove_dir_all(&nested).unwrap();

    // A checkout that tracks vcpkg's files holds no fetched repository.
    fs::remove_dir_all(toolchain.join(".git")).unwrap();
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(find(&plan, &toolchain).decision, Decision::Keep);
    fixture.apply(&plan);
    assert!(toolchain.join(".vcpkg-root").exists());
}

/// Sets the modification time of `path` and of everything beneath it.
fn backdate(path: &Path, to: SystemTime) {
    let meta = fs::symlink_metadata(path).unwrap();
    if meta.is_symlink() {
        return;
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            backdate(&entry.unwrap().path(), to);
        }
    }
    fs::File::open(path).unwrap().set_modified(to).unwrap();
}

#[test]
fn removes_a_released_checkout_and_its_build_state_in_one_run() {
    let fixture = Fixture::new();
    fixture.record(&fixture.linked, registry::Event::Released);
    // The checkout last changed two idle times before the run, and the run
    // happens at the present, so a change during the run counts as recent.
    let idle = std::time::Duration::from_secs(IDLE);
    backdate(&fixture.linked, SystemTime::now() - 2 * idle);
    // A change within the plan's own second counts as later.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    // The backdating changed the revision of the pointer.
    fixture.record(&fixture.linked, registry::Event::Released);
    fixture.end_claim(&fixture.linked);
    let plan = fixture.plan_at(&nobody(), false, now());
    assert_eq!(find(&plan, &fixture.linked).decision, Decision::Remove);
    assert_eq!(
        find(&plan, &fixture.linked.join("target")).decision,
        Decision::Remove
    );

    let report = fixture.apply_at(&plan, &mut nobody, now());
    assert!(!fixture.linked.exists());
    let of_linked: Vec<_> = report
        .removals
        .iter()
        .filter(|removal| removal.path.as_path().starts_with(&fixture.linked))
        .collect();
    assert_eq!(of_linked.len(), 2);
    assert!(of_linked.iter().all(|removal| removal.removed));
    // The report lists the removals in the plan's order.
    assert!(report.removals.is_sorted_by_key(|removal| removal.index));
}

#[test]
fn removes_a_released_checkout_that_holds_a_read_only_go_cache() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    write(&fixture.repo.join(".git/info/exclude"), "go-mod/\n");
    let modules = fixture.linked.join("go-mod");
    write(&modules.join("cache/download/example.com/@v/list"), "v1");
    // Go lets no one write a module's directory.
    let module = modules.join("example.com@v1");
    write(&module.join("lib.go"), "package lib");
    fs::set_permissions(&module, fs::Permissions::from_mode(0o555)).unwrap();
    fixture.record(&fixture.linked, registry::Event::Released);

    // The plan is of the present, so the change that Suds makes to the cache's
    // permissions is later than the plan.
    backdate(
        &fixture.linked,
        SystemTime::now() - std::time::Duration::from_secs(2 * IDLE),
    );
    std::thread::sleep(std::time::Duration::from_millis(1100));
    // The backdating changed the revision of the pointer.
    fixture.record(&fixture.linked, registry::Event::Released);
    fixture.end_claim(&fixture.linked);
    let plan = fixture.plan_at(&nobody(), false, now());
    assert_eq!(find(&plan, &fixture.linked).decision, Decision::Remove);
    let report = fixture.apply_at(&plan, &mut nobody, now());
    assert_eq!(report.status, RunStatus::Complete, "{:?}", report.removals);
    assert!(!fixture.linked.exists());
}

#[test]
fn refuses_an_ignored_file_that_appeared_after_planning() {
    let fixture = Fixture::new();
    let head = fixture.release_landed();
    let at = now() + 2 * IDLE_SECONDS;
    let plan = fixture.plan_with_scope(&nobody(), CheckoutScope::Landed, at);
    let candidate = find(&plan, &fixture.linked);
    assert_eq!(candidate.decision, Decision::Remove);
    let proof = format!("the remote-tracking reference refs/remotes/origin/feature holds {head}");
    assert!(candidate.evidence.contains(&proof));

    let added = fixture.linked.join(".worktrees/history.jsonl");
    write(&added, "workflow history");
    assert!(Git::default().is_clean(&fixture.linked).unwrap());
    let reason = format!(
        "Suds could not account for {}",
        added.parent().unwrap().display()
    );

    let report = fixture.apply_unattended(&plan, at);
    let removal = report
        .removals
        .iter()
        .find(|removal| removal.path.as_path() == fixture.linked)
        .unwrap();
    assert!(!removal.removed);
    assert_eq!(removal.refusal, Some(not_covered(&fixture.linked)));
    assert_eq!(fs::read_to_string(&added).unwrap(), "workflow history");
    assert!(!fixture.linked.join("target").exists());
    assert!(read(&fixture.journal).unwrap().iter().any(|record| {
        matches!(&record.event, Event::RemovalRefused { run, reason: recorded, .. }
            if run == &report.run && recorded == &not_covered(&fixture.linked))
    }));

    // A person's plan keeps the record as well, and the plan states it.
    let plan = fixture.plan(&nobody(), false);
    let candidate = find(&plan, &fixture.linked);
    assert_eq!(candidate.kept, Some(Kept::UnaccountedContent));
    assert!(candidate.evidence.contains(&reason));
    fixture.apply(&plan);
    assert_eq!(fs::read_to_string(added).unwrap(), "workflow history");
}

#[test]
fn refuses_a_landed_checkout_when_its_tracking_reference_disappears() {
    let fixture = Fixture::new();
    fixture.release_landed();
    let at = now() + 2 * IDLE_SECONDS;
    let plan = fixture.plan_with_scope(&nobody(), CheckoutScope::Landed, at);
    assert_eq!(find(&plan, &fixture.linked).decision, Decision::Remove);
    git(
        &fixture.repo,
        &["update-ref", "-d", "refs/remotes/origin/feature"],
    );

    let later = fixture.plan_with_scope(&nobody(), CheckoutScope::Landed, at);
    assert_eq!(find(&later, &fixture.linked).kept, Some(Kept::Unverified));
    let report = fixture.apply_unattended(&plan, at);
    let removal = report
        .removals
        .iter()
        .find(|removal| removal.path.as_path() == fixture.linked)
        .unwrap();
    assert_eq!(removal.refusal, Some(not_covered(&fixture.linked)));
    assert!(fixture.linked.join("src/lib.rs").is_file());
}

#[test]
fn removes_a_released_checkout_whose_head_a_client_reports_as_landed() {
    let fixture = Fixture::new();
    // Without a surviving remote-tracking reference, a client's --landed
    // assertion alone cannot prove that HEAD's commits stay reachable.
    git(
        &fixture.repo,
        &["push", "--quiet", "origin", "--delete", "feature"],
    );
    git(&fixture.repo, &["fetch", "--quiet", "--prune", "origin"]);
    fixture.record(&fixture.linked, registry::Event::Released);
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(
        find(&plan, &fixture.linked).kept,
        Some(Kept::UnpushedCommits)
    );

    fixture.release_landed();
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(
        find(&plan, &fixture.linked).kept,
        Some(Kept::UnpushedCommits)
    );

    // Once a surviving remote-tracking reference holds HEAD, the checkout
    // becomes eligible on a person's plan.
    let head = Git::default().head(&fixture.linked).unwrap();
    git(
        &fixture.repo,
        &["update-ref", "refs/remotes/origin/feature", &head],
    );
    let plan = fixture.plan(&nobody(), false);
    let candidate = find(&plan, &fixture.linked);
    assert_eq!(
        candidate.decision,
        Decision::Remove,
        "{:?}",
        candidate.evidence
    );

    // Standing approval covers no checkout.
    let unattended = fixture.apply_unattended(&plan, now() + 2 * IDLE_SECONDS);
    assert!(fixture.linked.exists());
    let removal = unattended
        .removals
        .iter()
        .find(|removal| removal.path.as_path() == fixture.linked)
        .unwrap();
    assert_eq!(removal.refusal, Some(not_covered(&fixture.linked)));

    // A commit after the report is work that no remote holds.
    write(&fixture.linked.join("src/more.rs"), "pub fn g() {}");
    git(&fixture.linked, &["add", "."]);
    git(&fixture.linked, &["commit", "-m", "more"]);
    let report = fixture.apply(&plan);
    assert!(fixture.linked.join("src/more.rs").exists());
    assert_ne!(report.status, RunStatus::Complete);

    // Pushing the new head and reporting it lets the checkout leave.
    let new_head = Git::default().head(&fixture.linked).unwrap();
    git(
        &fixture.repo,
        &["update-ref", "refs/remotes/origin/feature", &new_head],
    );
    fixture.release_landed();
    let plan = fixture.plan(&nobody(), false);
    fixture.apply(&plan);
    assert!(!fixture.linked.exists());
    assert!(
        registry::append_landed(
            &fixture.registry(),
            &fixture.linked,
            "bosun",
            None,
            "abc",
            0
        )
        .is_err()
    );
}

/// A file that Git ignores can be the only copy of what a person or a program
/// wrote, such as a secret or a record of work. The plan states what keeps the
/// checkout, and a file that appears after the plan keeps it too.
#[test]
fn a_persons_run_keeps_a_linked_checkout_with_an_ignored_file() {
    for ignored in [".env", "records/run.json"] {
        for before_plan in [true, false] {
            let fixture = Fixture::new();
            let exclude = fixture.repo.join(".git/info/exclude");
            fs::write(&exclude, ".env\nrecords/\n").unwrap();
            let file = fixture.linked.join(ignored);
            if before_plan {
                write(&file, "only copy");
            }
            let plan = fixture.plan(&nobody(), true);
            let expected = before_plan.then_some(Kept::UnaccountedContent);
            assert_eq!(find(&plan, &fixture.linked).kept, expected, "{ignored}");
            if !before_plan {
                write(&file, "only copy");
                let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1);
                for path in file.ancestors().take_while(|path| *path != fixture.linked) {
                    fs::File::open(path).unwrap().set_modified(old).unwrap();
                }
            }
            fixture.apply(&plan);
            assert_eq!(fs::read_to_string(&file).unwrap(), "only copy");
            assert!(fixture.linked.join("src/lib.rs").exists());
        }
    }
}

/// A person approves a plan as it stood. A change after the plan keeps its
/// candidate, however long the candidate then stands idle.
#[test]
fn a_change_after_the_plan_keeps_its_candidate() {
    let fixture = Fixture::new();
    let mut plan = fixture.plan(&nobody(), true);
    // The fixture's files are newer than this plan.
    plan.created_at = "2001-01-01T00:00:00Z".to_owned();
    let report = fixture.apply(&plan);
    assert!(report.removals.iter().all(|removal| !removal.removed));
    assert!(fixture.linked.join("target").exists());
    assert!(fixture.repo.join("target").exists());
}

/// A repository that appears between the owner and the build output can track
/// what the outer one ignores.
#[test]
fn keeps_build_state_that_another_checkout_came_to_own() {
    let fixture = Fixture::new();
    let inner = fixture.repo.join("crates/inner");
    write(&inner.join("Cargo.toml"), "[package]");
    build_output(&inner);
    let plan = fixture.plan(&nobody(), false);
    let target = inner.join("target");
    assert_eq!(find(&plan, &target).decision, Decision::Remove);
    git(&inner, &["init"]);
    git(&inner, &["add", "--force", "target"]);
    fixture.apply(&plan);
    assert!(target.exists());
}

#[test]
fn keeps_build_state_whose_repository_another_one_replaced() {
    let fixture = Fixture::new();
    let plan = fixture.plan(&nobody(), false);
    let target = fixture.repo.join("target");
    assert_eq!(find(&plan, &target).decision, Decision::Remove);
    let repository = fixture.repo.join(".git");
    fs::rename(&repository, fixture.repo.join("earlier.git")).unwrap();
    git(&fixture.repo, &["init"]);
    let report = fixture.apply(&plan);
    assert!(target.exists());
    let removal = report.removals.iter().find(|r| r.path.as_path() == target);
    assert!(
        removal
            .unwrap()
            .refusal
            .as_ref()
            .unwrap()
            .contains("another repository")
    );
}

/// A checkout can be build state by its layout, and its root then holds the
/// pointer to a repository.
#[test]
fn keeps_build_state_that_became_a_checkout() {
    let fixture = Fixture::new();
    let target = fixture.repo.join("target");
    let plan = fixture.plan(&nobody(), false);
    write(
        &target.join(".git"),
        "gitdir: /elsewhere/store/worktrees/target",
    );
    let report = fixture.apply(&plan);
    assert!(target.exists());
    let removal = report.removals.iter().find(|r| r.path.as_path() == target);
    assert!(
        removal
            .unwrap()
            .refusal
            .as_ref()
            .unwrap()
            .contains("another checkout")
    );
}

#[test]
fn keeps_a_checkout_whose_head_moved_after_the_plan() {
    let fixture = Fixture::new();
    let plan = fixture.plan(&nobody(), true);
    let candidate = find(&plan, &fixture.linked);
    assert_eq!(
        candidate.decision,
        Decision::Remove,
        "{:?}",
        candidate.evidence
    );
    git(&fixture.linked, &["switch", "--quiet", "--detach"]);
    git(
        &fixture.linked,
        &["commit", "--quiet", "--allow-empty", "-m", "later"],
    );
    git(
        &fixture.linked,
        &["push", "--quiet", "origin", "HEAD:refs/heads/later"],
    );
    let report = fixture.apply(&plan);
    assert!(fixture.linked.exists());
    let removal = report
        .removals
        .iter()
        .find(|r| r.path.as_path() == fixture.linked);
    assert!(
        removal
            .unwrap()
            .refusal
            .as_ref()
            .unwrap()
            .contains("the head of")
    );
}

#[test]
fn keeps_build_state_whose_checkout_points_to_another_repository() {
    let fixture = Fixture::new();
    backdate(
        &fixture.linked,
        SystemTime::now() - std::time::Duration::from_secs(2 * IDLE),
    );
    std::thread::sleep(std::time::Duration::from_millis(1100));
    // The backdating changed the revision of the pointer.
    fixture.end_claim(&fixture.linked);
    let plan = fixture.plan_at(&nobody(), false, now());
    let target = fixture.linked.join("target");
    assert_eq!(find(&plan, &target).decision, Decision::Remove);
    // The same content keeps every rule of Git, so only the change shows.
    let pointer = fixture.linked.join(".git");
    let content = fs::read(&pointer).unwrap();
    fs::write(&pointer, content).unwrap();
    let report = fixture.apply_at(&plan, &mut nobody, now());
    assert!(target.exists());
    let removal = report.removals.iter().find(|r| r.path.as_path() == target);
    let refusal = removal.unwrap().refusal.as_ref().unwrap();
    assert!(refusal.contains("changed after"), "{refusal}");
}

/// No process works in the checkout and no file is recent, so only the claim
/// keeps it. The main checkout's build output has no claim.
#[test]
fn a_claim_keeps_a_linked_checkout_and_its_builds_until_a_release_states_its_end() {
    use registry::Event::{Registered, Released};
    let fixture = Fixture::new();
    let path = fixture.registry();
    let linked = fixture.linked.clone();
    let target = linked.join("target");
    let kept = |reason: Kept| {
        let plan = fixture.plan(&nobody(), true);
        for candidate in [&linked, &target] {
            assert_eq!(find(&plan, candidate).kept, Some(reason));
        }
        let build = find(&plan, &fixture.repo.join("target"));
        assert_eq!(build.decision, Decision::Remove);
        let derived = fixture.plan_derived();
        assert_eq!(find(&derived, &target).kept, Some(reason));
        fixture
            .apply_unattended(&derived, now() + 2 * IDLE_SECONDS)
            .removals
            .len()
    };
    // A registration that failed left no record.
    fs::remove_file(&path).unwrap();
    assert_eq!(kept(Kept::Claimed), 1);
    build_output(&fixture.repo);
    // The session claims the checkout.
    registry::append(&path, &linked, "bosun", Some("wf-1"), Registered, 0).unwrap();
    assert_eq!(kept(Kept::Registered), 1);
    build_output(&fixture.repo);
    // An earlier version releases it at a merge and states no end.
    let head = Git::default().head(&linked).unwrap();
    registry::append(&path, &linked, "bosun", Some("wf-1"), Released, 0).unwrap();
    assert_eq!(kept(Kept::Claimed), 1);
    build_output(&fixture.repo);
    registry::append_landed(&path, &linked, "bosun", Some("wf-1"), &head, 0).unwrap();
    assert_eq!(kept(Kept::Claimed), 1);
    build_output(&fixture.repo);
    // The end of another claim leaves this one.
    fixture.end_claim(&linked);
    assert_eq!(kept(Kept::Claimed), 1);
    build_output(&fixture.repo);

    registry::append_ended(&path, &linked, "bosun", Some("wf-1"), None, 0).unwrap();
    let plan = fixture.plan(&nobody(), true);
    assert_eq!(find(&plan, &linked).decision, Decision::Remove);
    assert_eq!(find(&plan, &target).decision, Decision::Remove);
    // A claim after the plan keeps both.
    registry::append(&path, &linked, "bosun", Some("wf-2"), Registered, 0).unwrap();
    fixture.apply(&plan);
    assert!(target.exists());
    // Its release by an earlier version does too.
    registry::append(&path, &linked, "bosun", Some("wf-2"), Released, 0).unwrap();
    fixture.apply(&plan);
    assert!(target.exists());
    // A person who approved the plan read no claim of this attempt, so even its
    // end keeps both until another plan states it.
    registry::append_ended(&path, &linked, "bosun", Some("wf-2"), None, 0).unwrap();
    fixture.apply(&plan);
    assert!(target.exists());
    fixture.apply(&fixture.plan(&nobody(), true));
    assert!(!linked.exists());
}

/// The registration of the new checkout failed, so the path holds only the
/// earlier checkout's ended claim.
#[test]
fn an_ended_claim_frees_no_later_checkout_at_the_same_path() {
    let fixture = Fixture::new();
    let path = fixture.linked.to_str().unwrap();
    git(&fixture.repo, &["worktree", "remove", "--force", path]);
    git(&fixture.repo, &["worktree", "add", path, "feature"]);
    build_output(&fixture.linked);
    let plan = fixture.plan(&nobody(), true);
    for candidate in [&fixture.linked, &fixture.linked.join("target")] {
        assert_eq!(find(&plan, candidate).kept, Some(Kept::Claimed));
    }
    let stated = find(&plan, &fixture.linked).claim_lines();
    assert!(
        stated[0].starts_with("ended for another .git revision"),
        "{stated:?}"
    );
    // Another client's end leaves the claim of the client that registered
    // the earlier checkout.
    fixture.record(&fixture.linked, registry::Event::Released);
    let plan = fixture.plan(&nobody(), true);
    assert_eq!(find(&plan, &fixture.linked).kept, Some(Kept::Claimed));
    fixture.end_claim(&fixture.linked);
    let plan = fixture.plan(&nobody(), true);
    assert_eq!(find(&plan, &fixture.linked).decision, Decision::Remove);
}

#[test]
fn an_unread_git_entry_keeps_build_state_as_unverified() {
    let fixture = Fixture::new();
    let scan = inspect(
        std::slice::from_ref(&fixture.workspace),
        &Environment::default(),
    );
    fs::rename(fixture.repo.join(".git"), fixture.repo.join("earlier.git")).unwrap();
    let policy = Policy {
        idle_seconds: IDLE,
        checkouts: CheckoutScope::DerivedOnly,
        tolerate_unreadable_processes: false,
        every_reason: false,
    };
    let observed = Observed {
        liveness: &nobody(),
        registry: &fixture.standings(),
    };
    let at = now() + 2 * IDLE_SECONDS;
    let plan = plan_reclaim(&scan, &observed, &Git::default(), policy, at);
    let candidate = find(&plan, &fixture.repo.join("target"));
    assert_eq!(candidate.kept, Some(Kept::Unverified));
    let fact = candidate.evidence.last().unwrap();
    assert!(fact.starts_with("could not read"), "{fact}");
}

/// A plan states each client's claim on a checkout, whether the claim holds or
/// ended, and a kept candidate states it too.
#[test]
fn a_plan_states_each_claim_on_a_candidate() {
    let fixture = Fixture::new();
    let (path, linked) = (fixture.registry(), fixture.linked.clone());
    fs::remove_file(&path).unwrap();
    let lines = |candidate: &Path| find(&fixture.plan(&nobody(), true), candidate).claim_lines();
    assert_eq!(lines(&linked), ["no client states a claim"]);
    let claim = |attempt: &str, text: &str| {
        registry::append_claim(&path, &linked, "bosun", Some(attempt), text, 0).unwrap();
    };
    claim("wf-1", "session one");
    claim("wf-2", " session two ");
    registry::append_ended(&path, &linked, "bosun", Some("wf-1"), None, 60).unwrap();
    let on = format!("{:?}", linked.display().to_string());
    let first = "1970-01-01T00:00:00Z";
    let stated = [
        format!(
            "ended since 1970-01-01T00:01:00Z, client \"bosun\", attempt \"wf-1\", \
             registered {first} as \"session one\", on {on}"
        ),
        format!(
            "held since {first}, client \"bosun\", attempt \"wf-2\", \
             registered {first} as \"session two\", on {on}"
        ),
    ];
    assert_eq!(lines(&linked), stated);
    assert_eq!(lines(&linked.join("target")), stated);
    for text in [" ", "two\nlines"] {
        assert!(registry::append_claim(&path, &linked, "bosun", None, text, 0).is_err());
    }

    // A quote in a name ends no field of the line.
    let name = "bosun\", attempt \"wf-9";
    registry::append_claim(&path, &linked, name, None, "x", 0).unwrap();
    assert!(
        lines(&linked)
            .iter()
            .any(|line| line.contains(r#"client "bosun\", attempt \"wf-9""#))
    );

    // A path of two lines stays on one line.
    let odd = linked.join("a\"b\nc");
    registry::append_claim(&path, &odd, "odd", None, "x", 0).unwrap();
    let stated = lines(&linked);
    let line = stated.iter().find(|line| line.contains("\"odd\"")).unwrap();
    assert!(line.ends_with(r#"a\"b\nc""#), "{line}");

    // A registration without a text states none, whatever came before it.
    fixture.record(&linked, registry::Event::Registered);
    assert!(lines(&linked)[0].contains("without a text"));
    let released = registry::Event::Released;
    registry::append(&path, &linked, "bosun", Some("wf-1"), released, 0).unwrap();
    assert!(lines(&linked)[0].starts_with("released without an end"));
}

/// The same client claims the checkout again and ends the claim within the
/// second of the plan, so only the registry's records differ.
#[test]
fn a_changed_claim_keeps_the_candidate_of_an_approved_plan() {
    let fixture = Fixture::new();
    let repo = &fixture.repo;
    let claim_and_end = |checkout: &Path| {
        fixture.record(checkout, registry::Event::Registered);
        fixture.record(checkout, registry::Event::Released);
    };
    claim_and_end(&fixture.linked);
    claim_and_end(repo);
    let mut plan = fixture.plan(&nobody(), true);
    assert_eq!(find(&plan, &fixture.linked).decision, Decision::Remove);
    claim_and_end(&fixture.linked);
    // The main checkout's build state has no claim.
    claim_and_end(repo);
    let report = fixture.apply(&plan);
    assert!(fixture.linked.join("target").exists());
    assert!(!repo.join("target").exists());
    let removal = report
        .removals
        .iter()
        .find(|removal| removal.path.as_path() == fixture.linked);
    let refusal = removal.unwrap().refusal.as_ref().unwrap();
    assert!(refusal.contains("the claims on"), "{refusal}");

    // A plan of an earlier release states no claims.
    for candidate in &mut plan.candidates {
        candidate.claims = None;
    }
    fixture.apply(&plan);
    assert!(fixture.linked.join("target").exists());
}

#[test]
fn keeps_a_worktree_with_an_unpushed_private_reference() {
    let fixture = Fixture::new();
    // Create a unique commit held only by a worktree-private reference while
    // HEAD stays at a remotely reachable commit.
    let original_head = Git::default().head(&fixture.linked).unwrap();
    git(&fixture.linked, &["switch", "--quiet", "--detach"]);
    write(&fixture.linked.join("src/private.rs"), "pub fn p() {}\n");
    git(&fixture.linked, &["add", "src/private.rs"]);
    git(&fixture.linked, &["commit", "--quiet", "-m", "private"]);
    let unique = Git::default().head(&fixture.linked).unwrap();
    git(
        &fixture.linked,
        &["update-ref", "refs/worktree/keep", &unique],
    );
    git(
        &fixture.linked,
        &["switch", "--quiet", "--detach", &original_head],
    );

    // Ordinary check keeps the worktree because refs/worktree/keep is unpushed.
    fixture.record(&fixture.linked, registry::Event::Released);
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(
        find(&plan, &fixture.linked).kept,
        Some(Kept::UnpushedCommits)
    );

    // Even a --landed release covering HEAD still keeps the worktree while
    // refs/worktree/keep holds an unpushed commit.
    fixture.release_landed();
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(
        find(&plan, &fixture.linked).kept,
        Some(Kept::UnpushedCommits)
    );
}

fn apply_with_concurrent_register(
    fixture: &Fixture,
    plan: &ReclaimPlan,
    watched_candidate: &Path,
    registered_checkout: &Path,
    attempt: &str,
    claim: Option<&str>,
) -> ReclaimReport {
    let registry_path = fixture.registry();
    let watched = watched_candidate.to_path_buf();
    let checkout = registered_checkout.to_path_buf();
    let attempt = attempt.to_owned();
    let claim = claim.map(str::to_owned);
    let mut hooked = false;
    let mut hook = |candidate: &suds_core::reclaim::plan::Candidate| {
        if candidate.path.as_path() == watched && !hooked {
            hooked = true;
            let reg_path = registry_path.clone();
            let checkout = checkout.clone();
            let attempt = attempt.clone();
            let claim = claim.clone();
            let registered = std::thread::spawn(move || {
                registry::register(
                    &reg_path,
                    &checkout,
                    "bosun",
                    Some(&attempt),
                    claim.as_deref(),
                    100,
                )
            })
            .join()
            .unwrap();
            assert!(registered.is_ok(), "{registered:?}");
        }
    };

    let report = apply_before_lock(fixture, plan, &mut hook);
    assert!(hooked);
    report
}

/// Applies `plan` as a person's run, with `hook` before each removal's lock.
fn apply_before_lock(
    fixture: &Fixture,
    plan: &ReclaimPlan,
    hook: &mut dyn FnMut(&suds_core::reclaim::plan::Candidate),
) -> ReclaimReport {
    apply_hooked(
        fixture,
        plan,
        suds_core::reclaim::execute::ApplyHooks {
            before_lock: Some(hook),
            under_lock_before_remove: None,
            before_removal: None,
        },
    )
}

/// Applies `plan` as a person's run, with `hooks`.
fn apply_hooked(
    fixture: &Fixture,
    plan: &ReclaimPlan,
    hooks: suds_core::reclaim::execute::ApplyHooks<'_>,
) -> ReclaimReport {
    let registry_path = fixture.registry();
    let mut journal = open_journal(&fixture.journal);
    suds_core::reclaim::execute::apply_with_hooks(
        &mut journal,
        plan,
        Conditions {
            authority: Authority::Person,
            observe: &mut nobody,
            registry: &mut || fixture.standings(),
            registry_path: Some(&registry_path),
            git: &Git::default(),
            now: now() + 2 * IDLE_SECONDS,
        },
        hooks,
    )
    .unwrap()
}

/// A linked checkout whose claimant registered it and then released its build state.
fn released_build_state(fixture: &Fixture) {
    fixture.record(&fixture.linked, registry::Event::Registered);
    registry::append_build_state_released(
        &fixture.registry(),
        &fixture.linked,
        "bosun",
        Some("wf-1"),
        None,
        0,
    )
    .unwrap();
}

#[test]
fn an_unreadable_covering_checkout_keeps_released_build_state_as_unverified() {
    let fixture = Fixture::new();
    released_build_state(&fixture);
    // A registration of the directory above the repository covers the build
    // state too, and that directory has no .git entry for Suds to read.
    registry::append(
        &fixture.registry(),
        &fixture.workspace,
        "lab",
        None,
        registry::Event::Registered,
        0,
    )
    .unwrap();
    let plan = fixture.plan(&nobody(), true);
    let candidate = find(&plan, &fixture.linked.join("target"));
    assert_eq!(candidate.kept, Some(Kept::Unverified));
    let fact = candidate.evidence.last().unwrap();
    assert!(
        fact.contains("registered") && fact.contains("Suds could not read"),
        "{fact}"
    );
}

#[test]
fn a_covering_checkout_unreadable_under_the_lock_keeps_its_build_state() {
    let fixture = Fixture::new();
    released_build_state(&fixture);
    let target = fixture.linked.join("target");
    let plan = fixture.plan(&nobody(), true);
    assert_eq!(find(&plan, &target).decision, Decision::Remove);
    let git = fixture.linked.join(".git");
    let mut hook = |candidate: &suds_core::reclaim::plan::Candidate| {
        if candidate.path.as_path() == target && git.exists() {
            fs::rename(&git, fixture.linked.join("earlier.git")).unwrap();
        }
    };
    let report = apply_before_lock(&fixture, &plan, &mut hook);
    assert!(target.exists());
    let refusal = report
        .removals
        .iter()
        .find(|r| r.path.as_path() == target)
        .and_then(|r| r.refusal.clone())
        .unwrap();
    assert!(
        refusal.contains("Suds could not read") && refusal.contains(".git"),
        "{refusal}"
    );
}

#[test]
fn registration_after_observation_wins_over_reclaim_commit() {
    let fixture = Fixture::new();
    fixture.record(&fixture.linked, registry::Event::Released);
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(find(&plan, &fixture.linked).decision, Decision::Remove);

    let report = apply_with_concurrent_register(
        &fixture,
        &plan,
        &fixture.linked,
        &fixture.linked,
        "wf-race",
        Some("session race"),
    );
    assert!(fixture.linked.exists());
    let removal = report
        .removals
        .iter()
        .find(|r| r.path.as_path() == fixture.linked)
        .unwrap();
    assert!(!removal.removed);
}

#[test]
fn registration_after_removal_reports_missing_checkout() {
    let fixture = Fixture::new();
    fixture.record(&fixture.linked, registry::Event::Released);
    let plan = fixture.plan(&nobody(), false);
    let report = fixture.apply(&plan);
    assert_eq!(report.status, RunStatus::Complete);
    assert!(!fixture.linked.exists());

    let err = registry::register(
        &fixture.registry(),
        &fixture.linked,
        "bosun",
        Some("wf-late"),
        None,
        200,
    )
    .unwrap_err();
    assert!(err.contains("no longer exists"), "{err}");
}

#[test]
fn parent_checkout_registration_after_observation_protects_child_build_state() {
    let fixture = Fixture::new();
    let plan = fixture.plan(&nobody(), false);
    let target = fixture.repo.join("target");
    assert_eq!(find(&plan, &target).decision, Decision::Remove);

    let report =
        apply_with_concurrent_register(&fixture, &plan, &target, &fixture.repo, "wf-parent", None);
    assert!(target.exists());
    let removal = report
        .removals
        .iter()
        .find(|r| r.path.as_path() == target)
        .unwrap();
    assert!(!removal.removed);
}

#[test]
fn keeps_a_worktree_with_a_unique_orig_head() {
    let fixture = Fixture::new();
    let base = Git::default().head(&fixture.linked).unwrap();
    git(&fixture.linked, &["switch", "--quiet", "--detach"]);
    write(&fixture.linked.join("src/reset.rs"), "pub fn r() {}\n");
    git(&fixture.linked, &["add", "src/reset.rs"]);
    git(&fixture.linked, &["commit", "--quiet", "-m", "reset me"]);
    // Resetting back to the remotely reachable base stores the unique commit in
    // the worktree-private ORIG_HEAD pseudoreference.
    git(&fixture.linked, &["reset", "--quiet", "--hard", &base]);

    fixture.record(&fixture.linked, registry::Event::Released);
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(
        find(&plan, &fixture.linked).kept,
        Some(Kept::UnpushedCommits)
    );
}

#[test]
fn overlapping_registration_blocks_until_locked_removal_finishes_and_reports_missing() {
    let fixture = Fixture::new();
    fixture.record(&fixture.linked, registry::Event::Released);
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(find(&plan, &fixture.linked).decision, Decision::Remove);

    let registry_path = fixture.registry();
    let linked = fixture.linked.clone();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let mut reg_thread: Option<std::thread::JoinHandle<Result<registry::Record, String>>> = None;

    let mut under_lock = |candidate: &suds_core::reclaim::plan::Candidate| {
        if candidate.path.as_path() == linked && reg_thread.is_none() {
            let reg_path = registry_path.clone();
            let checkout = linked.clone();
            let tx = done_tx.clone();
            reg_thread = Some(std::thread::spawn(move || {
                let res = registry::register(
                    &reg_path,
                    &checkout,
                    "bosun",
                    Some("wf-overlap"),
                    Some("session overlap"),
                    300,
                );
                let _ = tx.send(());
                res
            }));
            // While reclamation holds the coordination lock, registration must
            // block and never acknowledge protection before removal finishes.
            assert!(
                done_rx
                    .recv_timeout(std::time::Duration::from_millis(150))
                    .is_err(),
                "registration acknowledged protection while reclamation held the coordination lock"
            );
        }
    };

    let mut journal = open_journal(&fixture.journal);
    let report = suds_core::reclaim::execute::apply_with_hooks(
        &mut journal,
        &plan,
        Conditions {
            authority: Authority::Person,
            observe: &mut nobody,
            registry: &mut || fixture.standings(),
            registry_path: Some(&registry_path),
            git: &Git::default(),
            now: now() + 2 * IDLE_SECONDS,
        },
        suds_core::reclaim::execute::ApplyHooks {
            before_lock: None,
            under_lock_before_remove: Some(&mut under_lock),
            before_removal: None,
        },
    )
    .unwrap();
    assert_eq!(report.status, RunStatus::Complete);
    assert!(!fixture.linked.exists());

    // Once removal releases the lock, registration unblocks and sees the
    // checkout no longer exists.
    let reg_result = reg_thread.expect("hook ran").join().unwrap();
    let err = reg_result.unwrap_err();
    assert!(err.contains("no longer exists"), "{err}");
}

/// The reasons that `plan` lists for the candidate at `path`, each with a
/// fact of the candidate's evidence.
fn listed_reasons(plan: &ReclaimPlan, path: &Path) -> Vec<Kept> {
    let candidate = find(plan, path);
    let listed = candidate
        .reasons
        .as_ref()
        .expect("a plan of every reason lists them");
    for reason in listed {
        assert!(
            candidate.evidence.contains(&reason.fact),
            "{reason:?} names no fact of {:?}",
            candidate.evidence
        );
    }
    listed.iter().map(|listed| listed.reason).collect()
}

/// Asserts that a plan of the first reason keeps the candidate at `path` for
/// the first reason that `every` lists, and lists none.
fn first_reason_agrees(first: &ReclaimPlan, every: &ReclaimPlan, path: &Path) {
    let (first, every) = (find(first, path), find(every, path));
    assert_eq!(first.decision, every.decision);
    assert_eq!(first.kept, every.kept);
    assert_eq!(first.reasons, None);
    let listed = every.reasons.as_ref().unwrap();
    assert_eq!(listed.first().map(|listed| listed.reason), every.kept);
    // The executor refuses with the last fact of a judgment of the first reason.
    if let Some(first_listed) = listed.first() {
        assert_eq!(first.evidence.last(), Some(&first_listed.fact));
    }
}

/// No release followed the checkout's registration, so a claim alone keeps
/// its build state, and the plan names that reason alone.
#[test]
fn a_plan_names_a_claim_that_alone_keeps_build_state() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.registry()).unwrap();
    let at = now() + 2 * IDLE_SECONDS;
    let every = fixture.plan_every(&nobody(), at);
    let target = fixture.linked.join("target");
    assert_eq!(listed_reasons(&every, &target), [Kept::Claimed]);
    let first = fixture.plan_with_scope(&nobody(), CheckoutScope::Released, at);
    first_reason_agrees(&first, &every, &target);
    // The main checkout's build output has no claim and nothing else keeps it.
    assert_eq!(listed_reasons(&every, &fixture.repo.join("target")), []);
}

/// A process works in a claimed checkout, so the claim and the process both
/// keep its build state.
#[test]
fn a_plan_names_a_claim_and_a_running_process() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.registry()).unwrap();
    let busy = Ok(Liveness::of(vec![fixture.linked.join("src")]));
    let at = now() + 2 * IDLE_SECONDS;
    let every = fixture.plan_every(&busy, at);
    let target = fixture.linked.join("target");
    assert_eq!(
        listed_reasons(&every, &target),
        [Kept::InUse, Kept::Claimed]
    );
    let first = fixture.plan_with_scope(&busy, CheckoutScope::Released, at);
    first_reason_agrees(&first, &every, &target);
}

/// A build in a claimed checkout changed its output within the idle time, so
/// the claim and the recent change both keep the output.
#[test]
fn a_plan_names_a_claim_and_a_recent_change() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.registry()).unwrap();
    let at = now();
    let every = fixture.plan_every(&nobody(), at);
    let target = fixture.linked.join("target");
    assert_eq!(
        listed_reasons(&every, &target),
        [Kept::Claimed, Kept::RecentlyModified]
    );
    let first = fixture.plan_with_scope(&nobody(), CheckoutScope::Released, at);
    first_reason_agrees(&first, &every, &target);
}

/// A candidate that no reason keeps lists none, and the plan of every reason
/// removes exactly what the plan of the first reason removes.
#[test]
fn a_plan_of_every_reason_removes_what_a_plan_of_the_first_removes() {
    let fixture = Fixture::new();
    let at = now() + 2 * IDLE_SECONDS;
    let every = fixture.plan_every(&nobody(), at);
    let first = fixture.plan_with_scope(&nobody(), CheckoutScope::Released, at);
    assert_eq!(every.candidates.len(), first.candidates.len());
    for candidate in &every.candidates {
        assert_eq!(candidate.decision, Decision::Remove);
        assert_eq!(candidate.reasons.as_deref(), Some(&[][..]));
        first_reason_agrees(&first, &every, candidate.path.as_path());
    }
}

/// A process works in the checkout and the system hides another, so both keep
/// its build state, and ending the visible process would not free it.
#[test]
fn a_plan_names_a_hidden_process_beside_a_working_one() {
    let fixture = Fixture::new();
    let busy = Ok(Liveness::of(vec![fixture.linked.join("src")])
        .with_unreadable(vec!["4242 (cargo)".to_owned()]));
    let at = now() + 2 * IDLE_SECONDS;
    let every = fixture.plan_every(&busy, at);
    let target = fixture.linked.join("target");
    assert_eq!(
        listed_reasons(&every, &target),
        [Kept::InUse, Kept::Unverified]
    );
    let first = fixture.plan_with_scope(&busy, CheckoutScope::Released, at);
    first_reason_agrees(&first, &every, &target);
}

/// A client registered the main checkout, and no release ended the claim on
/// the linked checkout beneath it, so both keep the linked checkout's build
/// state. Ending the registration above leaves the linked checkout's claim.
#[test]
fn a_plan_names_a_checkout_claim_beside_a_registration_above_it() {
    use registry::Event::Registered;
    let fixture = Fixture::new();
    let path = fixture.registry();
    fs::remove_file(&path).unwrap();
    registry::append(&path, &fixture.repo, "bosun", Some("wf-1"), Registered, 0).unwrap();
    let at = now() + 2 * IDLE_SECONDS;
    let every = fixture.plan_every(&nobody(), at);
    let target = fixture.linked.join("target");
    assert_eq!(
        listed_reasons(&every, &target),
        [Kept::Registered, Kept::Claimed]
    );
    let first = fixture.plan_with_scope(&nobody(), CheckoutScope::Released, at);
    first_reason_agrees(&first, &every, &target);
    // The registration of the main checkout names its own claim alone.
    assert_eq!(
        listed_reasons(&every, &fixture.repo.join("target")),
        [Kept::Registered]
    );
}

/// A landed checkout's tracked file changed within the idle time. The recent
/// change keeps the checkout, and the plan then runs no walk of its tree by
/// Git, as a plan of the first reason runs none.
#[test]
fn a_plan_walks_no_landed_checkout_past_a_recent_change() {
    let fixture = Fixture::new();
    fixture.release_landed();
    write(&fixture.linked.join("src/lib.rs"), "pub fn g() {}");
    let at = now();
    let every = fixture.plan_judged(&nobody(), CheckoutScope::Landed, at, true);
    assert_eq!(
        listed_reasons(&every, &fixture.linked),
        [Kept::RecentlyModified]
    );
    let candidate = find(&every, &fixture.linked);
    assert!(
        !candidate
            .evidence
            .iter()
            .any(|fact| fact.starts_with("Git reports")),
        "{:?}",
        candidate.evidence
    );
    let first = fixture.plan_with_scope(&nobody(), CheckoutScope::Landed, at);
    first_reason_agrees(&first, &every, &fixture.linked);
}

/// Build output holds a directory that Suds cannot read, so Git's walk of the
/// output runs over entries that Suds could not read, and the plan states no
/// fact of that walk.
#[test]
fn a_plan_runs_no_walk_of_git_over_an_unread_entry() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let fixture = Fixture::new();
    let locked = fixture.linked.join("target/locked");
    fs::create_dir(&locked).unwrap();
    write(&locked.join("notes.txt"), "notes");
    // The superuser reads every directory, so the test holds only for an
    // ordinary user.
    if fs::symlink_metadata(&locked).unwrap().uid() == 0 {
        return;
    }
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let at = now() + 2 * IDLE_SECONDS;
    let every = fixture.plan_every(&nobody(), at);
    let first = fixture.plan_with_scope(&nobody(), CheckoutScope::Released, at);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    let target = fixture.linked.join("target");
    assert_eq!(listed_reasons(&every, &target), [Kept::Unverified]);
    let candidate = find(&every, &target);
    assert!(
        !candidate
            .evidence
            .iter()
            .any(|fact| fact.starts_with("Git ")),
        "{:?}",
        candidate.evidence
    );
    first_reason_agrees(&first, &every, &target);
}

/// A plan of every reason calls Git at the points where a plan of the first
/// reason calls it. Both plans launch Git equally often in each case of the
/// task.
#[test]
fn a_plan_of_every_reason_launches_git_as_a_plan_of_the_first_does() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.registry()).unwrap();
    let later = now() + 2 * IDLE_SECONDS;
    let working = || Ok(Liveness::of(vec![fixture.linked.join("src")]));
    let hiding = || {
        Ok(Liveness::of(vec![fixture.linked.join("src")])
            .with_unreadable(vec!["4242 (cargo)".to_owned()]))
    };
    let cases: [(&str, Result<Liveness, String>, i64); 4] = [
        ("a claim alone", nobody(), later),
        ("a claim and a process", working(), later),
        ("a claim and a recent change", nobody(), now()),
        ("a hidden process beside a working one", hiding(), later),
    ];
    for (case, liveness, at) in cases {
        for scope in [CheckoutScope::Released, CheckoutScope::AllLinked] {
            let (_, first) = fixture.plan_counted(&liveness, scope, at, false);
            let (_, every) = fixture.plan_counted(&liveness, scope, at, true);
            assert_eq!(every, first, "{case} in {scope:?}");
        }
    }
}

/// A pass in progress in `mode`, which completed `completed_checkouts`.
fn pass(
    mode: suds_core::state::MaintainCursorMode,
    roots: Vec<PathBuf>,
    completed_checkouts: Vec<PathBuf>,
) -> suds_core::state::MaintainCursor {
    suds_core::state::MaintainCursor {
        schema: suds_core::state::MAINTAIN_CURSOR_SCHEMA.to_owned(),
        mode,
        roots,
        completed_checkouts,
        pending_checkouts: Vec::new(),
        completed_stores: Vec::new(),
        discovered_machine_paths: Vec::new(),
        accumulated_usage_bytes: 1,
        workspaces_counted: true,
        had_errors: false,
        measurement_invalidated: false,
        dedup: suds_core::state::CursorDedup::default(),
        updated_at: "2096-10-02T07:06:40Z".to_owned(),
        store_measures: Vec::new(),
    }
}

impl Fixture {
    fn state(&self) -> Directories {
        let state = self.journal.with_file_name("state");
        Directories {
            state: state.clone(),
            config: state,
        }
    }

    fn write_pass(&self, cursor: &suds_core::state::MaintainCursor) {
        let path = self.state().maintain_cursor(cursor.mode);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        suds_core::state::write_maintain_cursor(&path, cursor).unwrap();
    }

    fn pass_is_stale(&self, mode: suds_core::state::MaintainCursorMode) -> bool {
        suds_core::state::read_maintain_cursor(&self.state().maintain_cursor(mode))
            .unwrap()
            .measurement_invalidated
    }
}

/// A person's removal changes what each pass in progress counted in the checkout, so the observation's pass and
/// the reclaiming pass both take the stale mark. The observation names the checkout through a link, which still
/// counts.
#[test]
fn a_persons_removal_marks_each_pass_that_completed_its_checkout() {
    use suds_core::state::MaintainCursorMode::{Observe, Reclaim};
    let fixture = Fixture::new();
    let alias = fixture.journal.with_file_name("alias");
    std::os::unix::fs::symlink(&fixture.workspace, &alias).unwrap();
    let roots = vec![fixture.workspace.clone()];
    fixture.write_pass(&pass(Observe, roots.clone(), vec![alias.join("repo")]));
    fixture.write_pass(&pass(Reclaim, roots, vec![fixture.linked.clone()]));
    let report = fixture.apply(&fixture.plan_derived());
    assert_eq!(report.status, RunStatus::Complete);
    assert!(!fixture.repo.join("target").exists());
    assert!(fixture.pass_is_stale(Observe));
    assert!(fixture.pass_is_stale(Reclaim));
}

/// A pass that completed no checkout of the plan counted none of its build state, so it keeps its measure.
#[test]
fn a_persons_removal_leaves_a_pass_that_counted_no_checkout_of_it() {
    use suds_core::state::MaintainCursorMode::Observe;
    let fixture = Fixture::new();
    let elsewhere = fixture.journal.with_file_name("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fixture.write_pass(&pass(
        Observe,
        vec![fixture.workspace.clone()],
        vec![elsewhere],
    ));
    let report = fixture.apply(&fixture.plan_derived());
    assert_eq!(report.status, RunStatus::Complete);
    assert!(!fixture.pass_is_stale(Observe));
}

/// An observation that Suds cannot read may hold a pass that counted the checkout, so a person's removal refuses each
/// candidate.
#[test]
fn a_persons_removal_refuses_each_candidate_while_the_observation_cannot_be_read() {
    use suds_core::state::MaintainCursorMode::Observe;
    let fixture = Fixture::new();
    let path = fixture.state().maintain_cursor(Observe);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(fixture.journal.with_file_name("elsewhere.json"), &path).unwrap();
    let report = fixture.apply(&fixture.plan_derived());
    assert!(report.removals.iter().all(|removal| !removal.removed));
    assert!(fixture.repo.join("target").exists());
    assert!(fixture.linked.join("target").exists());
}

/// A termination signal while the gate marks the passes holds a person's removal, though a person's reclaim sets no
/// budget. The signal's flag is process-wide and would stop every other test's removals, so the scenario runs alone
/// in a process of its own.
#[test]
fn a_termination_signal_during_the_gate_holds_a_persons_removal() {
    support::run_alone("a_termination_signal_during_the_gate_alone");
}

#[test]
#[ignore = "it raises the process-wide flag of a termination signal, so only a process of its own runs it"]
fn a_termination_signal_during_the_gate_alone() {
    if std::env::var_os(support::ALONE).is_none() {
        return;
    }
    let fixture = Fixture::new();
    let plan = fixture.plan_derived();
    let mut gate = |_: &Candidate| {
        suds_core::helper::request_global_cancel();
        Ok(())
    };
    let report = apply_hooked(
        &fixture,
        &plan,
        suds_core::reclaim::execute::ApplyHooks {
            before_lock: None,
            under_lock_before_remove: None,
            before_removal: Some(&mut gate),
        },
    );
    let first = &report.removals[0];
    assert!(!first.removed, "{first:?}");
    assert_eq!(
        first.refusal.as_deref(),
        Some("stopped by a termination signal")
    );
    assert!(first.path.as_path().exists());
    assert!(report.removals.iter().all(|removal| !removal.removed));
}

/// A cancellation that ends the wait for the registry's lock is the run's stop: the run records its cause, and the
/// refused removal reads as stopped by the run, so its checkout returns to the pass for a later run.
#[test]
fn a_cancellation_during_the_lock_wait_reads_as_the_run_stop() {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use suds_core::budget::{Budget, BudgetTracker, StopCause};
    use suds_core::reclaim::execute::{ApplyHooks, ExecutionBounds, apply_with_bounds};

    let fixture = Fixture::new();
    fixture.record(&fixture.linked, registry::Event::Released);
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(find(&plan, &fixture.linked).decision, Decision::Remove);
    let tracker = BudgetTracker::new(Budget::default());
    let bounds = ExecutionBounds {
        tracker: Arc::clone(&tracker),
        lock_timeout: std::time::Duration::from_secs(2),
        max_entries_per_candidate: None,
    };
    let cancel = |_: &suds_core::reclaim::plan::Candidate| {
        tracker.cancel_flag().store(true, Ordering::Release);
    };
    let mut cancel = cancel;
    let registry_path = fixture.registry();
    let mut journal = open_journal(&fixture.journal);
    let report = apply_with_bounds(
        &mut journal,
        &plan,
        Conditions {
            authority: Authority::Person,
            observe: &mut nobody,
            registry: &mut || fixture.standings(),
            registry_path: Some(&registry_path),
            git: &Git::default(),
            now: now() + 2 * IDLE_SECONDS,
        },
        ApplyHooks {
            before_lock: Some(&mut cancel),
            under_lock_before_remove: None,
            before_removal: None,
        },
        Some(&bounds),
    )
    .unwrap();
    assert!(fixture.linked.exists());
    let removal = report
        .removals
        .iter()
        .find(|r| r.path.as_path() == fixture.linked)
        .unwrap();
    assert!(!removal.removed);
    assert!(
        removal
            .refusal
            .as_deref()
            .is_some_and(|r| r.contains("cancelled waiting for coordination lock")),
        "{removal:?}"
    );
    assert!(removal.stopped_by_run, "{removal:?}");
    assert_eq!(tracker.stop_cause(), Some(StopCause::Cancelled));
}

/// A launch that the launch limit refuses during a removal's verification refuses the removal, and the checkout
/// returns to no pass: the limit is no stop of the run, so the run records no stop cause.
#[test]
fn a_launch_limit_refusal_in_verification_leaves_the_checkout_in_place() {
    use std::sync::Arc;
    use suds_core::budget::{Budget, BudgetTracker};
    use suds_core::helper::{HelperPolicy, HelperRunner};
    use suds_core::reclaim::execute::{ApplyHooks, ExecutionBounds, apply_with_bounds};

    let fixture = Fixture::new();
    fixture.record(&fixture.linked, registry::Event::Released);
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(find(&plan, &fixture.linked).decision, Decision::Remove);
    let tracker = BudgetTracker::new(Budget::default());
    let bounds = ExecutionBounds {
        tracker: Arc::clone(&tracker),
        lock_timeout: std::time::Duration::from_secs(2),
        max_entries_per_candidate: None,
    };
    let limited = Git::default().with_runner(HelperRunner::new(HelperPolicy {
        max_launches: Some(0),
        tracker: Some(Arc::clone(&tracker)),
        ..HelperPolicy::default()
    }));
    let registry_path = fixture.registry();
    let mut journal = open_journal(&fixture.journal);
    let report = apply_with_bounds(
        &mut journal,
        &plan,
        Conditions {
            authority: Authority::Person,
            observe: &mut nobody,
            registry: &mut || fixture.standings(),
            registry_path: Some(&registry_path),
            git: &limited,
            now: now() + 2 * IDLE_SECONDS,
        },
        ApplyHooks::default(),
        Some(&bounds),
    )
    .unwrap();
    assert!(fixture.linked.exists());
    let removal = report
        .removals
        .iter()
        .find(|r| r.path.as_path() == fixture.linked)
        .unwrap();
    assert!(!removal.removed);
    assert!(
        removal
            .refusal
            .as_deref()
            .is_some_and(|r| r.contains("launch limit of 0 reached")),
        "{removal:?}"
    );
    assert!(!removal.stopped_by_run, "{removal:?}");
    assert_eq!(tracker.stop_cause(), None);
}

/// A termination signal that ends the wait for the registry's lock is the run's stop, though the run's own flag stays
/// clear: the executor reads the cause from the lock's outcome, not from its flag.
#[test]
fn a_termination_signal_during_the_lock_wait_reads_as_the_run_stop() {
    support::run_alone("a_termination_signal_during_the_lock_wait_alone");
}

#[test]
#[ignore = "it raises the process-wide flag of a termination signal, so only a process of its own runs it"]
fn a_termination_signal_during_the_lock_wait_alone() {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use suds_core::budget::{Budget, BudgetTracker, StopCause};
    use suds_core::reclaim::execute::{ApplyHooks, ExecutionBounds, apply_with_bounds};

    if std::env::var_os(support::ALONE).is_none() {
        return;
    }
    let fixture = Fixture::new();
    fixture.record(&fixture.linked, registry::Event::Released);
    let plan = fixture.plan(&nobody(), false);
    assert_eq!(find(&plan, &fixture.linked).decision, Decision::Remove);
    let tracker = BudgetTracker::new(Budget::default());
    let bounds = ExecutionBounds {
        tracker: Arc::clone(&tracker),
        lock_timeout: std::time::Duration::from_secs(2),
        max_entries_per_candidate: None,
    };
    let mut signal = |_: &suds_core::reclaim::plan::Candidate| {
        suds_core::helper::request_global_cancel();
    };
    let registry_path = fixture.registry();
    let mut journal = open_journal(&fixture.journal);
    let report = apply_with_bounds(
        &mut journal,
        &plan,
        Conditions {
            authority: Authority::Person,
            observe: &mut nobody,
            registry: &mut || fixture.standings(),
            registry_path: Some(&registry_path),
            git: &Git::default(),
            now: now() + 2 * IDLE_SECONDS,
        },
        ApplyHooks {
            before_lock: Some(&mut signal),
            under_lock_before_remove: None,
            before_removal: None,
        },
        Some(&bounds),
    )
    .unwrap();
    assert!(!tracker.cancel_flag().load(Ordering::Acquire));
    assert!(fixture.linked.exists());
    let removal = report
        .removals
        .iter()
        .find(|r| r.path.as_path() == fixture.linked)
        .unwrap();
    assert!(
        removal
            .refusal
            .as_deref()
            .is_some_and(|r| r.contains("cancelled waiting for coordination lock")),
        "{removal:?}"
    );
    assert!(removal.stopped_by_run, "{removal:?}");
    assert_eq!(tracker.stop_cause(), Some(StopCause::Cancelled));
}
