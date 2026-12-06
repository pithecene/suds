# 0008 Reconciled Measurement

Status: Accepted (2026-12-01). The owner approved the decision as a whole.
The owner kept an independent review of this design required before any
task that changes production code. That review passed on 2026-12-05, on the
amendments of decision 4 and with its reference calculation. This decision
changes no contract of Bosun.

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
   its raw allocation facts. The key names the root or the store's
   location that holds the unit, and the unit's canonical path relative to
   it in the platform's own bytes. Two roots that each hold a path of one
   name thus keep two keys, and a path that is no text keeps its key.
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
   - **Two identities.** An object's identity qualifies its inode number by
     the namespace that numbers it, which on Btrfs is one subvolume. An
     allocation's identity lies in an allocation domain, the space in which
     a provider's allocation evidence is comparable, which on Btrfs spans
     every subvolume of one filesystem. The two never stand for each other.
   - **Continuity.** An observation of an object carries the inode's change
     time, and Suds claims no generation that a platform does not offer. An
     identity outlives no reuse of its number. A reused number whose change
     time and allocation both equal the earlier object's reads as that
     object, and each provider states this limit.
   - **Evidence.** A contribution states what its provider proved, and
     every count is of distinct allocated bytes. A provider counts each
     allocated byte of an object in one form of evidence alone, so a mapped
     extent that it proved private adds no unshared bytes. Unshared bytes have no
     other reference. A mapped extent has a place in its domain. A
     whole-allocation equivalence states that every member of one group
     holds the same allocation, and a provider states one only where it
     proves that. An equivalence names no place, so Suds encodes no group as
     an extent at an invented address. A file holds its unestablished bytes,
     and their sharing within the domain stays open. Estimated bytes come
     from a method that proves no count, and an object's estimate stays
     with its identity. A file below a provider's size floor, an extent
     without a known place, and a file whose attributes the filesystem
     leaves out never yield unshared bytes. Each yields unestablished bytes
     where the provider proves the file's allocated count, and an estimate
     elsewhere. An encoded extent's length before compression and a delayed
     extent's length prove no allocated count.
   - **Bounds.** The aggregate is a lower and an upper bound. Evidence
     without a place, which is a group or unestablished bytes, may lie
     within the mapped extents or within other such evidence of its domain.
     One object counts each byte in one form, so its mapped extents, its
     group's bytes, and its unestablished bytes add up to one proven piece.
     An object that maps 60 MiB and holds 40 MiB of open sharing thus
     proves 100 MiB. A domain's identified figure is therefore its
     objects' unshared bytes, plus the greater of its mapped union and its
     greatest object. Its lower bound is the greater of that figure and the
     largest object of a sum without identity. Its upper bound sums the
     unshared bytes, the mapped union, each group, and every unestablished
     byte. A group counts once where its members state one
     size. Members that state unequal sizes establish no equivalence: each
     member's bytes then read as unestablished, and Suds queues a refresh
     of their observing units. Unshared bytes of no file object add to both
     bounds. Two files of 100 MiB whose
     sharing stays open thus bound the usage between 100 and 200 MiB. One
     estimate of any size, zero included, leaves the lower bound and
     removes the upper one.
   - **Certainty from the bounds.** The bounds are of the observed units.
     Where they agree, the observed allocation is exact. That value is the
     arena's usage under complete coverage, and under partial coverage it
     is the arena's lower bound alone. Where they differ, the reading states an interval and keeps
     both bounds, and each bound establishes what decision 7 gives a bound
     of its direction. The lower bound holds from partial coverage, since a
     missing unit only adds allocation. The upper bound covers the arena
     only under complete coverage, so it establishes nothing of a threshold
     before that. Where an estimate takes part, the reading states its
     proven lower bound as a lower bound. The estimate stays an unbounded
     estimate, the reading reports it apart, and no figure adds the two.
     Decision 8's thresholds and transitions stay unchanged.
   - **Conflicts.** Two observations of one object that differ in their
     change time or their allocation conflict, and Suds detects each
     conflict in the order of the identities. A conflict qualifies no
     aggregate. Reconciliation marks each unit that observes the object as
     dirty and queues its refresh. It keeps every other unit's observation,
     chooses no observation by its age, and reports no complete coverage
     while a dirty unit remains.
   - **The record and the live filesystem.** The bounds hold of the
     recorded observations taken together. Suds observes units at different
     times, so the record can describe a state that the filesystem never
     held. The bounds become a claim of the live filesystem only as far as
     decision 7 qualifies the evidence beneath them, and a known
     invalidation revokes that qualification. Two cases follow from the
     accounting itself. A hard link changes its object's change time. Where
     the two change times differ, two units that hold the object by
     identity conflict, and both refresh. Where the filesystem's clock gives
     both one time and both state one allocation, the two observations
     agree and the object counts once. A differing allocation conflicts
     under either clock.
     A clone changes nothing of its source. An observation of sharing whose
     partner the record holds by no place and no group therefore revokes
     the qualification of the unshared bytes that its domain recorded
     earlier, until their units refresh.
   - **Evidence without identity.** A provider may sum objects of one link
     each without their identities only as unestablished bytes. An object
     of such a sum may reach the record again by identity, after it gains
     a link or a clone, and its later observation may even prove its bytes
     unshared. The sum therefore joins the upper bound in full, and it
     raises the lower bound only where its largest object exceeds
     everything that the domain's identified objects prove, their unshared
     bytes included. Such an object thus loosens the upper bound and breaks
     neither bound. Two events trigger a refresh. An identified
     object arrives with a second link, or it arrives with sharing whose
     partner the record holds by no place and no group. Suds then queues
     every unit that holds such a sum in the object's allocation domain.
     The trigger names the domain because a clone's source may lie in
     another namespace.
     Unshared bytes without identity belong to no object that a link or a
     clone can reach, and a provider states them only where it proves that
     no other object holds them. A directory's own blocks are no such
     bytes while a provider cannot rule out a block that two directories
     name: they reach the record as an object with its identity, and their
     sharing stays open.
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
   the rename leaves the previous generation. A crash between the rename and
   the directory's sync can leave either complete generation, since each one
   is whole. Recovery then syncs the directory before it derives a reading
   from the generation that it finds. A crash after the commit derives the
   reading again from that generation, and no recovery replays a delta.
