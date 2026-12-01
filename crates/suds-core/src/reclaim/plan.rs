//! The `suds.reclaim/v1` plan and its planner.
//!
//! Planning reads a development inspection, the processes' working
//! directories, and Git's own account of each checkout. It changes nothing.
//! Each candidate carries its decision and the evidence for it, so a person
//! or a journal reader can see why Suds removed or kept each directory.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::development::{
    self, Checkout, CheckoutKind, DevelopmentScan, Ecosystem, StoreClass, Survey,
};
use crate::inspection::EntryRevision;
use crate::model::Measure;
use crate::organize::native::NativePath;
use crate::organize::plan::new_id;
use crate::reclaim::accounted;
use crate::reclaim::git::Git;
use crate::reclaim::liveness::Liveness;
use crate::registry::{self, Claim, Reading, Standings};
use crate::timestamp;

/// The schema tag of every reclaim plan.
pub const RECLAIM_SCHEMA: &str = "suds.reclaim/v1";

/// What a caller allows a plan to remove.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// The time for which a directory must have stood unchanged. A recent
    /// change suggests a build in progress, so it protects the directory. No
    /// age ever causes a removal.
    pub idle_seconds: u64,
    /// Which linked checkouts the plan considers alongside derived state.
    pub checkouts: CheckoutScope,
    /// Whether a removal may proceed while the system hides the working
    /// directory of one of this user's processes.
    pub tolerate_unreadable_processes: bool,
    /// Whether the plan runs every check of a kept candidate and names each
    /// reason that holds. A person reads such a plan to tell build state that
    /// only a claim keeps from build state in use. A further check can launch
    /// Git, so a plan within a budget of launches stops at the first reason.
    pub every_reason: bool,
}

/// Which linked checkouts a reclaim plan can include.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutScope {
    /// Consider derived state only.
    DerivedOnly,
    /// Also consider linked checkouts their clients have released.
    Released,
    /// Also consider every linked checkout.
    AllLinked,
    /// Consider linked checkouts under the owner's standing approval.
    Landed,
}

/// A plan to reclaim development storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReclaimPlan {
    pub schema: String,
    pub id: String,
    /// The time at which Suds built the plan, in RFC 3339 form and UTC.
    pub created_at: String,
    pub idle_seconds: u64,
    /// A plan that an earlier release recorded names no value, and it
    /// tolerated no such process.
    #[serde(default)]
    pub tolerate_unreadable_processes: bool,
    pub candidates: Vec<Candidate>,
}

impl ReclaimPlan {
    /// The allocated bytes of the candidates that the plan removes.
    pub fn removable_bytes(&self) -> u64 {
        self.candidates
            .iter()
            .filter(|candidate| candidate.decision == Decision::Remove)
            .map(|candidate| candidate.allocated_bytes)
            .sum()
    }
}

/// One directory that the plan considered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub path: NativePath,
    pub subject: Subject,
    /// The checkout that owns the build state, or the checkout itself.
    pub checkout: NativePath,
    /// For a linked checkout, the main checkout that holds its repository.
    pub repository: Option<NativePath>,
    /// The directory's revision at planning.
    pub expected: EntryRevision,
    /// The revision of the owning checkout's `.git` entry at planning. A plan
    /// of an earlier release names none, and a run removes nothing of it.
    #[serde(default)]
    pub owner: Option<EntryRevision>,
    /// The head of a linked checkout at planning.
    #[serde(default)]
    pub head: Option<String>,
    /// The claims at planning that name the owning checkout, a checkout above
    /// it, or a path that the candidate contains. A plan of an earlier
    /// release or of an unread registry names none, and a run then
    /// removes no linked checkout and none of its build state.
    #[serde(default)]
    pub claims: Option<Vec<Claim>>,
    pub allocated_bytes: u64,
    pub logical_bytes: u64,
    pub decision: Decision,
    /// The reason for a kept candidate, in a form that automation matches.
    /// It is the first reason that the plan found.
    pub kept: Option<Kept>,
    /// Each reason that keeps the candidate, in the order that the plan
    /// found them, when the plan ran every check. A plan that stopped at the
    /// first reason, such as a plan of maintenance or of an earlier release,
    /// names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasons: Option<Vec<KeptReason>>,
    /// Each fact that supports the decision.
    pub evidence: Vec<String>,
}

/// One reason that keeps a candidate, and the evidence line that establishes the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptReason {
    pub reason: Kept,
    /// The line of the candidate's evidence that establishes the reason.
    pub fact: String,
}

/// The reasons that keep one candidate, as its judgment finds them. A
/// judgment of the first reason stops at it, and the executor and
/// maintenance judge so. A judgment of every reason runs each check whose
/// facts it can read.
pub(crate) struct Reasons {
    every: bool,
    found: Vec<KeptReason>,
    /// Whether a survey of the candidate found a mount point, an entry that it could not read, or another user's
    /// directory. A walk of the tree by Git then crosses what the survey skipped or reads what Suds could not.
    unwalkable: bool,
}

impl Reasons {
    pub(crate) fn new(every: bool) -> Self {
        Reasons {
            every,
            found: Vec::new(),
            unwalkable: false,
        }
    }

    /// Whether the judgment needs no further check: it holds a reason, and
    /// it judges the first reason alone.
    pub(crate) fn settled(&self) -> bool {
        !self.every && !self.found.is_empty()
    }

    /// Runs `check` unless the judgment holds its answer already. A check
    /// that keeps the candidate pushes the fact of its reason last.
    fn check(
        &mut self,
        evidence: &mut Vec<String>,
        check: impl FnOnce(&mut Vec<String>) -> Option<Kept>,
    ) {
        if self.settled() {
            return;
        }
        let reason = check(evidence);
        self.note(reason, evidence);
    }

