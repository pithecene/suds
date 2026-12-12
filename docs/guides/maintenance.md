# Clients and Schedule

This guide describes the registry of clients, the pressure reading, and the scheduled maintenance.

A client is a program that works in checkouts, such as Bosun or an agent
that a person drives. Each client uses the same commands.

```sh
suds register --checkout DIR --client bosun --attempt wf-12
suds release --checkout DIR --client bosun --attempt wf-12
suds pressure --format json
suds maintain
suds schedule                          # print the units of this system
suds schedule --install                # plan the installation
suds schedule --install --apply        # place the units and start the schedule
suds schedule --check                  # state whether the placed units are current
```

The `register` command records that a client holds a checkout, and
`release` records that the client's work there ended. Both append one
`suds.registry/v1` record to `registry.jsonl` in the state directory. A
registration adds knowledge and no permission:

- Suds removes nothing beneath a checkout that a client registered and has
  not released, and it reads the registry anew before each removal.
- A release ends the registration for its client and attempt. In
  `suds reclaim`, a linked checkout that its clients have released takes
  priority over other checkouts. The rules of [Reclamation](reclaim.md)
  decide whether it leaves.
- With `--claim TEXT`, a registration states who claims the checkout, such as
  a session. Suds reads nothing from the text, and a plan shows it. A later
  registration for the same client and attempt replaces the text.
- With `--claim-ended`, a release states that the session or the person who
  claimed the checkout ends the claim. Suds keeps a linked checkout and its
  build output until the latest release of each client and attempt states it.
- With `--build-state`, a release frees the build state beneath the checkout
  and keeps the claim on the checkout. The release binds the checkout that
  stands at the path. Once each claim that has not ended releases the build
  state, the build state can leave under the other rules, and a later record
  of that client and attempt protects it again.
- With `--expect-entry DEVICE:INODE:SIZE:SECONDS:NANOSECONDS`, a release of
  the build state names the revision of the `.git` entry that the client
  verified. The revision holds the device, the inode, the size, and the
  modification time in seconds and nanoseconds, each in decimal. Suds refuses
  the release and records nothing when the entry at the path differs in any
  field, as after a replacement of the checkout between the client's check
  and the release.
- A filesystem can give a removed entry's inode to a new entry. The client
  therefore opens `.git` when it verifies the checkout, reads the revision
  from that open entry, and keeps the entry open until the release returns.
  An open entry keeps its inode, so no replacement can carry the revision.
- Any process can rewrite a linked worktree's `.git` file in place to name
  another worktree, and a rewrite of the same length can keep the size and
  the modification time. A client of a linked worktree therefore also passes
  `--expect-gitdir POINTER`, the bytes after `gitdir: ` that it read and
  checked. The client reads the revision before and after it reads the
  pointer, and it sends nothing unless the two reads agree.
- Suds then opens `.git` without following a link and reads the revision,
  the pointer, and the revision again. It refuses the release unless both
  revisions match the expected one and the pointer matches byte for byte.
  The file must hold one line of at most 4096 bytes that starts with
  `gitdir: `. Suds removes one final line feed and a carriage return before
  it, and trims nothing else. A later inspection compares the revision alone,
  because background inspection reads no file's content.
- A client can report delivery with `suds release --checkout DIR --client
  bosun --attempt wf-12 --landed COMMIT`. Even with a matching `--landed`
  report, Suds still requires a local remote-tracking reference that contains
  the checkout's head before removing it.

The `maintain` command is the run that a schedule starts. It inspects the
roots that the settings name, and it records one `suds.pressure/v1` reading
in the state directory. The usage counts each root, each checkout with its
build state, and each store. Docker keeps its own storage, which the usage
leaves out. The `pressure` command prints the last reading and measures
nothing, so a client can read it before each start.

Each run that holds the maintenance lock writes its report to
`maintain-last.json` in the state directory before it lets the lock go. The
records keep the lock's order. The options
`--status`, `--pause`, and `--resume` take no maintenance lock and write
neither `maintain-last.json` nor `maintain-attempt.json`, although `--pause`
writes `pause.json` and `--resume` removes it. The record's `partial` field states the run's result before its
output: an incomplete reading or outcome, a traversal error, a removal that
failed, a trim that failed, or any condition in the report's `incomplete`
list. That result sets status 1 once the run prints its report. The
`incomplete` list names each condition that left the run short. A budget's
stop appears with its cause and the first phase whose work it denied, which
may be a phase that it kept from starting. The list also gives
the number of checkouts that the cursor keeps for a later run, the errors of
an earlier slice, and helper launches that the limit refused. The report's
`budget` states the entries, the time, and the helper launches that the run
charged, beside their limits. A charged launch can still fail to start. A scheduled run prints only a
summary, so this record keeps the reason that a scheduled run ended partial.

A run that fails under the lock records only its stage, `maintenance`,
since a failure's message can quote a value from a file. An attempt that
fails before it holds the lock writes `maintain-attempt.json` instead, with
its stage: `settings`, `pause`, `roots`, or `lock`. Such an attempt never
replaces the record of a run, which may be newer. A failure to write either
record changes no run's status. The printed report names such a failure in
`record_failure`, and the message of a failed run names it.

