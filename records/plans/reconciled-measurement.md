---
plan: reconciled-measurement
---
# Reconciled Measurement

A multi-slice run of `suds maintain` keeps one accumulated total in its
cursor. A later slice adds its own bytes to that total and never measures
again a checkout that an earlier slice completed, so a checkout that leaves
the disk between two slices stays charged
(`crates/suds-core/src/maintain.rs`, `accumulated_usage_bytes`). A
regression test on a fixture of three repositories, with twelve object files
in each `target/debug` directory, reads 540,672 bytes where 360,448 remain.

This plan replaces the scalar total with an inventory of measurement units.
Each unit's raw allocation stays replaceable on its own, and deduplication
follows from membership rather than from the unit that a scan reached first.
Physical capacity, the quality of the arena's accounting, and the pressure
policy stay separate. The tasks follow the owner's engineering handoff
"Reconciled storage measurement" of 30 November 2026, whose baseline is
c59c6d6. Its ticket names appear in parentheses. The handoff stays with the
owner, so this plan carries the invariants and the test matrix that the
tasks need. Two other plans hold the work that delivers apart from this
stack: [maintenance-operations](maintenance-operations.md) and
[linux-filesystem-lab](linux-filesystem-lab.md).

## Gate

The task **baseline** starts now. No task redesigns production code until
the owner records the decision of **contract**, with an independent review
of this design or a waiver of one. The owner recorded that review as passed
on 5 December 2026, and decision 0008 states it. The handoff's execution protocol holds
over the stack: one pull request carries one task, and no task starts before
each task in its After line merges.

## Invariants

Each pull request names the invariants that it covers.

- **I01 Order independence**: a quiescent scope gives one aggregate for every scan order and slice partition.
- **I02 Idempotence**: a replayed unit commit adds no bytes and no membership.
- **I03 Local replacement**: a unit's new contributions replace its old ones atomically, and an absence removes only the confirmed unit.
- **I04 Membership**: shared allocation leaves the aggregate only with its last measured reference. No scalar subtraction stands in for it.
- **I05 Coverage**: every included category carries an explicit status, and overlap, aliases, and nested scopes count once.
- **I06 Freshness**: a publication time never stands for the age of the observations beneath it, and a dirty or unknown fact never qualifies.
- **I07 Durability**: after a cancellation or a restart, the committed generation and its membership agree, and no stale delta replays.
- **I08 Scope integrity**: resolution stays relative to a descriptor, follows no link and crosses no mount by accident, and verifies identity at observation and at commit.
- **I09 Errors**: confirmed absence, replacement, permission, I/O, an unsupported capability, and a budget stop stay distinct, and no error reads as zero.
- **I10 Bounded work**: discovery, probes, extent pages, index builds, persistence, and helpers each run under a resource bound and a cancellation bound.
- **I11 Progress**: unrelated churn resets no useful work, a finite stable workload converges under a sufficient budget, and an oversized unit advances or names its obstruction.
- **I12 Pressure**: only evidence that the policy qualifies changes the level, and the physical signal and the arena signal stay separately observable.
- **I13 Authority**: no inventory, estimate, or notification authorizes a deletion, and each removal keeps its verification at execution.
- **I14 Portability**: each platform's provider keeps the same semantics and reports an unsupported or degraded capability explicitly.

## Test Matrix