    /// Runs `check`, which walks the candidate's tree through Git, unless the judgment holds its answer already or a
    /// survey found a condition that such a walk must not cross.
    fn check_walk(
        &mut self,
        evidence: &mut Vec<String>,
        check: impl FnOnce(&mut Vec<String>) -> Option<Kept>,
    ) {
        if self.unwalkable {
            return;
        }
        self.check(evidence, check);
    }

    /// Records `reason`, whose fact is the last line of `evidence`. Two
    /// checks can find one reason, and the list names it once.
    fn note(&mut self, reason: Option<Kept>, evidence: &[String]) {
        let Some(reason) = reason else {
            return;
        };
        self.note_fact(reason, evidence.last().cloned().unwrap_or_default());
    }

    /// Records `reason` with `fact`, for a fact that an earlier line of the
    /// evidence states.
    fn note_fact(&mut self, reason: Kept, fact: String) {
        if self.found.iter().any(|found| found.reason == reason) {
            return;
        }
        self.found.push(KeptReason { reason, fact });
    }

    /// The first reason found, which decides that the candidate stays.
    pub(crate) fn first(&self) -> Option<Kept> {
        self.found.first().map(|found| found.reason)
    }

    /// Every reason found, when the judgment ran every check.
    fn listed(self) -> Option<Vec<KeptReason>> {
        self.every.then_some(self.found)
    }
}

impl Candidate {
    /// The line of each claim, as a person reads it before an approval.
    pub fn claim_lines(&self) -> Vec<String> {
        match &self.claims {
            None => vec!["the claims are unknown".to_owned()],
            Some(claims) if claims.is_empty() => vec!["no client states a claim".to_owned()],
            Some(claims) => claims
                .iter()
                .map(|claim| {
                    let own = claim.checkout == self.checkout;
                    claim.line(self.owner.as_ref().filter(|_| own))
                })
                .collect(),
        }
    }
}

/// The class of a candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Subject {
    BuildState {
        ecosystem: Ecosystem,
    },
    LinkedCheckout,
    /// A toolchain that a checkout fetched into its own tree as a
    /// repository, such as a vcpkg checkout. The checkout's build fetches
    /// it again.
    FetchedToolchain {
        ecosystem: Ecosystem,
    },
}

impl Subject {
    pub fn label(self) -> &'static str {
        match self {
            Subject::BuildState { ecosystem } => ecosystem.label(),
            Subject::LinkedCheckout => "checkout",
            Subject::FetchedToolchain { .. } => "toolchain",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Remove,
    Keep,
}

/// The reason that a plan keeps a candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kept {
    /// A process works in the checkout.
    InUse,
    /// An entry changed within the plan's idle time.
    RecentlyModified,
    /// The checkout holds a changed, staged, or untracked file.
    UncommittedChanges,
    /// The checkout's head holds a commit that no remote holds.
    UnpushedCommits,
    /// The checkout's head differs from the commit its client released.
    LandedHeadChanged,
    /// No client release reports the checkout's head as landed.
    NoLandedRelease,
    /// An entry is outside the landed Git tree and the proven build state.
    UnaccountedContent,
    /// Git tracks a file in the build state, or would track one.
    TrackedFiles,
    /// A checkout lies beneath the directory.
    HoldsCheckout,
    /// A mount point lies beneath the directory.
    HoldsMountPoint,
    /// A client registered the checkout and has not released it.
    Registered,
    /// No release states that each claim on the linked checkout ended.
    Claimed,
    /// Suds could not establish a fact that a removal needs.
    Unverified,
    /// Another user owns a directory in it, so the user who runs Suds
    /// cannot remove it.
    OwnedByAnotherUser,
}

/// What the machine reports at planning: the processes' working
/// directories, or the reason that Suds could not read them, and the
/// registry's standing of each checkout.
pub struct Observed<'a> {
    pub liveness: &'a Result<Liveness, String>,
    pub registry: &'a Reading,
}

labels!(Kept {
    InUse => "in_use",
    RecentlyModified => "recently_modified",
    UncommittedChanges => "uncommitted_changes",
    UnpushedCommits => "unpushed_commits",
    LandedHeadChanged => "landed_head_changed",
    NoLandedRelease => "no_landed_release",
    UnaccountedContent => "unaccounted_content",
    TrackedFiles => "tracked_files",
    HoldsCheckout => "holds_checkout",
    HoldsMountPoint => "holds_mount_point",
    Registered => "registered",
    Claimed => "claimed",
    OwnedByAnotherUser => "owned_by_another_user",
    Unverified => "unverified",
});