7. **Four dimensions of a reading.** A reading states its coverage, its
   freshness, its allocation certainty, and its eligibility, each apart from
   the others.
   - Coverage is unknown while discovery of the scope stays incomplete, or
     when no unit holds a qualified observation. It is partial when discovery
     completed and at least one unit holds a qualified observation while at
     least one other lacks one, a dirty unit included. It is complete when
     discovery completed and every unit holds one. A scope that discovery
     proved empty is complete at zero, and the time of that proof serves as
     its evidence.
   - Freshness has two limits that measure different things. The freshness
     of a publication is the age of `published_at`. The freshness of the
     evidence is the age of its oldest qualified evidence, which a unit's
     observation, a discovery of the scope's membership, or a proof of an
     empty scope supplies. Evidence whose age exceeds its limit is stale
     whatever the coverage.
   - Allocation certainty is exact, an interval, a lower bound, an upper
     bound, or an unbounded estimate, by the provider's method. An interval
     holds a lower and an upper bound, as decision 4 derives them, and each
     of the two establishes what a bound of its direction establishes. A qualified lower bound at
     or above a threshold establishes that level. A qualified upper bound
     below a threshold establishes that the arena lies below it. An exact
     value establishes both. A bound that straddles a threshold, or an
     unbounded estimate, establishes neither side of it.
   - Eligibility states whether the reading may admit governed work, with
     the reasons for an ineligible one, as Pressure Compatibility defines.
8. **Transitions.** The thresholds stay at 80 and 95 percent. Fresh arena
   evidence that establishes a higher level, by decision 7, raises the level
   immediately, and so does a fresh physical sample of a volume at that
   level. A fresh physical sample at `hard` stays authoritative on its own. A
   fall needs two distinct, qualified reconciliation results separated by the
   recovery gap. Each result has complete coverage and fresh evidence, and
   its arena evidence lies below the held level's threshold by an exact value
   or a qualified upper bound. A lower bound never proves a fall. Each result
   also carries a physical sample below that threshold for every relevant
   volume, and the later result samples each volume again after the earlier
   result. Between the two, the later result must add new reconciliation
   work: a discovery of the scope's membership and the refresh of the units
   that the queue chose.
   A unit whose observation stays qualified, fresh, and free of any known
   invalidation keeps it, so a fall never waits for Suds to measure every
   unchanged unit again. Republishing a generation, advancing a timestamp, or
   refreshing physical samples alone never counts as a second result. A
   missing or old physical sample blocks a fall and raises no level. A
   disqualifying gap, a regression, a change of scope or ceiling, or contrary
   evidence between the results restarts the recovery, and so does a boot, a
   sleep, or a clock change that breaks continuity. Unknown never maps to
   normal, and it implies nothing about safety.
