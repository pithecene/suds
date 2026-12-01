# 0008 Reconciled Measurement

Status: Proposed (2026-12-01). The owner approves or rejects the decision as
a whole, and an independent review of this design, or the owner's waiver of
one, comes before any task that changes production code. This decision changes no
contract of Bosun.

## Context

The command `suds maintain` measures the arena in slices of a bounded budget. The cursor
of a multi-slice pass keeps one accumulated total, and a later slice adds its
own bytes to it without measuring again a checkout that an earlier slice
completed (`crates/suds-core/src/maintain.rs`, `accumulated_usage_bytes`). A
checkout that changes between two slices therefore keeps its old bytes in the
complete reading. The tests of `crates/suds-core/tests/stale_total.rs`
reproduce it for a deletion, a path replacement, and removals after two
partial slices. In the deletion case the excess equals the removed bytes.

The current policy, which this decision keeps unless it says otherwise:

- The level is the higher of two levels. One compares the arena's usage with
  its ceiling, and the other compares the used share of the filesystem that
  holds the first root (`crates/suds-core/src/pressure.rs`). Without both
  figures of that filesystem, the second level counts as normal.
- The arena's usage sums the unclassified contents of each workspace, each
  checkout with its build state, and each store that Suds measured. It
  leaves out the container engine's own storage, and a store that is absent
  or unreadable adds nothing.
- Soft starts at 80 percent and hard at 95 percent.
- A level rises immediately. It falls only after complete readings below the
  held level span 300 seconds, and an incomplete reading below the held level
  keeps it.
- `observed_at` is the time of the reading's last slice, not the age of its
  evidence.
- The state directory is `~/Library/Application Support/Suds` on macOS, and
  `$XDG_STATE_HOME/suds`, where that variable holds an absolute path, or
  `~/.local/state/suds` on Linux (`crates/suds-core/src/state.rs`). The
  settings name the roots, and the environment resolves each store's path.

Bosun admits work on this reading. Its STORAGE §5.1 accepts a
`suds.pressure/v1` reading whose `observed_at` lies within `storage.max_age`,
partial readings included, and starts no governed work on a stale, missing,
invalid, or unavailable one. It shares one observation request for each
resolved Suds state.

## Decision

1. **The identity of a measurement state.** Suds keeps one authoritative
   measurement state for each identity, which combines the host, the
   account, the resolved state directory, and the effective scope. The
   effective scope holds the roots, the location of each store that the
   settings or the environment name, the identities of the mounts and
   subvolumes, and the provider with its accounting version. A store that
   discovery finds inside a root, such as a machine, joins the scope as a
   member and changes no identity. Two runs whose environments resolve a
   named store to different paths therefore hold different states, and so do
   two sessions whose state directories differ. Each host writes only beneath its own
   part of the state directory, so hosts that share a home never overwrite
   each other's state. The inventory and the coordinator of observations use
   this one state and its one persistence boundary, and neither designs a
   store of its own. A state of another identity counts as no evidence.
2. **Units.** The state holds one record for each measurement unit: a
   checkout with its build state, a store, a toolchain, a machine, and each
   workspace's unclassified contents. A record names the unit's stable key
   within the scope, its native path, its filesystem identity, its
   classification, its status, the start and the end of its observation, and
   its raw allocation facts.
3. **Metrics.** The arena's usage is the numerator that meets the ceiling. It
   counts the unique allocation that the effective scope's units reference,
   counted as decision 4 states, and it keeps the current usage's inclusions.
   Exclusive allocation counts the blocks that no reference outside a unit
   shares. Reclaimable bytes count what removing an eligible unit would free
   as the provider's evidence shows. Quota usage is the filesystem's own counter,
   and the volume's used space is its capacity less its free space. Only the
   arena's usage meets the ceiling. A metric whose provider cannot establish
   it reads as unknown, never as zero.