| Scenario | Expected observation |
| :--- | :--- |
| Stable scope, replay, reorder | The same qualified method and totals on a quiescent scope, and an idempotent replay |
| Removal of the first or the last clone | A shared contribution stays while a measured reference holds it and leaves after the last one |
| Partial overlap, clone divergence | The correct union where the provider maps extents, and an honest degraded result elsewhere |
| Rewrite or rename of a hard link | One object counted, and a conflicting stale observation refreshed or unqualified |
| Path reuse, nested truncation or growth | The old unit invalidated, and a surviving unit refreshed although its root's modification time stays the same |
| New unit, store, or disk image of a virtual machine | Discovered and reconciled, with every category represented |
| Scope, bind mount, link race | No traversal outside the scope, an explicit invalidation or exclusion, and identity checked on the descriptor |
| `EACCES`, `EIO`, unsupported capability | A distinct status, with no false zero and no clean completion |
| Cancellation, crash, replay | No partial unit committed, a consistent restart, and the publication derived again |
| Repeated churn, oversized unit | Unrelated units progress, and a bounded continuation or a named obstruction |
| Pressure with missing facts | No unsupported rise or release, while a fresh physical `hard` still shows |
| Wake, clock jump, duplicate read | No manufactured recovery evidence, and distinct eligible readings required |
| Upgrade from the scalar cursor, rollback, mixed versions | No imported stale total and no unsafe `normal` projection |
| Reclamation of shared allocation | A dirty marker and fresh verification, with no deletion authority from accounting |
| ext4, XFS, and Btrfs on Linux, and APFS | Fixtures on each real filesystem, with each limit recorded and no silent skip |

Pure algebra and policy take unit tests, and controlled slice and mutation
boundaries take deterministic fixtures. An independent reference calculation
checks each normalized contribution, and each provider's behavior needs a
real filesystem. A fresh inspection serves as a parity check and never as the
only reference. Logical timing tests inject a clock and budget hooks and never
sleep.

## Evidence

Every task keeps a checkpoint record outside the repository, since the
record describes the workstation that ran its checks and `records/` holds
normative documents alone. That record names the task and its dependent pull
requests, the base commit, the commit on which the checks
ran, the scope and its non-goals, and the invariants that the change
covers. Each acceptance criterion maps to a test, and each command that ran
appears with its exit status. The record also states the system, the
filesystem, the kernel, each skipped capability, the measured cost, each
unresolved review finding, the rollback, and the next task. A substantive
change to any deliverable, a decision as much as code, reruns the checks and
the review, and the record names the new commit.

## Tasks

- [x] **baseline**: Regression and baseline of a multi-slice run (S01)
  - Outcome: An ignored test reproduces the stale total with its instructions to run, and a report measures a run's costs on small and large synthetic trees and on a real host.
  - Scope: Tests and diagnostics alone, with no runtime fix. The test interrupts a run after a known completed unit through a control that no Git template's size can shift, and default CI stays green.
  - Acceptance: Tests cover a deletion, a path replacement, and two successive partial runs on macOS, and on Linux where a host exists. They check the exact bytes removed on a simple fixture. The report records each partial run's reason, the helper launches, the entries, and the extent pages. It also records the processor and wall time, the peak resident memory, and the persisted bytes, with the commands, the raw artifacts, and the commit. It skips no capability without a record.
  - Rationale: The contract chooses its envelope from measured costs, and a repair needs a failing test.
  - PR: #190
- [x] **contract**: Decision on reconciled measurement (S00)
  - After: baseline
  - Outcome: A decision in `docs/decisions/` records the current behavior, the invariants, the effective scope, each metric's meaning, the quality states, the pressure policy, and the compatibility of each consumer, with the owner's approval.
  - Scope: Documentation alone. The decision settles the identity of the measurement state. It sets the maximum age of a measurement, the recovery gap, the admission of an unknown or stale reading, whether an estimated provider can raise `hard`, and the projection for an older consumer. It chooses the unit partitioning, the storage and its transactions, and the resource envelope from the baseline, and states the upgrade and the rollback.
  - Acceptance: The owner approves the decision and records an independent review of this design or a waiver of one. The decision invents no numeric default, reviews each invariant against the code and against Bosun's consumer contract, and names its open questions with their owners. It rejects a restart on churn, a scalar subtraction, a silent clone overcount, and a single-pass recovery as the default.
  - Rationale: Each later task changes what a reading means to Bosun, and the owner sets that meaning.
  - PR: #195