9. **Compatibility invariants.** Every rollout and rollback between a writer
   under this decision and an older Suds writer or Bosun reader keeps seven
   invariants, through a crash and a power loss as well.
   - C1: No reader admits governed work on a reading that is stale,
     invalid, foreign, or ineligible by the rule that applies to that reading
     under Pressure Compatibility.
   - C2: Every reader recognizes a durable state as ineligible, and that
     state precedes each commit that makes the published reading unsafe. Such
     a commit invalidates evidence or changes an input of the policy, such as
     the ceiling.
   - C3: No writer, older or new, resumes from a level or a recovery state
     that this decision forbids, so a held `hard` stays held through a
     rollback.
   - C4: No reading crosses an identity of decision 1.
   - C5: A host activates the new meaning only when every writer and reader
     of its publications is compatible, including those on other hosts that
     share its home. Each reader's path of access, such as
     `suds pressure --format json` for Bosun, then returns what that reader's
     version can act on safely.
   - C6: Before a host activates, Suds prepares a generation whose reading
     is eligible under the new meaning, so activation stops no governed work
     on a healthy host. Where Suds cannot prepare one, the host holds
     admission explicitly, with a diagnosed reason, rather than admit work
     unsafely.
   - C7: The floor of a reader after activation is a Bosun release whose
     tested capabilities read the added fields with this eligibility. Each
     binary that a consumer on the host runs must meet that tested floor,
     whatever its release. Neither a specification's text nor a merged pull
     request establishes the floor. A downgrade below that floor is
     unsupported, so a host leaves activation before any reader below the
     floor runs there, as C5 requires in reverse. The guarantees of a
     rollback hold only for readers that enforce STORAGE §5.1. An older
     reader, such as Bosun 0.33.0, can admit work on a stale reading below
     `hard`, for example when it holds no earlier `hard`, whatever Suds
     publishes, today as after this decision. These invariants therefore
     exclude it.
   The plan's task **consumers** designs the protocol that keeps them: the
   paths, the activation gate, the handoff at a rollback, the states on the
   wire, and the durability of each file. It proves each invariant against a
   matrix of every writer's and reader's version, under `storage.hard` set to
   `wait` and to `proceed`.
10. **Suds' own readers.** `suds pressure` prints the last publication with its
    coverage, its certainty, its eligibility, and both freshnesses. Both windows draw the shared model of
    decision 0005, which states unknown, partial, stale, and missing evidence
    in words, and neither window interprets the inventory itself. A reading
    from an older writer without these fields reads as of unknown coverage,
    with its level and its time as written.
11. **Migration.** A new state never imports the cursor's scalar total. An
    upgrade migrates by a fresh discovery and keeps the held level, marked
    stale, until evidence qualifies. A rollback follows decision 9's
    invariant C3, and the older release ignores the inventory.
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

- **The evidence's limit: 2,100 seconds initially.** That is the default
  interval of `suds schedule`, 30 minutes, plus one run's deadline of 300
  seconds, so evidence turns stale when one scheduled run fails to refresh
  it. The value comes from the schedule, not from evidence that the whole
  inventory refreshes within it, and the task **refresh** establishes
  whether the inventory meets it. The limit of a publication stays the reader's
  `storage.max_age`.
- **Recovery gap: 300 seconds**, the current transition period and the
  default `storage.max_age` of Bosun's reader.
- **Allocation certainty** follows decision 7. A provider yields an upper
  bound only with proof that its method cannot undercount, and a lower bound
  only with proof that it cannot overcount. A method without such proof, and
  a total that combines bounds of both directions, yields an unbounded
  estimate. An interval of decision 4 combines no such bounds: its lower
  bound rests on proven lower figures alone, and its upper bound on proven
  upper figures alone. An interval is therefore no unbounded estimate, and
  an estimate that takes part removes the upper bound and stays apart.
  Neither bound raises nor lowers a level beyond what it establishes.
- **The store's form: one staged file for each generation**, written through
  the existing staged-file pattern and renamed into place, as the initial
  choice. The rename replaces the previous generation atomically, and the
  generation commits only once the parent directory's sync also succeeds.
  Suds publishes and acknowledges a generation only after that sync. The task
  **inventory** qualifies the choice by the inventory's size and the cost of
  its persistence.