/// Plans reclamation from `scan` within the policy's scope. A failure to
/// read the processes' working directories keeps every candidate. Released
/// checkouts and their build state take priority within that scope.
pub fn plan_reclaim(
    scan: &DevelopmentScan,
    observed: &Observed<'_>,
    git: &Git,
    policy: Policy,
    now: i64,
) -> ReclaimPlan {
    let judge = Judge {
        liveness: observed.liveness,
        registry: observed.registry,
        git,
        idle_since: idle_since(now, policy.idle_seconds),
        tolerate_unreadable_processes: policy.tolerate_unreadable_processes,
        every_reason: policy.every_reason,
    };
    let released = |checkout: &Checkout| {
        observed.registry.as_ref().is_ok_and(|standings| {
            standings
                .get(&checkout.path)
                .is_some_and(|standing| standing.event == registry::Event::Released)
        })
    };
    let mut ordered: Vec<&Checkout> = scan.checkouts.iter().collect();
    ordered.sort_by_key(|checkout| !released(checkout));
    let mut candidates = Vec::new();
    // Two routes of an inspection can reach one checkout, and a plan names
    // each directory once.
    let mut named = HashSet::new();
    for checkout in ordered {
        for build in &checkout.build_state {
            if !named.insert(build.path.clone()) {
                continue;
            }
            let subject = Subject::BuildState {
                ecosystem: build.ecosystem,
            };
            let (reasons, evidence) = judge.build_state(
                &checkout.path,
                &build.path,
                build.ecosystem,
                &build.measure,
                &build.survey,
                &build.repositories,
            );
            candidates.extend(candidate(
                &judge,
                &build.path,
                subject,
                checkout,
                &build.measure,
                reasons,
                evidence,
            ));
        }
        let linked = checkout.kind == CheckoutKind::Linked
            && match policy.checkouts {
                CheckoutScope::DerivedOnly => false,
                CheckoutScope::Released => released(checkout),
                CheckoutScope::AllLinked | CheckoutScope::Landed => true,
            };
        if linked && named.insert(checkout.path.clone()) {
            let mut reasons = judge.reasons();
            let mut evidence = Vec::new();
            if policy.checkouts == CheckoutScope::Landed {
                judge.landed_checkout(
                    &checkout.path,
                    checkout.repository.as_deref(),
                    &mut reasons,
                    &mut evidence,
                );
            } else {
                judge_linked(&judge, checkout, scan, &mut reasons, &mut evidence);
            }
            let subject = Subject::LinkedCheckout;
            candidates.extend(candidate(
                &judge,
                &checkout.path,
                subject,
                checkout,
                &checkout.own,
                reasons,
                evidence,
            ));
        }
    }
    for store in &scan.stores {
        let owner = store.owner.as_ref().and_then(|owner| {
            scan.checkouts
                .iter()
                .find(|checkout| checkout.path == *owner)
        });
        let Some(owner) = owner else {
            continue;
        };
        if store.class != StoreClass::Toolchain || !named.insert(store.path.clone()) {
            continue;
        }
        let subject = Subject::FetchedToolchain {
            ecosystem: store.ecosystem,
        };
        let (_, survey, repositories) = development::survey_tree(&store.path);
        let (reasons, evidence) = judge.fetched_toolchain(
            &owner.path,
            &store.path,
            store.ecosystem,
            store.measure.newest_modified.as_deref(),
            &survey,
            &repositories,
        );
        candidates.extend(candidate(
            &judge,
            &store.path,
            subject,
            owner,
            &store.measure,
            reasons,
            evidence,
        ));
    }
    ReclaimPlan {
        schema: RECLAIM_SCHEMA.to_owned(),
        id: new_id("reclaim"),
        created_at: timestamp::format_utc(now),
        idle_seconds: policy.idle_seconds,
        tolerate_unreadable_processes: policy.tolerate_unreadable_processes,
        candidates,
    }
}

/// The time before which a directory counts as idle. Timestamps in this
/// form sort in the order of their times.
pub(crate) fn idle_since(now: i64, idle_seconds: u64) -> String {
    let idle = i64::try_from(idle_seconds).unwrap_or(i64::MAX);
    timestamp::format_utc(now.saturating_sub(idle))
}

/// Judges a linked checkout of an inspection. A checkout beneath it keeps
/// it, and the inspection's measures date its newest entry.
fn judge_linked(
    judge: &Judge<'_>,
    checkout: &Checkout,
    scan: &DevelopmentScan,
    reasons: &mut Reasons,
    evidence: &mut Vec<String>,
) {
    let nested = scan
        .checkouts
        .iter()
        .find(|other| other.path != checkout.path && other.path.starts_with(&checkout.path));
    reasons.check(evidence, |evidence| {
        let nested = nested?;
        evidence.push(format!(
            "the checkout {} lies beneath it",
            nested.path.display()
        ));
        Some(Kept::HoldsCheckout)
    });
    if reasons.settled() {
        return;
    }
    let newest = checkout
        .build_state
        .iter()
        .map(|build| &build.measure)
        .chain([&checkout.own])
        .filter_map(|measure| measure.newest_modified.as_deref())
        .max();
    // Git removes a checkout with everything that it ignores, so each
    // repository inside its build state must hold nothing of its own.
    let repositories: Vec<PathBuf> = checkout
        .build_state
        .iter()
        .flat_map(|build| build.repositories.iter().cloned())
        .collect();
    judge.checkout(
        &checkout.path,
        newest,
        &Survey::default(),
        &repositories,
        reasons,
        evidence,
    );
    judge.unaccounted(&checkout.path, reasons, evidence);
}

/// Keeps a checkout whose tree Git reports as changed, from Git's answer
/// `clean` to whether the tree holds no changed, staged, or untracked file.
fn changes(clean: Result<bool, String>, evidence: &mut Vec<String>) -> Option<Kept> {
    match clean {
        Ok(true) => {
            evidence.push("Git reports no changed, staged, or untracked file".to_owned());
            None
        }
        Ok(false) => {
            evidence.push("Git reports a changed, staged, or untracked file".to_owned());
            Some(Kept::UncommittedChanges)
        }
        Err(reason) => {
            evidence.push(reason);
            Some(Kept::Unverified)
        }
    }
}

/// Records each condition that the survey of a checkout found, with its fact,
/// until the judgment settles.
fn note_problems(
    problems: Vec<accounted::Problem>,
    reasons: &mut Reasons,
    evidence: &mut Vec<String>,
) {
    let unwalkable = problems.iter().any(|(kept, _)| {
        matches!(
            kept,
            Kept::HoldsMountPoint | Kept::OwnedByAnotherUser | Kept::Unverified
        )
    });
    reasons.unwalkable |= unwalkable;
    for (kept, fact) in problems {
        if reasons.settled() {
            return;
        }
        evidence.push(fact);
        reasons.note(Some(kept), evidence);
    }
}

