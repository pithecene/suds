---
plan: store-trims
---
# Store Trims

A workstation can stay at `hard` pressure while its disk holds ample free
space, because a store's trim cannot bring the store within its budget. Three
gaps cause it. The scheduled maintenance skips the trim of every store whose
program runs outside Suds, so only Suds' own eviction of Go's cache runs. The
shim that mise writes refuses to run a program that only a project pins, so
even `suds stores --apply` fails to trim such a store (#200). Conan's trim
keeps every package, so its store stays beyond its budget (#199).

The tasks follow the escalation of 1 December 2026, and each issue's number
appears in its task. The units of a schedule that an earlier release placed
follow the owner's direction in #121, a command that updates the installation
and writes the units again. This plan does not take that work.

## Gate

The owner directed, on 1 December 2026, that store trims run unattended,
since Suds collects the garbage of the workstation. Conan is a program outside
Suds, and its own commands decide their reach, which Suds cannot confine. The
review of this plan's earlier forms found Conan's clean emptying its
temporary tree, and its queries writing and migrating its home. It also
found its configuration changing between a query and a removal. So Suds
evicts Conan's packages itself, as decision 0007 has Suds evict Go's build
cache, and the scheduled maintenance runs that eviction as it runs Go's. No
command of Conan's runs in it.

The owner's direction holds for every store whose entries a build or a
download regenerates. This plan takes Conan's, which held a workstation at
`hard` pressure. Each other such store whose trim the scheduled maintenance
skips gains an unattended path in a later plan, by the same model: an
eviction that Suds performs and confines. An operation runs unattended only
when Suds proves derived each entry that the operation can remove. An operation that can
remove the only copy of some data, such as the prune of Docker's anonymous
volumes, stays under a person's approval. Until then,
**pinned-programs** lets a person trim such a store from outside every
project.

The task **conan-contract** starts once the owner merges this plan, and its
decision needs the owner's approval before **conan-eviction** starts. Each
later task starts after the task that its `After` names.

## Tasks

- [ ] **conan-contract**: Decision on the eviction of Conan's packages (#199)
  - Outcome: A decision in `docs/decisions/` states how Suds evicts the package revisions of Conan's store. Suds evicts from the least recently used until the store meets its budget, under the standing approval and without a command of Conan's.
  - Scope: Documentation alone. The decision states which record of Conan's orders the eviction, and how Suds reads it within AGENTS.md's rule on file contents. It states what an eviction removes, so that Conan's database names only the folders that remain. It states the paths that an eviction removes: beneath the measured home's `p`, through no symbolic link and no mount point, and in no checkout that a client holds. It names the evidence that admits a revision: proof from Conan's own layout that a recipe rebuilds its binary. The eviction checks that evidence again at each removal. A revision without that evidence stays, as does one that `conan export-pkg` created. Whatever the budget, a revision used within the idle time stays, and so does a revision that a running build holds. It records the risks, as decision 0007 does for Go, and the layouts of Conan that Suds refuses. It amends decision 0007's statement that no other store allows such an eviction, and the list in AGENTS.md of the programs whose stores Suds evicts itself.
  - Acceptance: The owner approves the decision. It answers the reaches that the review of this plan found in Conan's own commands, and it names the tests of **conan-eviction**. Among them, a revision without the admitting evidence stays, and so does a binary that no recipe rebuilds, whatever copies exist elsewhere.
  - Rationale: The budget, not the age of a package, causes each eviction, as decision 0002 and AGENTS.md require, and only an eviction that Suds performs stays within the scope that Suds proves.
- [ ] **conan-eviction**: Suds' eviction of Conan's packages (#199)
  - After: conan-contract
  - Outcome: The scheduled maintenance and `suds stores --apply` bring `conan.cache` within its budget by the decision of **conan-contract**.
  - Scope: The plan of the stores and the eviction in `stores.rs`, beside the eviction of Go's cache, and the stores guide. The plan names each revision that it evicts, and the journal records each removal. A workstation whose scan always takes more than one slice still reaches the eviction, within the run's budget and with a fresh measure of the store.
  - Acceptance: The tests that the decision names pass, among them a store whose recent revisions alone exceed the budget and stay. Conan still resolves each remaining package after an eviction, and it builds an evicted one again. A test keeps the scan's cap in force through the evicting pass. It changes the store between slices, so the eviction acts on a fresh measure, not the cursor's.
  - Rationale: Conan's clean keeps every package, so a few large binaries hold the store beyond its budget, and the pressure stays `hard`.
- [ ] **trim-report**: A store beyond its budget and a trim that could not start (#199, #200)
  - After: conan-eviction
  - Outcome: Four reports name each store that stays beyond its budget: the summary of `suds maintain`, its JSON, the report of `suds stores --apply`, and the reading of `suds pressure`. Each names the largest entries that hold the store's space after its trim. They name each trim that could not start, apart from a trim that freed nothing.
  - Scope: The reports of both commands and the pressure reading's sources. The reading gains an additive field under the Pressure Compatibility section of decision 0008, which carries the last outcome of each store's trim apart from the observation that sets the level. A pass whose slices left the stores unmeasured or untrimmed marks that coverage as missing, and no trim changes.
  - Acceptance: Tests cover a store that stays beyond its budget after its trim, a trim whose program refuses to start, a trim that freed nothing, and a pass in two slices. Each reads apart in its report, its JSON, and a later `suds pressure --format json`, without a new observation and without a change of level.
  - Rationale: A trim that never started reads today as a trim that freed nothing, and nothing tells a person which entries hold a store beyond its budget.
- [ ] **pinned-programs**: A store's program that only a project pins (#200)
  - After: trim-report
  - Outcome: `suds stores --apply` runs the trim of a store whose program mise installed and only a project pins, from a directory outside every project.
  - Scope: The resolution of each store's program in `stores.rs`. When the shim names no version outside a project, Suds runs the program from its installation's own path, never through `mise exec`, which can install a missing tool. Among one installation or several, Suds runs the newest version that handles the layout of the measured store. It refuses with a stated reason when no installed version handles that layout. A program can start a runtime through the search path, as pnpm's launcher starts Node. Such a program runs with a search path that holds the selected runtime's directory and no other place of that runtime. Without an installed runtime, Suds refuses. The plan names each program that its trims run, and a program that mise did not install keeps its resolution.
  - Acceptance: Tests cover a shim that refuses outside a project, a sole compatible version, a sole incompatible version, and two versions against the measured layout. Further tests cover a launcher whose runtime only a project pins, and a runtime that disappears after resolution while another stands on the host's search path. Others cover an installation that disappears after resolution, a program that no version manager installed, and an absent mise. No test installs a tool. The stores guide drops its limitation, and the maintenance guide states that a launcher runs with the selected runtime alone on its search path.
  - Rationale: Outside every project, `suds stores --apply` fails each trim of such a store, so the store grows without a bound.
- [ ] **stores-handoff**: The plan of the stores that a person inspected
  - After: pinned-programs
  - Outcome: `suds stores --apply` applies the plan that a person inspected, which the journal records, as `suds reclaim --apply` does, and it keeps each store beneath a checkout that a client registered and has not released.
  - Scope: The command `suds stores`, the apply of `stores.rs`, the README, and the stores guide. A plan that `--save` records gains an identity that binds its whole content, its evictions included, and `--apply` takes that identity and builds no other plan. The preview prints the command that applies the saved plan. Before it runs a saved trim, the apply checks the operation against the adapter of its store and refuses a mismatch. A saved Docker trim runs only against the engine that the plan measured, and a trim of the build cache only against the measured builder too. A trim of images removes only the image identities that the plan named, and a trim of anonymous volumes removes only the volumes that the plan named. Each volume stays anonymous by the exact marker of Docker's structured metadata, and the apply refuses a volume whose name another volume took after the plan. The apply refuses when it cannot prove any of these. The apply takes the registry's coordination lock and holds it from its last reading until each removal ends. Each trim under that lock runs within a deadline, and the apply stops and reaps a stalled program before it releases the lock. It refuses a store that overlaps a held checkout in either direction. It compares the physical paths of both, and it accounts for any bind mount above either and any mount within either. It refuses when it cannot exclude such an overlap.
  - Acceptance: Tests show that an apply runs the recorded plan alone, while a store that changed after the plan stays as it stood. An overlap stays in each direction, as do a checkout registered through a linked parent, a store reached through a linked parent, and a registration that races the apply. A saved record changed within its adapter's rules, an altered saved operation, and a switched Docker context each refuse the apply. Another builder on the same engine refuses a trim of the build cache and leaves a trim of the images valid. An image and a volume that became unused after the plan stay, a named volume with a lookalike label stays, and a reused volume name refuses the apply. A store reached through a bind mount of a held checkout stays, and so does a store mounted within a held checkout. A stalled trim stops at its deadline, and a waiting registration then finishes. The printed command applies the displayed plan.
  - Rationale: The review of this plan found that `suds stores --apply` builds a fresh plan at the apply and reads no registry, so a person can approve one plan while another runs.