- **Resource envelope: 300 seconds, 5,000,000 entries, and 256 helper
  launches per run**, the current budget, as a limit that the new
  implementation must meet. The tasks **refresh** and **inventory** each
  measure a run against it, the persistence of a generation included, and the
  baseline measured only the current cursor.
- **The host's identity: the platform's machine identifier**, never the
  host's name, which two hosts can share. On macOS Suds reads the hardware UUID
  through an interface that needs no `unsafe` code, which the task
  **observation-coordination** establishes. On Linux it reads
  `/etc/machine-id`, and this decision is the explicit capability that
  authorizes that one read of a file's contents. That task also qualifies
  the identifier on both platforms, including cloned Linux installations
  that share one identifier and hosts that share a home. When Suds cannot
  obtain the identifier, it shares no state and publishes no eligible
  reading.

### Pressure Compatibility

On the owner's direction, Suds extends `suds.pressure/v1` additively, and
Bosun's released reader ignores fields that it does not know.

- **The added fields.** `semantics` holds `reconciled` in a reading under
  this decision. `published_at` states when Suds produced the reading, and
  `evidence_oldest_at` states the time of its oldest qualified evidence, or
  holds null when no evidence qualifies. `evidence_max_age` states the
  evidence's limit. `coverage`, `certainty`, `generation`, and `identity`
  state decision 7's coverage and allocation certainty, the generation, and a
  fingerprint of decision 1's identity. A reading of interval certainty
  carries both of its bounds, and a reading with an estimate carries the
  estimate apart from its lower bound. `physical_oldest_at` states when Suds
  took the oldest of the samples that every relevant volume needs. It holds
  null when any relevant volume lacks a sample, and a null value makes the
  reading ineligible. `eligible` states the reading's
  eligibility, and `reasons` names each condition that makes it ineligible.
- **Eligibility.** A reading marked `reconciled` is eligible only when each
  of these holds. Its identity matches the reader's own, and its coverage is
  complete. `published_at` lies within the reader's `storage.max_age`, 300
  seconds by default, and `evidence_oldest_at` lies within
  `evidence_max_age`, 2,100 seconds initially. Neither limit replaces the
  other. The scope's latest discovery of membership
  stays within the evidence's limit. `physical_oldest_at` stays within the
  reader's `storage.max_age`, which lets the reader check each physical
  sample's age at admission. The
  arena's evidence establishes which side of the `hard` threshold it lies
  on. A reading marked `reconciled` with a missing or foreign identity is
  ineligible, never read as legacy. An ineligible reading starts no governed
  work, which replaces the eligibility that Bosun's STORAGE §5.1 grants every
  partial reading today, and Bosun's STORAGE §5.1 amends to these two limits
  in the task **observation-contract**. What a reader does with an eligible
  reading at `hard` stays Bosun's choice, such as its setting
  `storage.hard`.
- **An unmarked reading.** On a host that has not activated, or that
  completed its return from activation, a reading without `semantics`
  follows the rule of Bosun's STORAGE §5.1 as it stands today, partial
  readings included. On an activated host, a reading without `semantics` is
  ineligible. How a reader learns the host's activation belongs to the
  protocol of the task **consumers**.
- **Rollout.** Decision 9's invariants bind the rollout, and the task
  **consumers** sets its steps and its protocol. Until a host activates the
  new meaning, every publication keeps today's meaning and today's limits,
  a stale total included.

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
- **Encode a clone group as an extent at an invented address.** The current
  APFS scanner gives each group a span of 4 GiB of addresses. A larger
  allocation has no encoding, and the form presents an equivalence as a
  place that no provider mapped.
- **Count bytes of open sharing as zero, or in full.** The first undercounts
  the arena and the second overcounts it, and each then reads as exact, so
  a threshold could rest on a figure that no evidence proves.
- **Refuse the whole inventory on one conflict.** Objects change while a
  workstation runs, so a reading would rarely qualify.
- **Keep the newer of two conflicting observations.** An observation's age
  proves nothing of the object's present state, so the choice would report
  complete coverage that no evidence holds.

## Consequences

- Each tool that reads the state, the windows included, reads it through
  the shared model, which the inventory's format defines.
- The coordinator of observations and the inventory depend on this decision,
  and neither starts before the owner approves it.
- A reading can stay partial for longer than today, and its coverage then
  says so, rather than a complete reading that hides old evidence.
- Bosun's STORAGE §5.1 and CONFIG amend in the plan's task
  **observation-contract**, which follows this decision, and the task
  **consumers** keeps the new writer disabled until a compatible Bosun reader
  merges.