- [ ] **observation-contract**: Ownership of a requested observation (F01)
  - After: contract
  - Outcome: The contract states that Suds owns each observation that a client requests: the identity of the measurement state, its lock, the coalescing of requests, and their durable backoff. It separates the freshness of a publication, when Suds produced the reading, from the freshness of its measurement, the age of the reading's evidence.
  - Scope: Documentation alone, amended together with Bosun's STORAGE §5.1 and CONFIG, which state that a client only asks for an observation and reads the result. It names the single state identity that the observation coordinator and the inventory share. The decision states the period in which an older Bosun keeps its own lock, the order of the two releases, and how an older Suds answers a request.
  - Acceptance: The owner approves the amendment in both repositories. It names the tests of the observation task and of its qualification. It also names the report by which a client learns whether the resolved `suds` coordinates requests, so a client never asks an older Suds for an observation. It amends Bosun's STORAGE §5.1 to two separate limits, one for a publication's freshness and one for the evidence's freshness. Its tests use the default limits and a level below `hard`. A new reading that meets every other condition of eligibility, and whose evidence is 600 seconds old, is eligible. A reading published 301 seconds ago is ineligible, even with qualifying evidence. A new reading whose evidence exceeds 2,100 seconds is ineligible. A reading whose oldest physical sample was 290 seconds old at publication turns ineligible 11 seconds later, whatever the writer marked.
  - Rationale: A client that rebuilds Suds' resolution of its state directory and its own lock has split the lock in every place it tried, so the coordination belongs with the state it guards.
- [ ] **observation-coordination**: One authoritative measurement state per host (F02)
  - After: observation-contract
  - Outcome: Scheduled and requested observations pass through one mechanism of Suds, which keeps one measurement state for each host, account, and measurement scope.
  - Scope: The state directory's identity, the maintenance lock, and `suds maintain --observe`. The task uses the same state identity and persistence boundary as **inventory**, and neither task designs a store of its own. Concurrent requests coalesce rather than queue full scans. A failed request shares a durable backoff, and a slice that made progress stays distinct from a failure. Environments that differ, and hosts that share a home directory on a network mount, never share a reading or a cursor. An observation never authorizes a reclamation.
  - Acceptance: Tests cover concurrent scheduled and requested observations, two hosts that share one home directory, and a cancellation during an observation. They also cover the persistence of a failed backoff and an environment that differs from the one that wrote the state. The tests also cover two hosts that repeat one machine identifier, such as cloned Linux installations. Those hosts share one home, account, and effective scope, and neither reads nor overwrites the other's state, whatever the admission. When Suds cannot tell the hosts apart, it uses no state that they could share, and it holds admission.
  - Rationale: Each client then reads one coordinated state, and no client needs to know how Suds keeps it.
- [ ] **observation-qualification**: Qualification of requested observations (F04)
  - After: observation-coordination
  - Outcome: Requested observations stay coordinated on macOS and on Linux under concurrency, interruption, and an unavailable or older Suds.
  - Scope: The installed scheduler beside Bosun's requests, with clock discontinuities, an older Suds that lacks the mechanism, and a Suds that cannot run. Bosun's enforcement of freshness on every admission path lands only after this task and **pressure-evidence** pass, so a recently published reading whose evidence is stale never qualifies.
  - Acceptance: Each platform shows concurrent requests that coalesce into one observation, a backoff that survives a restart, and no reading that a second host overwrites. On each platform, at least one run uses independent requesters that take no lock of a client, beside the installed scheduler, so the coalescing and the shared retry deadline come from Suds alone.
  - Rationale: Bosun admits work on these readings, so the mechanism must hold before Bosun relies on it.
- [x] **accounting-model**: Reference calculation of the accounting (S02a)
  - After: contract
  - Outcome: A reference calculation in the tests' support inserts, replaces, and removes normalized unit contributions and derives the bounds of decision 0008 from them.
  - Scope: No filesystem, no pressure, and no production module. The calculation uses checked arithmetic and keeps an object's identity apart from its allocation domain. It counts hard-linked objects once, unions mapped extents, counts an agreeing equivalence once in the upper bound, and assumes no evidence without a place to lie apart from other evidence. It adds up the forms of one object as one proven piece, and it reads members of unequal size as no equivalence. It names each object whose observations conflict, with its observing units. It keeps no index and charges no first owner.
  - Acceptance: Tests check every small extent exhaustively, permute operations, and compare seeded random operations against a second calculation, with overflowing and malformed inputs. They cover an equivalence beyond 4 GiB, one inode number in two namespaces, and two namespaces in one domain. They also cover a conflict by change time alone, a zero estimate, and a key that is no text. Three fixtures cover an object of mixed forms, a pooled object that gains a link, and a pooled object that returns with unshared bytes. A further test hides the places of known allocations and requires the bounds to contain each known union. The checkpoint records the measured time and memory of the bounds at the baseline's inventory size.
  - Rationale: The contributions and every later aggregate need a calculation that a reviewer can verify by reading. Its measured cost decides whether a later task needs an index at all.
  - PR: #216
