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
keeps every package, so its store stays beyond its budget even when a later
revision supersedes much of what it holds (#199).

The tasks follow the escalation of 1 December 2026, and each issue's number
appears in its task. The units of a schedule that an earlier release placed
follow the owner's direction in #121, a command that updates the installation
and writes the units again. This plan does not take that work.

## Gate

The task **pinned-programs** starts once the owner merges this plan, and each
later task starts after the task that its `After` names. Each trim stays the
store's own program's, as AGENTS.md requires.

Every trim in this plan runs from `suds stores --apply`, after a person
inspects its plan, as each store's trim does today. The scheduled
maintenance reports a store beyond its budget and leaves its trim to that
person.

The task **conan-revisions** removes a superseded package revision. Conan
resolves the latest binary of each package by default, so a new resolution
reads no superseded one. Two kinds of use lose it. A command that names a
superseded revision in full, such as `conan cache path` or `conan upload` of
that revision, finds it gone. A build that Conan configured before the
removal, such as one whose `CMakeDeps` files name the old package's folder,
needs a new `conan install` and a new configuration. A person who applies the
plan accepts both losses, and the plan states them.

## Open Decisions

The owner decides two matters before any plan takes them.

The first is a trim that the scheduled maintenance runs without a person,
through a program outside Suds. Such a program decides its own reach, and
Suds cannot confine it from outside. The review of this plan found four such
reaches. Conan's clean also empties its temporary tree. Conan writes and
migrates its home even to answer a query of its configuration, and the
configuration can change between a query and the trim. A bind mount on one
device escapes detection on Linux before 5.8, and a checkout registered
through a linked parent escapes a comparison of paths.
An unattended trim would need either a program that Suds can confine, or an
eviction that Suds performs itself, as decision 0007 does for Go.

The second, which #199 requests, is the removal of Conan packages that no
build used within a set time, through `conan remove --lru`. AGENTS.md forbids a
removal because of age alone, and decision 0002 lets a shared store leave by
its budget. A plan that takes it would bind the removal to the package
revisions that a person inspected. It would select candidates only in a store
beyond its budget, and state the cutoff that Conan proved each revision met.

## Tasks

- [ ] **pinned-programs**: A store's program that only a project pins (#200)
  - Outcome: `suds stores --apply` runs the trim of a store whose program mise installed and only a project pins, such as Conan, from a directory outside every project.
  - Scope: The resolution of each store's program in `stores.rs`. When the shim names no version outside a project, Suds runs the program from its installation's own path, never through `mise exec`, which can install a missing tool. Among one installation or several, Suds runs the newest version that handles the layout of the measured store. It refuses with a stated reason when no installed version handles that layout. A program can start a runtime through the search path, as pnpm's launcher starts Node. Such a program runs with a search path that holds the selected runtime's directory and no other place of that runtime. Without an installed runtime, Suds refuses. The plan names each program that its trims run, and a program that mise did not install keeps its resolution.
  - Acceptance: Tests cover a shim that refuses outside a project, a sole compatible version, a sole incompatible version, and two versions against the measured layout. Further tests cover a launcher whose runtime only a project pins, and a runtime that disappears after resolution while another stands on the host's search path. Others cover an installation that disappears after resolution, a program that no version manager installed, and an absent mise. No test installs a tool. The stores guide drops its limitation, and the maintenance guide states that a launcher runs with the selected runtime alone on its search path.
  - Rationale: Outside every project, `suds stores --apply` fails each trim of such a store, so the store grows without a bound.
- [ ] **trim-report**: A store beyond its budget and the trim left to a person (#199, #200)
  - After: pinned-programs
  - Outcome: The summary of `suds maintain`, its JSON, and the reading of `suds pressure` name each store beyond its budget, the largest entries that hold its space, and the trim that the run left to a person. The report of `suds stores --apply` names each trim that could not start, apart from a trim that freed nothing.
  - Scope: The reports of both commands and the pressure reading's sources. The reading gains an additive field under the Pressure Compatibility section of decision 0008, and no trim changes.
  - Acceptance: Tests cover a store beyond its budget under `suds maintain`, a trim whose program refuses to start, and a trim that freed nothing. Each reads apart in its report and its JSON, and a later `suds pressure --format json` names the store without a new observation and without a change of level.
  - Rationale: Nothing today tells a person that a store stays beyond its budget, or that a trim never started rather than freed nothing.
- [ ] **conan-revisions**: Superseded binaries of a Conan package (#199)
  - After: trim-report
  - Outcome: The plan of `suds stores` for `conan.cache` also lists the removal of each superseded package revision, and its apply runs that removal through Conan's own `conan remove`. A later revision of the same binary within the same recipe revision supersedes a revision.
  - Scope: The Conan trim in `stores.rs` and the stores guide. The plan lists the clean and the removal as two commands, with the revisions that the removal names and the losses that the gate states. The journal records the outcome of each command. The selector names the package-revision position, and the task verifies that position against a fixture of the installed Conan rather than against its help text. The apply runs only the revisions that the plan named, and it keeps each revision that no longer matches the plan.
  - Acceptance: Tests use a fixture of Conan's cache. One recipe revision holds two package IDs, one of them in two revisions, and a second recipe revision holds the first package ID with a sole revision. Only the older revision of the pair leaves. A revision that changed after the plan stays, and a Conan without the selector runs the clean alone.
  - Rationale: The current trim keeps every superseded binary, so a few large packages hold the store beyond its budget.
