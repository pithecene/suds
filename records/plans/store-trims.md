---
plan: store-trims
---
# Store Trims

A workstation can stay at `hard` pressure while its disk holds ample free
space, because a store's trim cannot bring the store within its budget. Three
gaps cause it. The scheduled maintenance skips the trim of every store whose
program runs outside Suds, since no bound held such a program, so only
Suds' own eviction of Go's cache runs. The shim that mise writes refuses to
run a program that only a project pins, so even an attempted trim of such a
store fails (#200). Conan's trim keeps every package, so its store stays
beyond its budget even when a later revision supersedes much of what it
holds (#199).

The tasks follow the escalation of 1 December 2026, and each issue's number
appears in its task. The units of a schedule that an earlier release placed
follow the owner's direction in #121, a command that updates the installation
and writes the units again. This plan does not take that work.

## Gate

The task **bounded-trims** starts once the owner merges this plan, and each
later task starts after the task that its `After` names. Each trim stays the
store's own program's, as AGENTS.md requires.

The task **conan-revisions** removes a superseded package revision under the
standing approval. Conan resolves the latest binary of each package by
default, so a new resolution reads no superseded one. Two kinds of use lose
it. A command that names a superseded revision in full, such as `conan cache
path` or `conan upload` of that revision, finds it gone. A build that Conan
configured before the removal, such as one whose `CMakeDeps` files name the
old package's folder, needs a new `conan install` and a new configuration.
The owner's merge of this plan accepts both losses for the unattended trim.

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

- [ ] **bounded-trims**: Store trims within the bounds of maintenance
  - Outcome: The scheduled maintenance can run the trim of a store whose program runs outside Suds, within the run's deadline, its cancellation, and its budget of launches, and it records each trim's outcome. The task admits no store itself, and each later task that admits one states the checks that the store needs.
  - Scope: `maintain.rs` and the store trims of `stores.rs`. Each admitted trim runs through the bounded helper runner that maintenance gives Git, so a trim that outlasts the deadline or meets a cancellation stops, and its record says so. A trim never launches when its store lies beneath a checkout that a client registered and has not released, or when such a checkout lies beneath its store. The run takes the registry's coordination lock, as the executor of a reclaim plan does, and holds it from its last reading of the registry until the trim's program exits. Docker stays outside this task, since its measurement runs unbounded and its engine can be remote. A pass that needs more than one slice trims no store, as today. `suds stores --apply` keeps its behavior.
  - Acceptance: Tests drive `suds maintain` with a stand-in program for an admitted store. They show a trim that runs, a trim that outlasts the deadline, a cancelled trim, and a trim that the budget of launches refuses. Further tests show a store beneath a registered checkout, a registered checkout beneath a store, and a registration that races the trim, and no trim of them launches while the client holds its checkout. The safeguard tests in `tests/bounded_helpers.rs` keep passing, and a store that no task admitted stays skipped.
  - Rationale: Maintenance skips each such trim today because nothing bounded its program, so no scheduled run trims any store but Go's.
- [ ] **pinned-programs**: A store's program that only a project pins (#200)
  - After: bounded-trims
  - Outcome: A trim runs a program that mise installed and only a project pins, such as Conan, from a directory outside every project.
  - Scope: The resolution of each store's program in `stores.rs`. When the shim names no version outside a project, Suds runs the program from its installation's own path, never through `mise exec`, which can install a missing tool. Among one installation or several, Suds runs the newest version that handles the layout of the measured store. It refuses with a stated reason when no installed version handles that layout. A program can start a runtime through the search path, as pnpm's launcher starts Node. Such a program runs with a search path that holds the selected runtime's directory and no other place of that runtime. Without an installed runtime, Suds refuses. The run's record names each program that ran. A program that mise did not install keeps its resolution.
  - Acceptance: Tests cover a shim that refuses outside a project, a sole compatible version, a sole incompatible version, and two versions against the measured layout. Further tests cover a launcher whose runtime only a project pins, and a runtime that disappears after resolution while another stands on the host's search path. Others cover an installation that disappears after resolution, a program that no version manager installed, and an absent mise. No test installs a tool. The stores guide drops its limitation, and the maintenance guide states that a launcher runs with the selected runtime alone on its search path.
  - Rationale: A scheduled run starts outside every project, so each trim of such a store fails, and the store grows without a bound.
- [ ] **conan-scope**: The scheduled trim of Conan's store (#199, #200)
  - After: pinned-programs
  - Outcome: The scheduled maintenance admits the trim of `conan.cache`, and each Conan command acts on the store that Suds measured alone.
  - Scope: The Conan adapter in `stores.rs`. Suds measures `CONAN_HOME`, and Conan keeps its packages in that home's `p` directory unless its configuration places them elsewhere. Before each Conan command, Suds asks Conan for its effective `core.cache:storage_path` through a bounded query that changes nothing, and it refuses when the query fails or names a place other than the measured home's `p`. Suds then checks that the package folders and the build folders lie beneath that directory, without a symbolic link and without a mount point. The trim refuses otherwise and names the reason.
  - Acceptance: Tests use a Conan home in the default layout, which trims under `suds maintain`. Four cases refuse the trim before any mutating Conan command runs: a redirected package store, a failed query, a linked build root, and a mount point that the survey reports beneath a build folder. Each leaves the outside contents.
  - Rationale: Conan's clean deletes beneath the store's build folders, including folders that its database does not list, so a check of the database alone does not confine it.
- [ ] **trim-report**: A trim that cannot start or cannot reach its budget (#199, #200)
  - After: conan-scope
  - Outcome: The summary of `suds maintain`, its JSON, and the reading of `suds pressure` name each trim that could not start, apart from a trim that freed nothing. They also name each store that its trim left beyond its budget, and the largest entries that hold its space, and a pass whose slices left the trims unrun.
  - Scope: The report of a maintenance run and the pressure reading's sources. The reading gains an additive field under the Pressure Compatibility section of decision 0008, and no trim changes.
  - Acceptance: Tests cover a trim whose program refuses to start, a trim that freed nothing, a store that stays beyond its budget, and a sliced pass. Each reads apart in the summary and the JSON, and a later `suds pressure --format json` names it without a new observation and without a change of level.
  - Rationale: A trim that never started reads today as a trim that freed nothing, so no report shows why a store stays beyond its budget.
- [ ] **conan-revisions**: Superseded binaries of a Conan package (#199)
  - After: trim-report
  - Outcome: The trim of `conan.cache` also removes each package revision that a later revision of the same binary supersedes within its recipe revision, through Conan's own `conan remove`.
  - Scope: The Conan trim in `stores.rs` and the stores guide. The plan of a trim lists the clean and the removal as two commands, and the journal records the outcome of each. The checks of **conan-scope** run before the removal too. The selector names the package-revision position, and the task verifies that position against a fixture of the installed Conan rather than against its help text.
  - Acceptance: Tests use a fixture of Conan's cache. One recipe revision holds two package IDs, one of them in two revisions, and a second recipe revision holds the first package ID with a sole revision. Only the older revision of the pair leaves, and a Conan without the selector runs the clean alone. A further test replaces a package folder with a link after the clean, and the removal never launches and leaves the outside contents.
  - Rationale: The current trim keeps every superseded binary, so a few large packages hold the store beyond its budget.