- [x] **contributions**: Capture of allocation before its discount (S02b)
  - After: accounting-model
  - Outcome: The scanners record each unit's raw contributions beside the current output, which stays unchanged.
  - Scope: `scan.rs`, `clones.rs`, `bulk_macos.rs`, and the development scanners. The capture keeps a repeated reference that the current aggregate charges at zero, exposes each provider's limits, revalidates identity on the opened descriptor, and budgets extent paging. It changes no pressure.
  - Acceptance: Real hard-link and reflink fixtures cover a clone that diverges, sparse data, unknown flags, extent pagination, a namespace across subvolumes, and an identity race. They also cover a file below the size floor, an encoded extent, and attributes that the filesystem leaves out. Where a provider cannot establish such a file's sharing, the case appears twice. A provider that can prove the file's allocated count states unestablished bytes, and a provider that cannot states an estimate. The test compares each provider's bounds with the fixture's independently known allocation. Each provider proves the evidence that it states, and no provider states a place that its filesystem did not answer. An APFS file that may share reaches the contributions by the places of its data where APFS answers them. Where APFS answers none, a whole clone reaches them as an equivalence, and never as an extent at an invented address. On a quiet fixture the fixture's known allocation lies within the shadow aggregate's bounds. On a fixture whose evidence establishes an exact result, both bounds equal the known allocation. A fresh inspection by the current method serves as a parity check where that method is also exact. Further fixtures create a hard link and a clone between two slices, and each shows the invalidation that decision 0008 names. The record measures the memory, the disk, and the aggregation time of the representation that production would hold, at the baseline's inventory size. The qualification of this evidence on real workstations belongs to the task **provider-qualification**.
  - Rationale: The durable format records what the providers capture, so the provider model comes first.
  - PR: #218
- [ ] **provider-qualification**: Qualification of the captured evidence on real workstations (S02c)
  - After: contributions
  - Outcome: A record qualifies the captured evidence on a representative macOS workstation and on a representative Linux workstation, an independent review passes it, and the owner accepts it.
  - Scope: Measurements of real trees and their record. The task changes no pressure, no threshold, and no admission rule, and it builds no inventory and no refresh queue. It creates and removes no snapshot of a workstation.
  - Acceptance: A qualification on a representative macOS workstation and on a representative Linux workstation records each arena's two bounds beside its ceiling. The qualification states whether the arena's evidence meets its own part of eligibility, which is to establish a side of the hard threshold. It concludes nothing of admission, which also rests on the other inputs of eligibility, the held level, and Bosun's own setting. It changes no threshold and no admission rule. The qualification also runs under each workstation's representative churn. It counts each invalidation that decision 0008 names, by its trigger, with the units and the evidence that it affects. It scans those units again with the provider and records whether their evidence qualifies again before the next invalidation. The production queue's convergence stays with the task **refresh**. The record names the cause of each estimate that a Linux arena holds after builds. It states whether a targeted refresh or stronger provider evidence establishes a finite upper bound, and it counts no estimate as exact. On APFS the record compares three captures by their time, their memory, their provider calls, their invalidations, and the thresholds that their bounds resolve. The first takes the attributes alone. The second takes the attributes and maps places only where that evidence leaves open a threshold of the pressure decision, a recovery threshold included. The third maps every file that may share. The behavior of APFS snapshots stays an explicit outstanding capability until an isolated environment qualifies it. No measurement states an incomplete observation as qualified, and the record keeps a known defect of a measurement apart from missing test coverage. The task inventory starts only once an independent review passes this qualification and the owner accepts it.
  - Rationale: A capture that proves its evidence on fixtures can still lose its upper bound, or exceed its budget, on a workstation at work. The inventory's design rests on what the qualification finds.