/// The facts that every judgment shares. The planner and the executor judge
/// through the same functions, so a removal holds to the plan's own rules.
pub(crate) struct Judge<'a> {
    pub(crate) liveness: &'a Result<Liveness, String>,
    pub(crate) registry: &'a Reading,
    pub(crate) git: &'a Git,
    pub(crate) idle_since: String,
    pub(crate) tolerate_unreadable_processes: bool,
    /// Whether each judgment runs every check, as [`Policy::every_reason`]
    /// states.
    pub(crate) every_reason: bool,
}

impl Judge<'_> {
    /// The reasons of one judgment, with none found yet.
    pub(crate) fn reasons(&self) -> Reasons {
        Reasons::new(self.every_reason)
    }

    /// Judges one directory of build state from its measure and its survey.
    pub(crate) fn build_state(
        &self,
        checkout: &Path,
        path: &Path,
        ecosystem: Ecosystem,
        measure: &Measure,
        survey: &Survey,
        repositories: &[PathBuf],
    ) -> (Reasons, Vec<String>) {
        let mut reasons = self.reasons();
        let mut evidence = vec![format!(
            "the layout of {} proves that a build regenerates the directory",
            ecosystem.label()
        )];
        surveyed(survey, &mut reasons, &mut evidence);
        reasons.check(&mut evidence, |evidence| self.held_beneath(path, evidence));
        self.fetched(repositories, &mut reasons, &mut evidence);
        self.in_use_for(checkout, true, &mut reasons, &mut evidence);
        reasons.check(&mut evidence, |evidence| {
            self.recent(measure.newest_modified.as_deref(), evidence)
        });
        reasons.check_walk(&mut evidence, |evidence| {
            self.tracked(checkout, path, evidence)
        });
        (reasons, evidence)
    }

    /// Judges a toolchain that a checkout fetched into its own tree. The
    /// checkout's build fetches it again, so it leaves when no process works
    /// in the checkout, nothing in it changed within the idle time, and its
    /// repository holds only what a remote holds.
    pub(crate) fn fetched_toolchain(
        &self,
        checkout: &Path,
        path: &Path,
        ecosystem: Ecosystem,
        newest: Option<&str>,
        survey: &Survey,
        repositories: &[PathBuf],
    ) -> (Reasons, Vec<String>) {
        let mut reasons = self.reasons();
        let mut evidence = vec![format!(
            "the layout of {} proves that the checkout's build fetches the directory",
            ecosystem.label()
        )];
        // No layout proves that the toolchain fetched a repository beneath
        // it, so such a repository may hold work. Its fact precedes the
        // survey's, while the survey's reason comes first.
        let nested = repositories.first().map(|nested| {
            let fact = format!("the repository {} lies beneath it", nested.display());
            evidence.push(fact.clone());
            fact
        });
        surveyed(survey, &mut reasons, &mut evidence);
        if let Some(fact) = nested
            && !reasons.settled()
        {
            reasons.note_fact(Kept::HoldsCheckout, fact);
        }
        reasons.check(&mut evidence, |evidence| self.held_beneath(path, evidence));
        self.in_use(checkout, &mut reasons, &mut evidence);
        reasons.check(&mut evidence, |evidence| self.recent(newest, evidence));
        self.fetched(&[path.to_path_buf()], &mut reasons, &mut evidence);
        reasons.check_walk(&mut evidence, |evidence| {
            self.tracked(checkout, path, evidence)
        });
        (reasons, evidence)
    }

    /// Judges a linked checkout: no process works in it, nothing in it
    /// changed within the idle time, and Git finds its tree clean and its
    /// head on a remote.
    pub(crate) fn checkout(
        &self,
        path: &Path,
        newest: Option<&str>,
        survey: &Survey,
        repositories: &[PathBuf],
        reasons: &mut Reasons,
        evidence: &mut Vec<String>,
    ) {
        surveyed(survey, reasons, evidence);
        reasons.check(evidence, |evidence| self.held_beneath(path, evidence));
        self.in_use(path, reasons, evidence);
        reasons.check(evidence, |evidence| self.recent(newest, evidence));
        self.fetched(repositories, reasons, evidence);
        reasons.check_walk(evidence, |evidence| self.uncommitted(path, evidence));
        self.unpushed(path, reasons, evidence);
    }

    /// Judges a linked checkout under standing approval. Each check from the
    /// client's landed release to the survey reads a fact that the check
    /// before it established, so that sequence stops at its first reason.
    pub(super) fn landed_checkout(
        &self,
        path: &Path,
        repository: Option<&Path>,
        reasons: &mut Reasons,
        evidence: &mut Vec<String>,
    ) {
        reasons.check(evidence, |evidence| self.held_beneath(path, evidence));
        self.in_use(path, reasons, evidence);
        self.landed_release(path, repository, reasons, evidence);
    }

    /// The checks of a landed checkout that follow from the client's
    /// release of it. The survey's own conditions, the recency of its
    /// entries, and Git's report of changes answer apart.
    fn landed_release(
        &self,
        path: &Path,
        repository: Option<&Path>,
        reasons: &mut Reasons,
        evidence: &mut Vec<String>,
    ) {
        // A registry that Suds could not read states no release, and the
        // check of the checkout's use recorded that already.
        if reasons.settled() || self.registry.is_err() {
            return;
        }
        let commit = self.landed(path);
        if commit.is_none() {
            evidence.push(format!("no client reported {} as landed", path.display()));
            reasons.note(Some(Kept::NoLandedRelease), evidence);
            if reasons.settled() {
                return;
            }
        }
        if repository.is_none()
            || development::linked_repository(path, &path.join(".git")).as_deref() != repository
        {
            evidence.push(format!(
                "{} is no longer a linked checkout of the repository in the plan",
                path.display()
            ));
            reasons.note(Some(Kept::Unverified), evidence);
            return;
        }
        if let Some(commit) = commit {
            self.landed_contents(path, commit, reasons, evidence);
        }
        // Git's report of changes needs only the checkout's identity. It answers beside a missing release, and beside
        // each failed check of the head, the remote, or the survey.
        reasons.check_walk(evidence, |evidence| self.clean_for_removal(path, evidence));
    }

    /// The checks of a landed checkout's head and contents. Each one reads a
    /// fact that the check before it established, so they stop at the first
    /// reason, and a survey that succeeds dates the checkout's newest entry.
    fn landed_contents(
        &self,
        path: &Path,
        commit: &str,
        reasons: &mut Reasons,
        evidence: &mut Vec<String>,
    ) {
        let head = match self.git.head(path) {
            Ok(head) => head,
            Err(reason) => {
                evidence.push(reason);
                reasons.note(Some(Kept::Unverified), evidence);
                return;
            }
        };
        if head != commit {
            evidence.push(format!(
                "the head is {head}, but the client released {commit}"
            ));
            reasons.note(Some(Kept::LandedHeadChanged), evidence);
            return;
        }
        if !self.record_tracking_ref(path, commit, evidence) {
            reasons.note(Some(Kept::Unverified), evidence);
            return;
        }
        let contents = match accounted::survey(self.git, path, commit) {
            Ok(contents) => contents,
            Err(problems) => {
                note_problems(problems, reasons, evidence);
                return;
            }
        };
        evidence.push("the landed tree and proven build state account for the checkout".to_owned());
        reasons.check(evidence, |evidence| {
            self.recent(contents.measure.newest_modified.as_deref(), evidence)
        });
    }

    /// Keeps a landed checkout that holds a changed, staged, or untracked
    /// file, as Git judges it for a removal.
    fn clean_for_removal(&self, path: &Path, evidence: &mut Vec<String>) -> Option<Kept> {
        changes(self.git.is_clean_for_removal(path), evidence)
    }

    /// The head that a client's release of `checkout` reported as landed.
    fn landed(&self, checkout: &Path) -> Option<&str> {
        let standing = self.registry.as_ref().ok()?.get(checkout)?;
        (standing.event == registry::Event::Released)
            .then_some(standing.landed.as_deref())
            .flatten()
    }

    /// Accounts for every entry of a linked checkout, because Git removes the ignored ones with it, and an ignored
    /// file can be the only copy of a person's work. The result names the caches of Go, whose directories need a
    /// write permission before their removal, or none when a reason keeps the checkout or the judgment holds one.
    pub(super) fn unaccounted(
        &self,
        checkout: &Path,
        reasons: &mut Reasons,
        evidence: &mut Vec<String>,
    ) -> Option<Vec<PathBuf>> {
        if reasons.settled() {
            return None;
        }
        let surveyed = self
            .git
            .head(checkout)
            .map_err(|reason| vec![(Kept::Unverified, reason)])
            .and_then(|head| accounted::survey(self.git, checkout, &head));
        match surveyed {
            Ok(contents) => {
                evidence.push(
                    "the head's tree and proven build state account for the checkout".to_owned(),
                );
                Some(contents.go_caches)
            }
            Err(problems) => {
                note_problems(problems, reasons, evidence);
                None
            }
        }
    }

    /// Keeps a checkout that holds a changed, staged, or untracked file.
    fn uncommitted(&self, checkout: &Path, evidence: &mut Vec<String>) -> Option<Kept> {
        changes(self.git.is_clean(checkout), evidence)
    }

    /// Keeps a checkout whose head holds a commit that no remote holds. For
    /// a head that its client reported as landed, the worktree's private
    /// references and the remote-tracking references answer apart.
    fn unpushed(&self, checkout: &Path, reasons: &mut Reasons, evidence: &mut Vec<String>) {
        if reasons.settled() {
            return;
        }
        if let Some(commit) = self.landed(checkout)
            && self.git.head(checkout).is_ok_and(|head| head == commit)
        {
            let private = match self.git.unpushed_private(checkout) {
                Ok(0) => None,
                Ok(count) => {
                    evidence.push(format!(
                        "its worktree-private references hold {count} commits that no remote holds"
                    ));
                    Some(Kept::UnpushedCommits)
                }
                Err(reason) => {
                    evidence.push(reason);
                    Some(Kept::Unverified)
                }
            };
            reasons.note(private, evidence);
            if reasons.settled() || self.record_tracking_ref(checkout, commit, evidence) {
                return;
            }
            evidence.push(format!(
                "its client reported the head {commit} as landed, but no remote-tracking reference holds it"
            ));
            reasons.note(Some(Kept::UnpushedCommits), evidence);
            return;
        }
        reasons.check(evidence, |evidence| self.unpushed_head(checkout, evidence));
    }

    /// Keeps a checkout whose head holds a commit that no remote-tracking
    /// branch holds.
    fn unpushed_head(&self, checkout: &Path, evidence: &mut Vec<String>) -> Option<Kept> {
        match self.git.unpushed(checkout) {
            Ok(0) => {
                evidence.push("a remote-tracking branch holds every commit of its head".to_owned());
                None
            }
            Ok(count) => {
                evidence.push(format!(
                    "its head holds {count} commits that no remote holds"
                ));
                Some(Kept::UnpushedCommits)
            }
            Err(reason) => {
                evidence.push(reason);
                Some(Kept::Unverified)
            }
        }
    }

    fn record_tracking_ref(
        &self,
        checkout: &Path,
        commit: &str,
        evidence: &mut Vec<String>,
    ) -> bool {
        match self.git.remote_tracking_ref(checkout, commit) {
            Ok(Some(reference)) => {
                evidence.push(format!(
                    "the remote-tracking reference {reference} holds {commit}"
                ));
                true
            }
            Ok(None) => {
                evidence.push(format!(
                    "no remote-tracking reference holds the released head {commit}"
                ));
                false
            }
            Err(reason) => {
                evidence.push(reason);
                false
            }
        }
    }

    /// Each claim on `checkout` or beneath `path`, or none when Suds could not
    /// read the registry.
    pub(super) fn claims(&self, checkout: &Path, path: &Path) -> Option<Vec<Claim>> {
        let standings = self.registry.as_ref().ok()?;
        Some(registry::claims(standings, checkout, path))
    }

    /// Keeps a candidate when a process works in its checkout, or when Suds
    /// cannot tell where each of this user's processes works.
    fn in_use(&self, checkout: &Path, reasons: &mut Reasons, evidence: &mut Vec<String>) {
        self.in_use_for(checkout, false, reasons, evidence);
    }

    /// [`Judge::in_use`] for a candidate that is the build state beneath `checkout` when `build_state` holds. A claim
    /// then keeps it only until each claimant releases its build state, and no later record renews it. The registry
    /// and the processes answer apart. A registration of the checkout itself names its claim, so the claim's end
    /// matters only without one.
    fn in_use_for(
        &self,
        checkout: &Path,
        build_state: bool,
        reasons: &mut Reasons,
        evidence: &mut Vec<String>,
    ) {
        if reasons.settled() {
            return;
        }
        let standings = match self.registry {
            Ok(standings) => standings,
            Err(reason) => {
                evidence.push(format!(
                    "Suds could not read the registry, so a client may hold the checkout: {reason}"
                ));
                reasons.note(Some(Kept::Unverified), evidence);
                self.processes(checkout, reasons, evidence);
                return;
            }
        };
        let registered_itself =
            self.registration(standings, checkout, build_state, reasons, evidence);
        self.processes(checkout, reasons, evidence);
        // A registration of a checkout above this one leaves this checkout's own claim to its own end.
        if !registered_itself {
            reasons.check(evidence, |evidence| {
                self.claim_end(standings, checkout, build_state, evidence)
            });
        }
    }

    /// Keeps a candidate whose checkout, or a checkout above it, a client registered and has not released, and states
    /// each release that leaves the candidate. An every-reason judgment names each such registration. The result
    /// states whether one of them registers `checkout` itself.
    fn registration(
        &self,
        standings: &Standings,
        checkout: &Path,
        build_state: bool,
        reasons: &mut Reasons,
        evidence: &mut Vec<String>,
    ) -> bool {
        // Both judgments name the first-reason holder first, so both state the
        // same first fact. For build state, the list of every holder starts
        // with that holder, and the judgment reads each `.git` entry once.
        let holders: Vec<(&Path, &registry::Standing, Result<(), String>)> =
            match (build_state, reasons.every) {
                (true, true) => registry::unreleased_holders(standings, checkout, git_revision),
                (true, false) => registry::unreleased_holder(standings, checkout, git_revision)
                    .into_iter()
                    .collect(),
                (false, every) => {
                    let first = registry::holder(standings, checkout);
                    let first_held = first.map(|(held, _)| held);
                    let mut holders: Vec<_> = first
                        .into_iter()
                        .map(|(held, standing)| (held, standing, Ok(())))
                        .collect();
                    if every {
                        let others = registry::covering(standings, checkout)
                            .into_iter()
                            .filter(|(held, _)| Some(*held) != first_held)
                            .map(|(held, standing)| (held, standing, Ok(())));
                        holders.extend(others);
                    }
                    holders
                }
            };
        let mut registered_itself = false;
        for (held, standing, read) in &holders {
            if reasons.settled() {
                break;
            }
            let reason = match read {
                Err(reason) => {
                    evidence.push(format!(
                        "the client {} registered {} at {}, and {reason}, so Suds cannot verify a release of its build state",
                        standing.client,
                        held.display(),
                        standing.at
                    ));
                    Kept::Unverified
                }
                Ok(()) => {
                    evidence.push(format!(
                        "the client {} registered {} at {} and has not released it",
                        standing.client,
                        held.display(),
                        standing.at
                    ));
                    Kept::Registered
                }
            };
            reasons.note(Some(reason), evidence);
            registered_itself |= *held == checkout;
        }
        if !holders.is_empty() {
            return registered_itself;
        }
        if build_state {
            for (held, _) in registry::covering(standings, checkout) {
                evidence.push(format!(
                    "each claim of the registration of {} that has not ended released the build state of the checkout that stands at {}, and the claim keeps that checkout",
                    held.display(),
                    held.display()
                ));
            }
        }
        if let Some(standing) = standings
            .get(checkout)
            .filter(|standing| standing.event == registry::Event::Released)
        {
            evidence.push(format!(
                "the client {} released the checkout at {}",
                standing.client, standing.at
            ));
        }
        false
    }

    /// Keeps a candidate when a process works in its checkout, or when Suds
    /// cannot tell where each of this user's processes works. A judgment of
    /// every reason names a hidden process beside one that it sees working.
    fn processes(&self, checkout: &Path, reasons: &mut Reasons, evidence: &mut Vec<String>) {
        if reasons.settled() {
            return;
        }
        let liveness = match self.liveness {
            Ok(liveness) => liveness,
            Err(reason) => {
                evidence.push(format!(
                    "Suds could not read the working directories of the processes: {reason}"
                ));
                reasons.note(Some(Kept::Unverified), evidence);
                return;
            }
        };
        let working = liveness.within(checkout);
        if let Some(directory) = &working {
            evidence.push(format!("a process works in {}", directory.display()));
            reasons.note(Some(Kept::InUse), evidence);
        }
        if reasons.settled() {
            return;
        }
        let hidden = liveness.unreadable();
        let mut hides = false;
        if !hidden.is_empty() {
            let listed = hidden.join(", ");
            if self.tolerate_unreadable_processes {
                evidence.push(format!(
                    "the caller tolerates the hidden working directory of these processes: {listed}"
                ));
            } else {
                evidence.push(format!(
                    "the system hides the working directory of these processes of this user: {listed}"
                ));
                reasons.note(Some(Kept::Unverified), evidence);
                hides = true;
            }
        }
        if working.is_none() && !hides {
            evidence.push(format!("no process works in {}", checkout.display()));
        }
    }

    /// Keeps a candidate until a release states that each claim on its
    /// checkout ended, or for build state, that each claimant released it.
    fn claim_end(
        &self,
        standings: &Standings,
        checkout: &Path,
        build_state: bool,
        evidence: &mut Vec<String>,
    ) -> Option<Kept> {
        // The checkout of a session outlives its processes, its merge, and its
        // idle time, so only a stated end frees it and its build output.
        let pointer = checkout.join(".git");
        let git = match fs::symlink_metadata(&pointer) {
            Ok(git) => git,
            Err(err) => {
                evidence.push(format!("could not read {}: {err}", pointer.display()));
                return Some(Kept::Unverified);
            }
        };
        let revision = Some(EntryRevision::from_metadata(&git));
        let ended = standings
            .get(checkout)
            .is_some_and(|standing| standing.claim_ended == revision);
        let released = build_state
            && standings.get(checkout).is_some_and(|standing| {
                registry::build_state_released(standing, revision.as_ref())
            });
        if released {
            evidence.push(format!(
                "each claim on {} that has not ended released the build state of the checkout that stands there",
                checkout.display()
            ));
        }
        if !git.is_dir() && !ended && !released {
            evidence.push(format!(
                "no release states that each claim on {} ended",
                checkout.display()
            ));
            return Some(Kept::Claimed);
        }
        None
    }

    /// Keeps a candidate whose newest entry changed within the idle time.
    fn recent(&self, newest: Option<&str>, evidence: &mut Vec<String>) -> Option<Kept> {
        match newest {
            // A time states whole seconds, so a change within the same second
            // counts as later.
            Some(newest) if newest >= self.idle_since.as_str() => {
                evidence.push(format!(
                    "an entry changed at {newest}, after {}",
                    self.idle_since
                ));
                Some(Kept::RecentlyModified)
            }
            Some(newest) => {
                evidence.push(format!("its newest entry dates from {newest}"));
                None
            }
            None => None,
        }
    }

    /// Keeps a candidate when a client registered it or a directory beneath
    /// it. [`Judge::in_use`] reports a registry that Suds cannot read, and
    /// it covers a registration above the candidate.
    fn held_beneath(&self, path: &Path, evidence: &mut Vec<String>) -> Option<Kept> {
        let (held, standing) = registry::held_beneath(self.registry.as_ref().ok()?, path)?;
        evidence.push(format!(
            "the client {} registered {} at {} and has not released it",
            standing.client,
            held.display(),
            standing.at
        ));
        Some(Kept::Registered)
    }

    /// Keeps build state that holds a repository with work of its own. A
    /// build fetches some dependencies as repositories, and such a
    /// repository holds only what a remote holds.
    fn fetched(&self, repositories: &[PathBuf], reasons: &mut Reasons, evidence: &mut Vec<String>) {
        let mut held = false;
        for repository in repositories {
            if reasons.settled() {
                return;
            }
            let reason = match self.git.holds_only_fetched(repository) {
                Ok(true) => None,
                Ok(false) => {
                    evidence.push(format!(
                        "the repository {} holds a change, a commit that no remote holds, or a second worktree",
                        repository.display()
                    ));
                    Some(Kept::HoldsCheckout)
                }
                Err(reason) => {
                    evidence.push(reason);
                    Some(Kept::Unverified)
                }
            };
            held |= reason.is_some();
            reasons.note(reason, evidence);
        }
        if !held && !repositories.is_empty() {
            evidence.push(format!(
                "each of the {} repositories beneath it holds only what a remote holds",
                repositories.len()
            ));
        }
    }

    /// Keeps build state in which Git tracks a file or would track one. Such
    /// a file is no derived state, whatever directory holds it.
    fn tracked(&self, checkout: &Path, path: &Path, evidence: &mut Vec<String>) -> Option<Kept> {
        match self.git.ignores_all(checkout, path) {
            Ok(true) => {
                evidence.push("Git ignores every file beneath it".to_owned());
                None
            }
            Ok(false) => {
                evidence.push(
                    "Git tracks a file beneath it, or would track one, so a build does not regenerate the whole directory"
                        .to_owned(),
                );
                Some(Kept::TrackedFiles)
            }
            Err(reason) => {
                evidence.push(reason);
                Some(Kept::Unverified)
            }
        }
    }
}

