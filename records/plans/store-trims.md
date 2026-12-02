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

The tasks follow the escalation of 1 December 2026 and the owner's review of
this plan on the same day. Each task names its issue in Linear's workstream
PIT-254, which holds the assignment and the order of the work. This plan and
the decisions that it names stay normative. The units of a schedule that an
earlier release placed follow the owner's direction in #121, and this plan
does not take that work.

## Gate

The owner directed that store trims run unattended, since Suds collects the
workstation's garbage. Suds decides what leaves a store, when, and why. The
adapter of each store performs the removal, through the store's own program
or directly, as its contract proves safe, and no adapter establishes its own
authority to delete. Every mutation of a store, scheduled or approved, passes
one common boundary first: **safeguards**.

A store's budget orders its trim, and it never justifies the removal of an
entry that is in use or that no build regenerates. A trim converges on the
budget within its run's bounds and promises no attainment. The entries that
it protects and the deficit that remains are explicit outcomes of each run.
A store beyond its budget does not by itself set `hard` pressure. Decision
0008 derives that level from the arena's reading, and a fresh physical sample
of the filesystem at `hard` stays authoritative on its own.

The standing approval and the pause of maintenance keep their rules. The
eviction of Go's build cache keeps its behavior, and no task adds a scheduler
or a pressure algorithm. No operation that this plan adds runs a broad clean
or prune of a store. An existing trim keeps the decision that governs it, as
`go clean -modcache` keeps decision 0007.

The tasks **conan-contract**, **safeguards**, **trim-report**, and
**pinned-programs** start once the owner merges this plan, apart from one
another. **conan-eviction** waits for the owner's approval of the decision of
**conan-contract** and for **safeguards**. **docker-plans** waits for
**safeguards** and for its design review.

## Tasks

- [ ] **conan-contract**: Decision on the eviction of Conan's packages (#199, PIT-256)
  - Outcome: A decision in `docs/decisions/` states how Suds selects the package revisions that leave Conan's store, and which mechanism removes them on each supported version of Conan.
  - Scope: Documentation alone. Suds owns the policy: from the least recently used, until the store meets its budget or no entry remains that may leave. The decision names the evidence of each revision's last use and the idle time, and a revision used within that time stays whatever the budget. The decision compares removal through `conan remove`, with exact package-revision references and its dry run, against Suds' own eviction, and it chooses by demonstrated safety. Suds' own eviction needs a demonstration of safety on each supported version, through a crash and against concurrent operations, before the owner approves it. Where that demonstration fails, the decision records the obstruction and stops. It establishes five properties. The first is consistency between Conan's database and its package folders through an interruption, a cancellation, and a loss of power. The second excludes every concurrent Conan operation, a build outside Bosun included, which the registry's lock alone cannot provide. The third admits an exact package revision only on positive evidence that a build regenerates it, and the presence of a recipe is no such evidence. The fourth keeps compatibility with each supported layout of the cache, a separately configured package store and database included. The fifth keeps each revision that a lockfile references and each binary that `conan export-pkg` created. Only when the owner approves Suds' own eviction does the decision amend decision 0007's statement that no other store allows such an eviction, and the list in AGENTS.md of the programs whose stores Suds evicts.
  - Acceptance: An independent design review records its outcome, and the owner approves the decision. The decision names the tests of **conan-eviction** for each of the five properties, and a test of a cache whose revisions all fall within the idle time, which keeps them and reports its deficit.
  - Rationale: Conan documents its cache as read-only to code outside it, so a removal outside its own commands maintains a protocol that Conan owns.
- [ ] **safeguards**: One boundary for every mutation of a store (PIT-257)
  - Outcome: Each trim and each eviction of a store passes one common boundary, whether the scheduled maintenance runs it or a person approves a saved plan. The journal records each mutation, and a measure after it verifies the result.
  - Scope: `stores.rs`, `maintain.rs`, and the command `suds stores`. The boundary checks the run's authority, the registry's claims, the store's active consumers, the identity of the store and each entry, each path's confinement, and the budget. It invalidates a saved plan durably once its store changes, and each mutation invalidates the pressure reading that measured its store. The registry's lock excludes only clients that cooperate, so the boundary proves that no other process writes or reads a removed entry, or it refuses the mutation. `suds stores --apply` applies the saved plan that a person inspected and builds no other plan. `--save` records that plan with an identity that binds its whole content. The apply holds the registry's coordination lock from its last reading until each removal ends. Each program under the lock runs within a deadline, and the apply stops a stalled program before it releases the lock. A store that overlaps a held checkout in either direction stays. The check compares physical paths, and it accounts for bind mounts and for mounts within either root. The boundary refuses when it cannot exclude an overlap. The preview prints the command that applies the saved plan, and the README and the stores guide follow it.
  - Acceptance: Tests show that an apply runs the recorded plan alone and refuses a record changed after the plan, adapter-valid or not. Each overlap in either direction stays, as does a registration that races the apply. A stalled program stops at its deadline, and a waiting registration then finishes. A store whose remaining entries exceed its budget reports its protected entries and its deficit, and it loses no further entry. A process outside the registry that holds a removed entry refuses the mutation, and the eviction of Go's cache passes its existing tests unchanged. The printed command applies the displayed plan. On the scheduled path, a test adapter outside Suds trims a disposable store of proven derived entries under the standing approval. The store stays untouched when maintenance pauses, observes only, or runs without that approval. An idle entry of unknown origin stays in a run without a person.
  - Rationale: Each adapter today establishes its own reach, and `suds stores --apply` builds a fresh plan at the apply and reads no registry.
