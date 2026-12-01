# 0008 Reconciled Measurement

Status: Proposed (2026-12-01). The owner decides each question of Open Decisions,
and an independent review of this design, or the owner's waiver of one, comes
before any task that changes production code.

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
  holds the first root (`crates/suds-core/src/pressure.rs`).
- Soft starts at 80 percent and hard at 95 percent.
- A level rises immediately. It falls only after complete readings below the
  held level span 300 seconds, and an incomplete reading below the held level
  keeps it.
- `observed_at` is the time of the reading's last slice, not the age of its
  evidence.
- The state directory is `~/Library/Application Support/Suds` on macOS, and
  `$XDG_STATE_HOME/suds`, or `~/.local/state/suds`, on Linux
  (`crates/suds-core/src/state.rs`).

Bosun admits work on this reading. Its STORAGE §5.1 judges a reading fresh by
`observed_at` alone, and a stale, missing, invalid, or unavailable reading
starts no governed work. Bosun then asks `suds maintain --observe` for an
observation and keeps its own lock and backoff, which the owner moves into
Suds (decision 1 below and the plan's task **observation-contract**).

## Decision

1. **One measurement state.** Suds keeps one authoritative measurement state
   for each host, account, and measurement scope. Its scope is the settings'
   roots and stores, the provider and its accounting version, and the
   identities of the mounts and subvolumes that it covers. The inventory and
   the coordinator of observations use that one state and its one
   persistence boundary, and neither designs a store of its own. A state that
   another host, another account, or an incompatible scope wrote counts as
   foreign: Suds reads it as no evidence and never extends it.
2. **Units.** The state holds one record for each measurement unit: a
   checkout with its build state, a store, a toolchain, a machine, and each
   workspace's unclassified contents. A record names the unit's stable key
   within the scope, its native path, its filesystem identity, its
   classification, its status, the start and the end of its observation, and
   its raw allocation facts.
3. **Accounting.** The aggregate derives from the units' raw contributions
   every time. Hard-linked objects count once by their qualified filesystem
   and inode identity, and compatible allocation ranges count once by their
   union. Shared allocation leaves the aggregate only when its last measured
   reference leaves. Suds subtracts no discounted bytes, keeps no first-owner
   charge, and uses checked arithmetic. In-scope allocation, exclusive
   allocation, reclaimable bytes, quota usage, and the volume's used space
   stay separate quantities. A provider that cannot establish a fact labels
   its method and its limits.
4. **Replacement.** A unit's new observation replaces its old one whole. A
   unit leaves the state only on proof of its absence, through a resolution
   relative to a descriptor that follows no link. A permission error, an I/O
   error, an unsupported capability, and a budget's stop each stay distinct
   from absence, and none of them reads as zero.
5. **Quality.** A reading carries a quality: complete when every unit of the
   scope holds a qualified observation within the maximum age, partial when
   some do not, and unknown when the state holds no qualified evidence. It
   names its generation, its publication time, its oldest and newest
   observations, its scope, and its reasons.
6. **Two freshnesses.** The freshness of a publication states when Suds
   produced the reading. The freshness of its measurement states the age of
   its oldest qualified observation. A recent publication of old evidence is
   stale in its measurement, and no consumer treats it as fresh.
7. **Transitions.** The thresholds stay at 80 and 95 percent. Qualified
   evidence, or a fresh physical reading of a volume, raises the level immediately.
   A fall needs two distinct qualified readings below the held level that
   span the recovery gap, with no disqualifying gap, regression, scope
   change, or contrary evidence between them. A boot, a sleep, or a clock
   change that breaks continuity restarts the recovery evidence. Unknown
   never maps to normal, and it implies nothing about safety.
8. **Compatibility.** The pressure document `suds.pressure/v1` stays as it
   stands for older consumers. Until a versioned contract replaces it, an
   older consumer sees the held level, never a projection to normal. A new
   state never imports the cursor's scalar total. An upgrade migrates by a
   fresh discovery and keeps the held level with an explicit stale quality,
   and a rollback leaves the state that the older release reads.
9. **Authority.** No inventory, estimate, or notification authorizes a
   removal, and each removal keeps its verification at execution.

## Invariants in the Current Code

The plan `reconciled-measurement` defines each invariant.

| Invariant | Current code |
| :--- | :--- |
| I01 Order independence | Fails: a unit that changes between slices keeps its old bytes |
| I02 Idempotence | Holds within one slice. The cursor has no unit commit to replay |
| I03 Local replacement | Fails: a completed unit's bytes stay in the scalar total |
| I04 Membership | Fails: first-seen deduplication charges shared allocation to one unit |
| I05 Coverage | Unverified: no test covers overlapping roots, aliases, or nested scopes |
| I06 Freshness | Fails: `observed_at` is the last slice's time |
| I07 Durability | Partly: the cursor and the reading persist apart, and the reading publishes before the cursor |
| I08 Scope integrity | Partly: the scan follows no link, and the cursor's scope compares only the roots and the mode |
| I09 Errors | Partly: traversal errors stay distinct, but an earlier slice's errors hold every later slice incomplete |
| I10 Bounded work | Holds for entries, time, and helpers, which the reports now state |
| I11 Progress | Partly: a pass advances, but nothing bounds an oversized unit |
| I12 Pressure | Partly: an incomplete reading never lowers the level, but a complete reading can rest on old evidence |
| I13 Authority | Holds: each removal verifies at execution |
| I14 Portability | Partly: APFS and Linux providers differ in their limits, and the reading states none |

## Open Decisions

The baseline's measurements, which stay outside the repository, inform the
numeric ones. The owner already settled one question. A workstation starts
no governed work on a stale, missing, invalid, or unavailable reading, as
Bosun's STORAGE §5.1 states. An explicit policy for each runner, never the
variable `CI`, turns Suds' enforcement off where a runner has no Suds.

| Question | Options | Decides |
| :--- | :--- | :--- |
| The maximum age of a qualified observation | One scheduler interval and a full pass, or a fixed bound that the consumer states, or a bound per unit class | The owner |
| The recovery gap | Keep 300 seconds, or derive it from the time of a full pass | The owner |
| An estimated provider at `hard` | It may raise `hard`, or it raises only `soft` until an exact provider confirms | The owner |
| A persistent store's form | Staged files per unit and per generation, or one staged file per generation | The owner, after the oracle's costs |
| The resource envelope | Keep 300 seconds, 5,000,000 entries, and 256 helper launches per run, or set new bounds from the baseline | The owner |
| The host's identity in a shared home | The host's name, or an identifier that Suds records once for each host | The owner |
| How Bosun reads the quality and the measurement's freshness | A new version of the pressure document, or added fields in `suds.pressure/v1` | The owner, with Bosun's session |

## Alternatives

- **Restart the pass when a completed checkout disappears.** Churn on a
  workstation never stops, so a pass may never complete, and the probes grow
  with the checkouts.
- **Subtract a removed unit's bytes from the scalar total.** First-seen
  deduplication charged shared allocation to one unit, so the subtraction
  removes bytes that another unit still references.
- **Charge each clone in full.** The total then exceeds the disk.
- **Recover only through a single complete pass.** A pass on a large arena
  outlasts the run's budget, so the level would never fall.

## Consequences

- Each tool that reads the state, the windows included, reads one format
  that the inventory defines.
- The coordinator of observations and the inventory depend on this decision,
  and neither starts before the owner approves it.
- A reading can stay partial for longer than today, and its quality then
  says so, rather than a complete reading that hides old evidence.
- Bosun's admission depends on the measurement's freshness and on the
  qualified observation path, so its STORAGE §5.1 amends together with this
  decision.