/// Keeps a directory that holds more than derived state, or whose
/// measurement could not read an entry.
/// The revision of the `.git` entry of `checkout`, or the reason that Suds
/// could not read it.
pub(crate) fn git_revision(checkout: &Path) -> Result<EntryRevision, String> {
    let git = checkout.join(".git");
    fs::symlink_metadata(&git)
        .map(|meta| EntryRevision::from_metadata(&meta))
        .map_err(|err| format!("Suds could not read {}: {err}", git.display()))
}

fn surveyed(survey: &Survey, reasons: &mut Reasons, evidence: &mut Vec<String>) {
    reasons.unwalkable |= survey.skipped_mount_count > 0
        || survey.foreign_directory_count > 0
        || survey.error_count > 0;
    reasons.check(evidence, |evidence| {
        (survey.checkouts_beneath > 0).then(|| {
            evidence.push(format!(
                "{} repositories lie beneath it, and no build's layout proves them fetched",
                survey.checkouts_beneath
            ));
            Kept::HoldsCheckout
        })
    });
    reasons.check(evidence, |evidence| {
        (survey.skipped_mount_count > 0).then(|| {
            evidence.push(format!(
                "{} mount points lie beneath it, and Suds measured nothing behind them",
                survey.skipped_mount_count
            ));
            Kept::HoldsMountPoint
        })
    });
    reasons.check(evidence, |evidence| {
        (survey.foreign_directory_count > 0).then(|| {
            evidence.push(format!(
                "another user owns {} directories in it, and Suds removes nothing with an administrator's rights",
                survey.foreign_directory_count
            ));
            Kept::OwnedByAnotherUser
        })
    });
    reasons.check(evidence, |evidence| {
        (survey.error_count > 0).then(|| {
            evidence.push(format!(
                "Suds could not read {} entries beneath it",
                survey.error_count
            ));
            Kept::Unverified
        })
    });
}