4. **Accounting.** The aggregate derives from the units' raw contributions
   every time. Hard-linked objects count once by their qualified filesystem
   and inode identity, and compatible allocation ranges count once by their
   union. Shared allocation leaves the aggregate only when its last measured
   reference leaves. Suds subtracts no discounted bytes, keeps no first-owner
   charge, and uses checked arithmetic. A provider that cannot establish a
   fact labels its method and its limits.
5. **Replacement.** A unit's new observation replaces its old one whole. A
   unit leaves the state only once Suds proves its absence, and Suds resolves
   each path relative to a descriptor that follows no link. A permission
   error, an I/O error, an unsupported capability, and a budget's stop each
   stay distinct from absence and from each other. The report and the
   persisted unit both keep that distinction, and none of them reads as zero.
6. **One generation commits together.** A generation commits the unit facts,
   the membership, the pending work, and the inputs of the pressure decision
   in one atomic step. Those inputs are each volume's physical sample with
   its time, the ceiling that applied, and the held level with its recovery
   state. Suds publishes a
   reading only from a committed generation, after its commit. A crash before
   the commit leaves the previous generation, and a crash after it derives
   the reading again from that generation, never from a replayed delta.
7. **Quality and freshness.** A reading's quality is exactly one of three.
   It is unknown while discovery of the scope stays incomplete, or when no
   unit holds a qualified observation. It is partial when discovery completed
   and at least one unit holds a qualified observation while at least one
   other lacks one, a dirty unit included. It is complete when discovery
   completed and every unit holds one. A scope that discovery proved empty is
   complete at zero, and the time of that proof serves as its evidence.
   Freshness is separate from quality. The freshness of a publication states
   when Suds produced the reading. The freshness of its measurement states the
   age of its oldest qualified evidence, a unit's observation or a proof of an
   empty scope. A reading whose measurement exceeds the maximum age is stale
   whatever its quality.
8. **Transitions.** The thresholds stay at 80 and 95 percent. Fresh qualified
   arena evidence, or a fresh physical sample of a volume, raises the level
   immediately, and a lower bound suffices to raise it. A fall needs both
   signals at each of its readings. The arena's evidence must be complete and
   fresh, and its value exact or a qualified upper bound below the held
   level's threshold, since a lower bound proves a rise and never a fall.
   Every relevant volume needs a valid physical sample below that threshold,
   taken after the previous reading's publication. A missing or old physical
   sample blocks a fall and raises no level. The fall needs two distinct
   readings across the recovery gap: two generations, where the later one's
   arena evidence and physical samples both follow the earlier one's
   publication. Republishing one generation therefore counts once, and so
   does refreshing the arena alone. A disqualifying gap, a regression, a
   change of scope or ceiling, or contrary evidence between the readings
   restarts the recovery, and so does a boot, a sleep, or a clock change that
   breaks continuity. Unknown never maps to normal, and it implies nothing
   about safety.
9. **The shared projection.** Readers that know only the base fields of
   `suds.pressure/v1` keep their file: Suds writes it at its current path
   while it holds the maintenance lock. Once the new writer is active, those base fields state an
   admission projection: the most restrictive level on which a reader may
   act. The projection is the reading's own level when the reading is
   eligible by Pressure Compatibility. Otherwise it is `hard` with `complete`
   false. Its evidence time then comes from the newest physical sample, or
   from the publication when Suds holds no sample. Those cases are a stale, dirty, or
   unknown reading, a first discovery at a physical `hard` before any unit
   qualifies, another identity's writer at the same path, and an unavailable
   identity of the host. Suds writes the restrictive projection before it
   commits the generation that invalidates the previous evidence, so a crash
   between the two leaves a projection that holds work. Each reader then fails
   closed. A reader that applies STORAGE §5.1 holds work, and an older Suds
   after a rollback starts from a held `hard`, which it leaves only through its
   own recovery. Suds never removes the file, so no rollback starts from a
   missing level.
