---
plan: store-trims
---
# Store Trims

A workstation can stay at `hard` pressure while its disk holds ample free
space, because a store's trim cannot bring the store within its budget. Two
gaps cause it. The shim that mise writes refuses to run a program that only
a project pins, so the scheduled trim of such a store never starts (#200).
Conan's trim keeps every package, so its store stays beyond its budget even
when a later revision supersedes most of what it holds (#199).

The tasks follow the escalation of 1 December 2026, and each issue's number
appears in its task. The units of a schedule that an earlier release placed
follow the owner's direction in #121, a command that updates the installation
and writes the units again. This plan does not take that work.

## Gate

The tasks **pinned-programs**, **trim-report**, and **conan-revisions** start
once the owner merges this plan. Each trim stays the store's own program's,
as AGENTS.md requires. The task **conan-unused** waits on the owner's
decision, because AGENTS.md forbids a removal because of age alone.

## Tasks

- [ ] **pinned-programs**: A store's program that only a project pins (#200)
  - Outcome: The scheduled maintenance runs the trim of a store whose program mise installed and only a project pins, such as Conan.
  - Scope: The resolution of each store's program in `stores.rs`, through the adapter of mise. When the shim names no version outside a project, Suds runs the program through `mise exec` with an installed version, or through that installation's own path, and the run's record names which. A program that mise did not install keeps its resolution.
  - Acceptance: Tests cover a shim that refuses outside a project, an installed version that runs through mise, a program that no version manager installed, and a mise that is absent. The stores guide drops its limitation.
  - Rationale: A scheduled run starts outside every project, so each trim of such a store fails, and the store grows without a bound.
- [ ] **trim-report**: A trim that cannot start or cannot reach its budget (#199, #200)
  - After: pinned-programs
  - Outcome: The summary of `suds maintain` and the sources of the pressure reading name each trim that could not start, apart from a trim that freed nothing, and each store that its trim left beyond its budget, with the largest entries that hold its space.
  - Scope: The report of a maintenance run and its JSON, and the pressure reading's sources. No trim changes.
  - Acceptance: Tests cover a trim whose program refuses to start, a trim that freed nothing, and a store that stays beyond its budget, and each one reads apart in the summary and in the JSON.
  - Rationale: A trim that never started reads today as a trim that freed nothing, so no report shows why a store stays beyond its budget.
- [ ] **conan-revisions**: Superseded revisions of a Conan package (#199)
  - After: trim-report
  - Outcome: The trim of `conan.cache` also removes each package revision that a later revision of the same package supersedes, through Conan's own `conan remove`.
  - Scope: The Conan trim in `stores.rs` and the stores guide. The trim keeps the latest revision of each package, and it keeps every package that no later revision supersedes. The task reads the command's form from the installed Conan, as Suds reads the trims of other programs.
  - Acceptance: Tests with a fixture of Conan's cache show that a superseded revision leaves, that the latest revision and each sole revision stay, and that a Conan without the command's form runs the earlier trim alone.
  - Rationale: Conan never reads a superseded revision again, yet the current trim keeps it, so a few large packages hold the store beyond its budget.
- [ ] **conan-unused**: Packages that Conan has not used for a time (#199)
  - After: conan-revisions
  - Outcome: A decision states whether Suds plans the removal of Conan packages that no build used within a set time, through `conan remove --lru`, as a step that a person approves.
  - Scope: A decision in `docs/decisions/`, and the step only if the decision admits it. The next build of a removed package can take hours.
  - Acceptance: The owner approves the decision. If it admits the step, tests show that the step runs only on a person's approval and that the plan names each package and its last use.
  - Rationale: AGENTS.md forbids a removal because of age alone, and a package that no revision supersedes can still exceed the store's budget.