/// Builds one candidate, or none when the directory vanished after the
/// inspection.
fn candidate(
    judge: &Judge<'_>,
    path: &Path,
    subject: Subject,
    checkout: &Checkout,
    measure: &Measure,
    reasons: Reasons,
    evidence: Vec<String>,
) -> Option<Candidate> {
    let kept = reasons.first();
    let meta = fs::symlink_metadata(path).ok()?;
    let owner = fs::symlink_metadata(checkout.path.join(".git")).ok();
    Some(Candidate {
        path: NativePath::new(path.to_path_buf()),
        subject,
        checkout: NativePath::new(checkout.path.clone()),
        repository: checkout.repository.clone().map(NativePath::new),
        expected: EntryRevision::from_metadata(&meta),
        owner: owner.as_ref().map(EntryRevision::from_metadata),
        head: (subject == Subject::LinkedCheckout)
            .then(|| judge.git.head(path).ok())
            .flatten(),
        claims: judge.claims(&checkout.path, path),
        allocated_bytes: measure.allocated_bytes,
        logical_bytes: measure.logical_bytes,
        decision: if kept.is_some() {
            Decision::Keep
        } else {
            Decision::Remove
        },
        kept,
        reasons: reasons.listed(),
        evidence,
    })
}

#[cfg(test)]
mod tests {
    use super::{Kept, Reasons, note_problems, surveyed};
    use crate::development::Survey;