10. **Suds' own readers.** `suds pressure` prints the last publication with its
    quality and both freshnesses. Both windows draw the shared model of
    decision 0005, which states unknown, partial, stale, and missing evidence
    in words, and neither window interprets the inventory itself. A reading
    from an older writer without quality fields reads as of unknown quality,
    with its level and its time as written.
11. **Migration.** A new state never imports the cursor's scalar total. An
    upgrade migrates by a fresh discovery and keeps the held level, marked
    stale, until evidence qualifies. The new writer keeps the projection at
    the current path by decision 9, so a rollback hands the older release a
    level that the new contract allows, or a held `hard`. The older release ignores
    the inventory.
12. **Authority.** No inventory, estimate, or notification authorizes a
    removal, and each removal keeps its verification at execution.

## Invariants in the Current Code

The plan `reconciled-measurement` defines each invariant. The column for
Bosun states what its STORAGE §5.1 relies on, or that the invariant is
internal to Suds.

| Invariant | Current code | Bosun's contract |
| :--- | :--- | :--- |
| I01 Order independence | Unverified in general: `gates.rs` and `bounded_helpers.rs` match single-pass totals for particular stable partitions | Internal |
| I02 Idempotence | Unsupported: the cursor holds no unit commit to replay | Internal |
| I03 Local replacement | Fails: a completed unit keeps its bytes in the scalar total after it changes | Internal, and its failure reached Bosun as the stale total |
| I04 Membership | Fails: first-seen deduplication charges shared allocation to one unit | Internal |
| I05 Coverage | Partly: `inspects_overlapping_roots_once` covers duplicate and nested roots, and nothing covers aliases, overlap of a root with a store, or a status per category | Internal |
| I06 Freshness | Fails: `observed_at` is the last slice's time | Relies on it: §5.1 judges age by `observed_at` alone |
| I07 Durability | Partly: the cursor and the reading persist apart, and the reading publishes before the cursor | Internal |
| I08 Scope integrity | Partly: the scan checks each path's own entry with `symlink_metadata`, but resolves no path relative to a descriptor and verifies no completed path at commit | Relies on the state's identity: §5.1 shares one request per resolved state |
| I09 Errors | Partly: a run's report counts every traversal error but keeps the path and reason of only the first ten, the cursor keeps only a boolean, and the usage omits absent and unreadable stores | Internal |
| I10 Bounded work | Partly: entries, time, and helpers stay bounded and reported, but Linux extent pages and the cursor's serialization check no budget | Internal |
| I11 Progress | Partly: the bound for each directory defers an oversized one and counts it, but an unfinished checkout returns to the queue by its path, so a later slice measures its start again | Internal |
| I12 Pressure | Partly: an incomplete reading never lowers the level, but a complete reading can rest on old evidence, and a missing physical figure counts as normal | Relies on it: §5.1 accepts partial readings because none lowers a level |
| I13 Authority | Holds: each removal verifies at execution | Relies on it: no reading authorizes Bosun to remove |
| I14 Portability | Partly: APFS and Linux providers differ in their limits, and the reading states none | Internal |

## Settled Values

The owner approves or rejects this decision as a whole. Each value comes
from a default that the code already holds or from the baseline, whose
measurements stay outside the repository.

- **Maximum age of qualified evidence: 2,100 seconds.** That is the default
  interval of `suds schedule`, 30 minutes, plus one run's deadline of 300
  seconds, so evidence turns stale when one scheduled run fails to refresh
  it.
- **Recovery gap: 300 seconds**, the current transition period and the
  default `storage.max_age` of Bosun's reader.
- **Estimated providers.** A provider may raise `hard` only when its method
  yields a lower bound of the allocation. A provider that can overcount,
  such as one that charges a partly diverged clone group in full, raises at
  most `soft` until an exact provider confirms. A fresh physical sample
  raises `hard` on its own.
- **The store's form: one staged file for each generation**, written through
  the existing staged-file pattern and renamed into place, so a generation
  commits by one rename. The task **inventory** measures its size and sets
  its limit.