- [ ] **inventory**: Versioned durable inventory (S03)
  - After: provider-qualification, observation-contract
  - Outcome: Suds commits unit facts, membership, and pending work together in a versioned inventory with a monotonic generation and a scope fingerprint.
  - Scope: The state module and an internal store, through the existing staged-file pattern unless evidence and the owner's approval admit another. The inventory rejects the cursor's scalar total and migrates by fresh discovery, and it keeps the held pressure with an explicit stale quality. It bounds serialization, loading, cleanup, and its own size. A restart can change a filesystem's device number, so the inventory keeps no such number as a durable identity unless a requalification covers the change.
  - Acceptance: Fault injection before and after each write, sync, rename, generation commit, and pressure publication leaves the last complete read intact and replays no stale pressure. Tests cover duplicate replay, corruption, an incompatible scope, and a rollback. No production path reads the inventory yet. The qualification run measures the persistence's cost at realistic inventory sizes. Power losses before and after the directory's sync show that recovery syncs before it derives a reading. Each test also asserts the generation that recovery keeps and the reading that it derives: either complete generation before the sync, and the new one after it. The checkpoint records each result.
  - Rationale: A crash between a commit and a publication must leave a generation from which Suds can derive the reading again.
- [ ] **discovery**: Membership discovery and safe validation (S04a)
  - After: inventory
  - Outcome: Suds discovers roots, checkouts, stores, toolchains, machines, and unclassified contents apart from any refresh of their measurement.
  - Scope: Resolution relative to a descriptor that follows no link. It separates a missing or replaced entry from an error, and it refuses an unapproved mount or an ancestor link during a race. Keys stay stable within the scope, and overlapping roots and stores follow one ownership policy. An invalidation persists before the next authoritative publication.
  - Acceptance: Tests replace a path with an unrelated directory and rename a checkout across roots. They also cover an ancestor link, a bind mount, a missing root, a permission error, a path that is not valid UTF-8, and a new nested checkout. No test traverses outside the scope.
  - Rationale: A unit leaves the inventory only on proof of its absence, so discovery must separate absence from every error.
- [ ] **refresh**: Refresh queue, fairness, and integration (S04b)
  - After: discovery
  - Outcome: Independently replaceable unit records replace the pass-local scalar progress, under the existing budget and the existing bound on helpers.
  - Scope: The queue schedules discovery and the oldest or dirty refresh fairly, continues an oversized unit within a bound, and charges every probe, helper, extent page, and persistence step. A reclamation invalidates its units, or commits a durable dirty marker, before it mutates anything.
  - Acceptance: Tests cover a nested truncation and growth, a large disk image of a virtual machine, repeated unrelated churn, and a small budget. They also cover cancellation in every phase, the reclamation of a shared cache, and interactive and scheduled runs whose environments differ. Each result after quiescence matches the reference. The baseline's three reproductions run by default, without `#[ignore]`, and each expects the bytes that remain. Under representative workloads the qualification run measures the age of the oldest required evidence across the whole scope, runs that exceed decision 0008's evidence limit included. The checkpoint records each result and whether the inventory meets that limit.
  - Rationale: Churn on the workstation never stops, so useful work must survive it, and default CI must catch a return of the stale total.
- [ ] **pressure-evidence**: Versioned pressure evidence (S05a)
  - After: refresh
  - Outcome: The pressure reading carries its measurement window, its oldest observation, its last qualified reading, its generation, its scope, its quality, and its reasons, under the policy that the contract approves.
  - Scope: An internal or additive contract. Suds reads each relevant volume's capacity without waiting for a complete arena. A fresh physical `hard` raises the level alone, and an unknown reading never maps to `normal`. The thresholds and the public contract keep their meaning unless an explicit version changes it.
  - Acceptance: Tests with an injected clock cover a rise, a recovery, a dirty or unknown fact, a fresh physical `hard`, and the replay of one generation. They also cover backward time, sleep and boot, a mount change, a ceiling change, missing telemetry, and a capacity of zero. They also cover each allocation certainty, a bound that straddles a threshold, a stale discovery of membership, and a missing physical sample.
  - Rationale: A reading must never rest on a stale sum, and a fresh physical reading must still raise the level.