| Level | Usage | A client's response |
| :--- | :--- | :--- |
| `normal` | Below 80 percent of the ceiling and of the filesystem | Start work |
| `soft` | From 80 percent of either | Reclaim before more work |
| `hard` | From 95 percent of either | Start no work |

The level is the higher of two levels. One compares the usage with the
ceiling. The other compares the used share of the filesystem that holds the
first root with its size, because state outside the roots can fill the disk
while the usage stays below the ceiling. Each reading records the
filesystem's size in `filesystem_capacity_bytes` and its free bytes in
`filesystem_available_bytes`. A reading that an older release wrote lacks
the size, and its filesystem adds no level. When the filesystem drives the
level, `suds pressure` names it first:

```text
hard: the filesystem is 99% full (19.0 GiB free of 1.9 TiB), with development storage 96.7 GiB of 250.0 GiB at 2026-11-29T10:00:00Z, and no filesystem limit enforces the ceiling
```

The level rises immediately. It falls only after both the usage and the
filesystem have stayed lower for five minutes, so a reading near a threshold
holds one level. An inspection that did not read every entry never lowers
the level. The ceiling is
the greater of half of the disk and 100 GiB unless the settings name
another. Each reading says in its `enforced` field whether a filesystem
limit enforces the ceiling, as [Arena](arena.md) describes.

With the owner's standing approval in the settings, `maintain` reclaims
derived state and evicts from Go's build cache. A store's own program
trims the store only where the program proves that no other process reads
or writes an entry that it removes. A check of the processes holds at its
moment alone, and no program of this release proves that. So no run trims
such a store, and `suds stores --apply` trims none either, as
[Store Budgets](stores.md) describes. The
journal records the standing approval as the run's authority. The run
reads no container engine, so it trims none of Docker's storage.

Immediately before an eviction's first removal, the run takes the
registry's lock. The run refuses the eviction where a checkout that a client
holds overlaps the cache, or where a mount point lies at or beneath the
cache or a held checkout. The lock holds until the eviction ends. The
boundary also marks the published pressure reading incomplete. A run that
stops after a removal and before its next reading then leaves no total
that reads as current, and the level stands until a complete reading.

A run completes its pass alone only on a workspace that its budget covers.
On a larger one, each pass spans several runs, and none of them reaches its
stores phase. A run that measures Go's build cache whole above its budget,
and that skips its stores phase, records the cache in
`maintain-evictions.json` in the state directory. It records a store that
another program trims only where that program qualifies, and no program of
this release qualifies. A later run with the standing approval attempts the
eviction or the trim before its scan, as `pending_stores` in its report
shows. A pass in progress that counted the store holds the removal: the
reclaim pass on disk, which may cover other roots than the run's, or an
observation's pass. A removal would leave that pass's total stale. A stale
pass never ends in a complete reading, so a held level could then never
fall. A held removal reads as protected in the report beside the size that
the pass measured, and keeps its record. The first run with the standing
approval in which no such pass remains attempts it, and a run that observes
never attempts it. A run that finishes its pass alone also holds a removal
from a store that an observation's pass counted, and records the store for
a later run. A pass that already carries the stale mark holds nothing, since
a removal loses it nothing more. The run that attempts the removal measures
the store again first, and it measures and trims each store before it
measures the next. So a store whose measure spends the budget leaves the
removals before it done. The run keeps the entries of Go's build cache that a
build used within the idle time. It also keeps any other store whose newest
change falls within the idle time, as the stores phase keeps one. The record
binds the
directory that the run measured, and that directory must still be the one
that discovery names for the store, by a route that discovery accepts. Each
attempt ends the record, a budget's stop included, so a store that outgrew
the budget cannot spend every later run's budget before its scan. The
run's budget and its cancellation bound every eviction and every trim, as
they bound the scan. A stop before the first removal leaves the cache as
the run measured it. A stop after a removal ends the eviction there, and
the report then states the cache's size as unknown. A later
slice that counts the cache whole above its budget records it again. That
count only schedules the eviction: a slice may count the cache whole
although part of it was unreadable, and the run removes nothing until its
own measure of the cache succeeds. Immediately before its first removal, the run syncs the state directory, so a stale mark that an earlier run saved survives any power loss that keeps the removal. A run whose sync fails removes nothing. A link, a FIFO, or another file that Suds
cannot read in place of the record fails a run with the standing approval,
which reads the record.

