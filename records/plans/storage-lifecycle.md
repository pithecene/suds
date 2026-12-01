---
plan: storage-lifecycle
---
# Storage Lifecycle

An arena can reach `hard` while a plan of `suds reclaim` keeps every
candidate. Claims keep most build state then: a registered claim that no
release followed, or an ordinary release, which ends no claim. Only a person
who retires worktrees by hand recovers the space.

A checkout, its build state, and the execution that uses it have separate
lifecycles. Bosun owns the lifecycle of each claim and the evidence that its
work landed, and Suds owns measurement and reclamation. Suds already offers
the operations that a client needs: `--claim-ended` ends a claim,
`--build-state` releases build output while the claim stays, and `--landed`
reports an integrated commit. This plan keeps the meaning of each of them,
and it keeps Bosun's rule that a merge ends no session's claim
(pithecene/bosun, `records/specs/REMOVAL_SAFETY.md`).

The tasks follow the owner's review of 1 December 2026, and its ticket names
appear in parentheses. Bosun's own tasks belong to its plan `storage-lifecycle` in
pithecene/bosun: ending claims, releasing build state, reconciling abandoned
claims, and recording integration.

## Gate

The task **kept-reasons** starts now, since it changes no rule. The task
**lifecycle-contract** needs the owner's decision, and each later task waits
for it.

## Tasks

- [ ] **kept-reasons**: Every reason that keeps a candidate (SL-08)
  - Outcome: A plan of `suds reclaim` names each reason that keeps a candidate, not only the first, so a person sees which build state only a claim keeps.
  - Scope: The planner's report and its JSON. A kept candidate still records its first reason in `kept`, and a new list names every reason that holds. No rule of removal changes.
  - Acceptance: Tests cover a candidate that a claim alone keeps, one that a claim and a running process both keep, and one that a claim and recent changes both keep. Each lists exactly the reasons that hold.
  - Rationale: A registered claim stops the plan's checks at the claim, so no report tells idle build output from build output in use.
- [ ] **kept-reasons-completeness**: Reasons beside a failed survey or Git query
  - After: kept-reasons
  - Outcome: A plan that names every reason also names the reasons that a checkout's accounting, its recency, and its head would establish when an earlier survey or Git query of that checkout fails.
  - Scope: The every-reason judgment of a linked checkout and of a landed checkout, the survey of a checkout, and the Git adapter's queries of unpushed commits and of remote-tracking references. A judgment of the first reason stays as it is, and no rule of removal changes.
  - Acceptance: Tests cover a checkout that holds both a nested repository and an ignored file that its head does not account for, a landed checkout whose survey fails on an untracked file that changed within the idle time, a checkout whose private references Git cannot read and whose head holds a commit that no remote holds, and a failed query of a remote-tracking reference. Each lists every reason that holds, and a failed query yields `unverified` rather than an absent reference.
  - Rationale: The review of kept-reasons found these omissions: "A released checkout can contain both an ignored nested repository and an unrelated ignored `.env`. The traversal sees both, but this return reports `HoldsCheckout` and never checks whether the head accounts for `.env`." It also found that "a newly created untracked file makes the survey return `UnaccountedContent`. This return discards the completed traversal's timestamp". A third is that "`Git::unpushed` … reads `private_refs(checkout)?` before it checks `HEAD`". The last is that "if … the subsequent tracking-ref query times out, `record_tracking_ref` returns `false` just as it does for a successful query that found nothing", which the first-reason judgment on the default branch also does. Each fix needs a survey that separates what it observed safely from what it could not reach, or a Git query that reports its own failure apart from its answer.
- [ ] **lifecycle-contract**: Decision on the storage lifecycle (SL-01)
  - After: kept-reasons
  - Outcome: A decision in `docs/decisions/` states three separate conditions: whether an execution still owns a checkout, whether a claimant still needs its build state, and whether the checkout's work landed.
  - Scope: Documentation alone, beside Bosun's own record of its side. The decision maps each Suds release operation to the condition that it changes, and it amends each conflicting statement in Suds' guides explicitly. It changes no operation's meaning.
  - Acceptance: The owner approves the decision, and Bosun's plan `storage-lifecycle` names it. The decision lists the tests of each crossing of the two repositories, including a merge while an agent works and a crash before a release.
  - Rationale: A single claim protects a checkout, its build state, and its execution together, so none of them leaves before all three end.
- [ ] **integration-evidence**: Integration evidence from a client (SL-06)
  - After: lifecycle-contract
  - Outcome: Suds accepts a client's record that ties a checkout's source commit to the commit that integrated it, and treats it as proof that the work landed after a stacked, squashed, or rebased merge.
  - Scope: The registry's record and its validation with Git alone, with no dependency on a forge. The record binds the repository, the checkout, the source commit, and the integration commit on its destination reference. A checkout whose head moves after the record loses that proof. Every other safeguard of removal stays.
  - Acceptance: Tests cover a valid squashed integration, a checkout that advanced after its record, and a record for another checkout. They also cover a destination that lacks the integration commit, and an older Suds that reports the record as unsupported.
  - Rationale: Bosun's stacked and squashed merges leave no branch head on the destination, so many worktrees match no merged pull request.
- [ ] **preservation**: Preservation before retirement (SL-07)
  - After: integration-evidence
  - Outcome: Suds keeps a checkout that holds an ignored file of its own, a reference private to the worktree, or execution evidence that no archive holds.
  - Scope: The planner's checks for a linked checkout and their journal entries. Build state stays removable under its own rules.
  - Acceptance: Tests cover each of the three conditions, and a checkout without any of them that still leaves under its other rules.
  - Rationale: Plain `git worktree remove` deletes ignored files, and a retirement by hand cannot check for them.
- [ ] **lifecycle-qualification**: End-to-end qualification (SL-09)
  - After: preservation
  - Outcome: Suds and a release of Bosun that ends claims recover pressure on macOS and on Linux without a manual retirement.
  - Scope: Concurrent claims, a crash, a resumption, reclamation, and a recovery of pressure, with the Bosun release that the owner approves.
  - Acceptance: On each platform, pressure readings before and after the canary show the level fall under the existing recovery policy. The canary observes the build state of ended executions leave under the standing approval, and every running session's checkout and build state stay.
  - Rationale: The defect showed only on a real workstation under many sessions.