    /// A survey of a checkout can find a mount point and another user's
    /// directory together. A judgment of the first reason records the first,
    /// and a judgment of every reason records both with their facts.
    #[test]
    fn a_checkout_survey_records_every_condition_that_it_found() {
        let problems = || {
            vec![
                (
                    Kept::HoldsMountPoint,
                    "a mount point stands at /m".to_owned(),
                ),
                (Kept::OwnedByAnotherUser, "another user owns /o".to_owned()),
            ]
        };
        let mut first = Reasons::new(false);
        let mut evidence = Vec::new();
        note_problems(problems(), &mut first, &mut evidence);
        assert_eq!(first.first(), Some(Kept::HoldsMountPoint));
        assert_eq!(evidence, ["a mount point stands at /m"]);

        let mut every = Reasons::new(true);
        let mut evidence = Vec::new();
        note_problems(problems(), &mut every, &mut evidence);
        let listed = every.listed().unwrap();
        let reasons: Vec<Kept> = listed.iter().map(|listed| listed.reason).collect();
        assert_eq!(reasons, [Kept::HoldsMountPoint, Kept::OwnedByAnotherUser]);
        assert_eq!(listed[1].fact, "another user owns /o");
    }

    #[test]
    fn keeps_a_directory_that_another_user_owns() {
        let survey = Survey {
            foreign_directory_count: 2,
            ..Survey::default()
        };
        let mut reasons = Reasons::new(false);
        let mut evidence = Vec::new();
        surveyed(&survey, &mut reasons, &mut evidence);
        assert_eq!(reasons.first(), Some(Kept::OwnedByAnotherUser));
        assert!(evidence[0].contains("another user owns 2 directories"));
        let mut none = Reasons::new(false);
        surveyed(&Survey::default(), &mut none, &mut Vec::new());
        assert_eq!(none.first(), None);
    }

    /// A first-reason judgment stops at the first condition, and an
    /// every-reason judgment names each condition and its fact.
    #[test]
    fn a_survey_names_every_condition_that_holds() {
        let survey = Survey {
            skipped_mount_count: 1,
            error_count: 3,
            ..Survey::default()
        };
        let mut first = Reasons::new(false);
        let mut evidence = Vec::new();
        surveyed(&survey, &mut first, &mut evidence);
        assert_eq!(evidence.len(), 1);
        assert_eq!(first.listed(), None);

        let mut every = Reasons::new(true);
        let mut evidence = Vec::new();
        surveyed(&survey, &mut every, &mut evidence);
        let listed = every.listed().unwrap();
        let reasons: Vec<Kept> = listed.iter().map(|listed| listed.reason).collect();
        assert_eq!(reasons, [Kept::HoldsMountPoint, Kept::Unverified]);
        assert_eq!(listed[0].fact, evidence[0]);
        assert_eq!(listed[1].fact, evidence[1]);
    }
}
