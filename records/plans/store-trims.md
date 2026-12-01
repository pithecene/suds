---
plan: store-trims
---
# Store Trims

A workstation can stay at `hard` pressure while its disk holds ample free
space, because a store's trim cannot bring the store within its budget. Two
gaps cause it. The shim that mise writes refuses to run a program that only
a project pins, so the scheduled trim of such a store never starts (#200).
Conan's trim keeps every package, so its store stays beyond its budget even
when a later revision supersedes much of what it holds (#199).

The tasks follow the escalation of 1 December 2026, and each issue's number
appears in its task. The units of a schedule that an earlier release placed
follow the owner's direction in #121, a command that updates the installation
and writes the units again. This plan does not take that work.

## Gate

The task **pinned-programs** starts once the owner merges this plan, and
each later task starts after the task that its `After` names. Each trim stays
the store's own program's, as AGENTS.md requires.

The task **conan-revisions** removes a superseded package revision under the
standing approval. Conan resolves the latest binary of each package by
default, so no ordinary build reads a superseded one. A command that names a
superseded revision in full, such as `conan cache path` or `conan upload` of
that revision, finds it gone afterwards. The owner's merge of this plan
accepts that loss for the unattended trim.

## Open Decision

The second item of #199 asks for the removal of Conan packages that no build
used within a set time, through `conan remove --lru`. AGENTS.md forbids a
removal because of age alone, and decision 0002 lets a shared store leave by
its budget. That removal therefore needs the owner's decision before any
plan takes it. A plan that takes it would at least bind the removal to the
package revisions that a person inspected, and keep each revision that no
longer qualifies at the run. It would select candidates only in a store
beyond its budget, and it would state the cutoff that Conan proved each
revision met, since Conan reports no last use.

## Tasks

- [ ] **pinned-programs**: A store's program that only a project pins (#200)
  - Outcome: The scheduled maintenance runs the trim of a store whose program mise installed and only a project pins, such as Conan.
  - Scope: The resolution of each store's program in `stores.rs`. When the shim names no version outside a project, Suds runs the program from its installation's own path, never through `mise exec`, which can install a missing tool. A sole installed version runs. With several, Suds runs the newest installed version that handles the layout of the measured store, and it refuses with a stated reason when no installed version handles it. The run's record names the program that ran. A program that mise did not install keeps its resolution.
  - Acceptance: Tests cover a shim that refuses outside a project, a sole installed version, and two installed versions against the measured layout. Further tests cover an installation that disappears after resolution, which then installs nothing, a program that no version manager installed, and an absent mise. The stores guide drops its limitation.
  - Rationale: A scheduled run starts outside every project, so each trim of such a store fails, and the store grows without a bound.
- [ ] **trim-report**: A trim that cannot start or cannot reach its budget (#199, #200)
  - After: pinned-programs
  - Outcome: The summary of `suds maintain`, its JSON, and the reading of `suds pressure` name each trim that could not start, apart from a trim that freed nothing. They also name each store that its trim left beyond its budget, and the largest entries that hold its space.
  - Scope: The report of a maintenance run and the pressure reading's sources. The reading gains an additive field under the Pressure Compatibility section of decision 0008, and no trim changes.
  - Acceptance: Tests cover a trim whose program refuses to start, a trim that freed nothing, and a store that stays beyond its budget. Each reads apart in the summary and the JSON, and a later `suds pressure --format json` names it without a new observation and without a change of level.
  - Rationale: A trim that never started reads today as a trim that freed nothing, so no report shows why a store stays beyond its budget.
- [ ] **conan-revisions**: Superseded binaries of a Conan package (#199)
  - After: trim-report
  - Outcome: The trim of `conan.cache` also removes each package revision that a later revision of the same binary supersedes within its recipe revision, through Conan's own `conan remove`.
  - Scope: The Conan trim in `stores.rs` and the stores guide. The selector names the package-revision position, and the task verifies that position against a fixture of the installed Conan rather than against its help text. The trim runs only when Conan's effective local store is the store that Suds measured, and it refuses when Conan's settings place its packages elsewhere.
  - Acceptance: Tests use a fixture of Conan's cache that holds one package ID under two recipe revisions. A superseded binary leaves, and the newest binary within each recipe revision stays. Further tests show that a redirected store refuses the trim and that a Conan without the selector runs the earlier trim alone.
  - Rationale: The current trim keeps every superseded binary, so a few large packages hold the store beyond its budget.