- [ ] **consumers**: Compatibility of Suds' own readers (S05b)
  - After: pressure-evidence
  - Outcome: Both desktop windows and every reader in Suds read the new evidence, and every supported pairing of old and new readers and writers stays safe.
  - Scope: Suds alone, with no unrelated change to a window. No upgrade clears a held `hard`, and no stale reading appears newly fresh. A window's read never triggers a reclamation and never overwrites authoritative state without the lock. Bosun's reader changes in a pull request of pithecene/bosun, which this task's record names.
  - Acceptance: Fixture tests and contract snapshots cover each pairing of old and new readers and writers, missing and malformed fields, and a rollback. The protocol keeps the compatibility invariants C1 to C7 of decision 0008. A matrix of every writer's and reader's version proves each one under `storage.hard` set to `wait` and to `proceed`, through a crash and a power loss. The matrix also covers a reading without its marker on an activated host. The matrix classifies each row by the host's activation and the reader's capability. Rows for a reader that does not enforce STORAGE §5.1, and for a reader below the floor of decision 0008's C7 on an activated host, document their behavior. Every other row proves safe admission. Bosun's pull request carries tests of its admission decision and its wait reason for a stale, an unknown, and a held `hard` reading under the approved policy. Suds' new writer stays disabled until that pull request merges with the owner's approval, and the record names its merge commit. The matrix runs the rollout and the rollback with the binaries that each host installs, its scheduled Suds included.
  - Rationale: Bosun admits work on the reading, so a change in its meaning needs both repositories.
- [ ] **recovery-cadence**: Bounded maintenance after recovery (O02)
  - After: pressure-evidence, observation-coordination
  - Outcome: A proposal, with tests, bounds a maintenance run that follows a recovery of pressure.
  - Scope: The proposal holds the maintenance lock, a backoff, a maximum duty cycle, and the handling of a wake, under the policy that the contract approves. It runs through Suds' observation coordinator and its shared backoff, with no scheduling mechanism of its own. It spawns no unbounded retry loop, and the standing approval of unattended reclamation keeps its terms.
  - Acceptance: Tests drive mocked scheduler commands through a timer, a wake, a pause through `suds maintain --pause`, and a backoff. A real disposable canary runs only with the owner's approval.
  - Rationale: A scheduled interval sets the only cadence today, so a recovered arena waits for the next interval.
- [ ] **qualification**: Integration and qualification (S06)
  - After: consumers
  - Outcome: The release candidate passes the test matrix on macOS with APFS and on Linux, and a canary observes it beside the current inspection.
  - Scope: A fixture that retires several hundred worktrees between slices, or a documented scaled equivalent with a real canary, and the costs measured against the baseline. The Linux results come from the laboratory of [linux-filesystem-lab](linux-filesystem-lab.md), whose task **linux-lab** must merge first. The scheduler under test is the one that the release installs. A recovery cadence counts only once an approved implementation of it has merged. The canary observes before it reclaims anything. No tag and no deployment happen without the owner's approval.
  - Acceptance: Totals stay stable after quiescence and recover under the policy. APFS fixtures cover real clone groups with divergence and the accounting of resource forks and residual bytes, and record each unsupported or approximate case. Tests cover mutation, crash, churn, pressure, the scheduled run, and each consumer, and the record names each unsupported test. A recovery from `hard` succeeds without one uninterrupted full scan. At least one unchanged unit keeps a qualified observation from before the first result, and the reconciliation works elsewhere. The level then falls after the gap without measuring that unit again.
  - Rationale: A fixture reproduces the stale total, but only a canary shows that the installed scheduler keeps totals stable once real churn subsides.