- **Resource envelope: 300 seconds, 5,000,000 entries, and 256 helper
  launches per run**, the current budget, as a limit that the new
  implementation must meet. The tasks **refresh** and **inventory** each
  measure a run against it, the persistence of a generation included, and the
  baseline measured only the current cursor.
- **The host's identity: the platform's machine identifier**, never the
  host's name, which two hosts can share. On macOS Suds reads the hardware UUID
  through an interface that needs no `unsafe` code, which the task
  **observation-coordination** establishes. On Linux it reads `/etc/machine-id`, and this
  decision is the explicit capability that authorizes that one read of a
  file's contents. When Suds cannot obtain the identifier, it shares no state
  and writes the restrictive projection of decision 9.

### Pressure Compatibility

On the owner's direction, Suds extends `suds.pressure/v1` additively, and
Bosun's released reader ignores fields that it does not know.

- **The added fields.** `semantics` names the contract that the other added
  fields follow, and a writer under this decision sets it to `reconciled`.
  `published_at` states when Suds produced the reading. `observed_at` then
  states the time of the reading's oldest qualified evidence, which is the
  measurement's freshness. `quality` states decision 7's quality,
  `generation` the generation, and `host` and `scope` the identity of
  decision 1. A reader applies the meanings of this section only when
  `semantics` holds `reconciled` and the identity matches its own, and it
  reads every other document as today.
- **Eligibility.** A reading is eligible when its quality is complete, its
  evidence is fresh, and its identity matches the reader's. A partial,
  unknown, stale, or foreign reading is ineligible, and an ineligible reading
  starts no governed work. This replaces the eligibility that Bosun's
  STORAGE §5.1 grants every partial reading today. What a reader does with an
  eligible reading at `hard` stays Bosun's choice, such as its setting
  `storage.hard`.
- **Upgrade sequence.** First, a Bosun release whose reader applies this
  eligibility reaches every consumer on the host. Second, a Suds release
  writes the added fields without `semantics`, while it keeps today's
  meaning of each base field. Third, the task **consumers** verifies each
  consumer's release on the host. Only then does Suds set `semantics` and
  write the admission projection of decision 9. A fixture runs the sequence
  with the pinned Bosun release, a compatible one, and a rollback at each
  step. The fixture also covers a pass whose first slice is old at the
  second step.
- **A reader older than STORAGE §5.1.** Such a reader, like Bosun 0.33.0,
  admits work on a stale reading below `hard` whatever the writer does, today
  as after this decision. The projection of decision 9 holds it while Suds
  runs, and the task **consumers** makes a reader that applies §5.1 the
  floor for each consumer. Once Suds stops writing, a reading that was
  eligible ages, and such a reader can still admit work on it. This decision
  leaves that limit as it stands today.

## Alternatives

- **Restart the pass when a completed checkout disappears.** Churn on a
  workstation never stops, so a pass may never complete, and the probes grow
  with the checkouts.
- **Subtract a removed unit's bytes from the scalar total.** First-seen
  deduplication charged shared allocation to one unit, so the subtraction
  removes bytes that another unit still references.
- **Charge each clone in full.** Shared blocks then count more than once, so
  the total overstates the allocation in scope and can cross a threshold
  that the arena never reached.
- **Recover only through a single complete pass.** A pass on a large arena
  outlasts the run's budget, so the level would never fall.

## Consequences

- Each tool that reads the state, the windows included, reads it through
  the shared model, which the inventory's format defines.
- The coordinator of observations and the inventory depend on this decision,
  and neither starts before the owner approves it.
- A reading can stay partial for longer than today, and its quality then
  says so, rather than a complete reading that hides old evidence.
- Bosun's STORAGE §5.1 and CONFIG amend in the plan's task
  **observation-contract**, which follows this decision, and the task
  **consumers** keeps the new writer disabled until a compatible Bosun reader
  merges.