The run's budget refuses a removal before it starts, so a checkout whose
removal it refused lost nothing, and its count in the pass stands. Such a
checkout returns to the pass's pending checkouts, and a later run of the
pass retries it. A checkout that shares blocks with another unit keeps its place in the pass instead, and the next pass reconsiders its build state. A second scan in the same pass would meet blocks that the pass already charged, and the pass would end without a complete reading. The next pass reconsiders the
checkout's build state. Another refusal, such as the cap on one
candidate's verification, would repeat in the same pass, so its checkout
keeps its place too. A launch that the run's limit refused keeps the checkout in its place as well. Only a refusal where a check met the run's stop sends the checkout back for a later run. A removal that
began and failed may have changed what the pass counted, so it marks the
pass. A run of either mode whose own cursor Suds cannot read, such as a
link or a FIFO in its place, fails before any removal. A reclaiming run that cannot read the observation's cursor holds each eviction of Go's cache that the observation might have counted, a pending one or one that the stores phase finds over its budget. Each eviction that the run holds because it could not judge the pass leaves the run incomplete with `pending_stores_unjudged`. An eviction held
because the run's own pass counted the cache adds no such reason. The run refuses a checkout removal that meets the unreadable cursor, as `removals_failed` reports.

Each mode keeps its own pass. An observation continues its pass in
`maintain-cursor-observe.json`. A run observes under `--observe`, under a
pause, or without the standing approval. A run with the standing
approval continues its pass in `maintain-cursor-reclaim.json`. Neither mode
resumes the other's pass, since an observation considers no checkout for
removal. Runs that alternate between the modes therefore keep each other's
progress, and the end of one pass leaves the other in place. A run with
the standing approval may remove the build state of a checkout that the
observation's pass counted. Before each such build state goes, the run
saves the same mark in that pass, unless the pass carries it already, and
syncs its directory. It holds an eviction from a cache that the pass counted instead, as the pending evictions describe. The run removes nothing when either fails. An earlier release
kept one cursor, `maintain-cursor.json`, for both modes, and Suds no longer
reads it.

A person's removals follow the same rule for both passes. The commands
`suds reclaim --apply` and `suds stores --apply`, and the desktop
application's reclaim, hold the maintenance lock until they end. Before
each removal they mark each pass that counted what the removal changes.
A maintenance run waits five seconds for the lock. When their removals
still hold it, the run records the stage `lock` and measures nothing.

Suds reads its settings from the file `settings.json`. On Linux the file
lies in `~/.config/suds`, and on macOS it lies in
`~/Library/Application Support/Suds`. No command writes the file, and a
file that Suds cannot parse stops the run.

```json
{
  "roots": ["/home/me/workspace"],
  "standing_approval": true,
  "idle_minutes": 60,
  "ceiling_bytes": null,
  "tolerate_unreadable_processes": false,
  "budgets": { "docker.images": 42949672960 }
}
```

The `schedule` command prints the units that run `suds maintain` every 30
minutes: a service and a timer for systemd, or an agent for launchd. It
writes for the scheduler of this system, and `--scheduler` names the other
one. The option `--minutes` sets another time between two runs.

With `--install`, the command plans the installation and changes nothing.
The plan lists each file that it creates, replaces, or keeps, each command
of the scheduler that it runs, and the text of each unit. With `--apply`
too, the command writes each file beneath the user's own directory of units
and then runs `systemctl --user` or `launchctl`, so it needs no
administrator. The journal records each file and each command, and
`suds journal` lists the run. A file that changed after the plan stays as
it stands, and no command runs after it. Suds follows no symbolic link at a
unit's path, so a linked unit fails the plan.

With `--check`, the command reads the placed units and changes nothing. Its
status is 0 when the units are the units of this release, and 1 when no
unit stands in place or the placed units are stale. Units are stale when an
earlier release wrote them, when they state no search path, or when they
run another Suds program than the one that checks. The minutes and the
search path are a person's choice, so the check accepts each value. A
file that Suds cannot read fails the check with the reason.

A scheduler starts a unit with a short search path of its own, which names
no program that a version manager installed. The units therefore carry the
search path of the shell that ran `suds schedule`, so a scheduled run finds
the program of each store as that shell finds it.

A run also looks beyond the search path. When the path resolves no program
of a store, Suds takes the program from the first known directory that
holds it. Those are the directories of mise, asdf, Cargo, Go, pnpm, Volta,
Nix, and Homebrew, with `~/.local/bin` and `/usr/local/bin`. A unit with a
stale search path therefore still finds the program of each store. A
scheduled run evicts entries of Go's build cache itself and trims each other
store through the store's own program, under the run's budget.

A program from such a directory may start another, as a launcher of pnpm
starts Node. Its command therefore runs with those directories on its
search path, and the plan shows that path. A directory that the search
could not read stands on the error stream, since a program may lie there
unseen.

The trims of npm and pnpm run on Node, and Suds starts the selected Node by
its path, with the program's JavaScript entry point as its first argument.
Node's distribution holds npm's entry point beside its own Node, so npm runs
under that Node and its launcher script never runs. A pnpm whose file is
JavaScript runs under the Node beside it, or else the Node that the search
finds. Where that Node is a shim of mise, the installation that Suds selects
runs it. A native pnpm carries its own runtime and runs directly. Suds
refuses any other launcher, since nothing shows which Node it starts. No
search for `node` chooses the runtime, so a Node elsewhere on the search
path, such as one in `/usr/bin`, never answers. The search path keeps the
system's directories, with the selected Node's directory first for any
program that the command itself starts by name. The plan drops each relative
directory of the search path, since each trim runs from the root directory.