- [ ] **trim-report**: A store beyond its budget and a trim that could not start (#199, #200, PIT-258)
  - Outcome: The summary of `suds maintain`, its JSON, and the report of `suds stores --apply` name each store that stays beyond its budget. Each names the largest entries that hold the store's space after its trim, and each trim that could not start, apart from a trim that freed nothing.
  - Scope: The reports of both commands, for every store. A store that this pass measured but did not trim reads apart from a store that this pass did not measure, and neither reads as a trim that freed nothing. The reading of `suds pressure` gains the outcome of each store's last trim only after decision 0008's contract of publication qualifies that field, so the reports land first. No trim changes.
  - Acceptance: Tests cover a store that stays beyond its budget after its trim, a reported deficit, a trim whose program refuses to start, and a trim that freed nothing. Further tests cover a store measured but left untrimmed beside a store left unmeasured, and only the first states a measured deficit. A pass in two slices keeps the deficit of a store that its first slice measured. Each reads apart in its report and its JSON.
  - Rationale: A trim that never started reads today as a trim that freed nothing, and nothing tells a person which entries hold a store beyond its budget.
- [ ] **pinned-programs**: The installations that can maintain each discovered store (#200, PIT-259)
  - Outcome: Suds discovers the stores that exist and the installed tools apart from one another, and then resolves which installation can maintain each store. The first slice covers Node, npm, and pnpm on macOS and Linux.
  - Scope: Store discovery in `development.rs` and program resolution in `stores.rs`, without a second scanner, registry, or configuration system. Discovery finds the npm cache and the pnpm store that the scan discovers today, each layout of a pnpm store apart, and a store that outlives every installation. PIT-87 owns per-instance store keys, discovery across configured stores, further declarative configuration reads, and the accounting of aliases and overlaps. Measurement never depends on a tool. Installation discovery reads the search path, mise's listing of its installations, and the conventional installation roots that tests establish. A version manager's shim is a dispatcher, not an installed tool. Resolution matches each installation to the actual store, its layout, its effective configuration, and the operation. It prefers an older installation that handles the layout to a newer one that does not. A tool that the operator selected meets the same qualification, and resolution refuses where no candidate qualifies or several differ. The plan binds the executable, its entry point, its runtime, the store and its layout, and the run checks each again and refuses a change rather than choose another candidate. A JavaScript entry point runs under a qualified Node by its absolute path. A qualified Node is native and states its own file as `process.execPath` through a bounded probe, and the selection compares that file's identity with the bound Node. That answer confirms a trusted installation, and it proves nothing against a program that states a false path. Any other launcher form must prove an equal binding of its runtime, or Suds refuses it. The search path keeps the system's directories. The invariant is that no runtime or tool stands in silently after the plan binds one, and this replaces the earlier rule that the search path hold no other place of the runtime. No discovery runs a project's script, reads a shell's initialization, installs a tool, or reaches the network.
  - Acceptance: Tests cover the scenarios of PIT-259 that a single discovered instance of each store admits. Some concern the stores: one without an installed tool, one that several installations share, and two layouts side by side. The scenarios of a configured location apart from the default, and of overlapping stores beside unreadable configuration, wait for PIT-87. Others concern the tools: an incompatible newer tool beside a compatible older one, a tool that only a project pins, and a system Node beside a selected Node. Further ones cover a runtime or tool that changes or disappears after the plan, with a deterministic race, an absent mise, a scheduler's short search path, and a runtime without a safe operation. A store without a qualified tool keeps its measure and states the missing capability. Deterministic tests stand a compiled stand-in in for Node, and real-tool tests run an installed Node, npm, and native pnpm. A qualification on macOS and on Linux runs those real-tool tests without a skip. No test installs a tool or touches a user's cache. The stores guide and the maintenance guide state the discovery, the supported installation locations, and their limits.
  - Rationale: Outside every project, a trim of such a store fails, so the store grows without a bound, and a store's measure cannot wait for a tool that may never return.
- [ ] **conan-eviction**: The eviction of Conan's packages (#199, PIT-260)
  - After: conan-contract, safeguards
  - Outcome: The scheduled maintenance and an approved saved plan bring `conan.cache` toward its budget, as the decision of **conan-contract** states. Each removal passes the boundary of **safeguards**, and the store reports a deficit where no further entry may leave.
  - Scope: The Conan adapter in `stores.rs`, the store's discovery in `development.rs`, and the stores guide. The task covers the versions and layouts of Conan that the decision qualifies. Discovery binds the store's scope to the package store and database that Conan uses, and the measures before and after an eviction read that store. A version or a layout that the decision does not qualify refuses the eviction and names its reason.
  - Acceptance: The tests that the decision names pass on each qualified version, among them an interruption during a removal and a concurrent Conan operation. On each qualified version, a disposable cache shows, through Conan itself, that Conan resolves each remaining package and rebuilds an evicted revision, and that a retry after an interrupted removal completes.
  - Rationale: Conan's clean keeps every package, so a few large binaries hold the store beyond its budget.
- [ ] **docker-plans**: Docker's trims in a saved plan (PIT-261)
  - After: safeguards
  - Outcome: A saved plan's trim of Docker runs only against the engine, the builder, and the images or volumes that the plan inspected, or the apply refuses it.
  - Scope: The Docker adapter in `stores.rs`. A saved plan that names particular images or volumes never runs a broad prune, since other entries can fall unused after the inspection. Each volume's identity must match the volume that the plan inspected, and Docker's structured metadata, not a displayed label, marks a volume anonymous. Where Docker cannot guarantee an identity or exclude a concurrent change, the apply refuses that operation.
  - Acceptance: A design review records its outcome. Tests cover a switched context, and another builder on the same engine for a trim of the build cache. Further tests cover an image or a volume that fell unused after the plan, a lookalike label, and a reused volume name. Each leaves its entries.
  - Rationale: Docker's prunes select their entries at the moment they run, so a saved plan cannot bind them without naming each entry.
