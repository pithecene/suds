# Store Budgets

This guide describes the `suds stores` command, which holds each shared store to a budget.

```sh
suds stores                                  # the plan, with nothing changed
suds stores --save                           # the plan, saved for an apply
suds stores --apply PLAN                     # run the trims of that saved plan
suds stores --budget go.build-cache=20G --budget docker.images=40G
```

The command measures each store of the
[development profile](inspect.md#development-profile) and asks Docker for its own
usage. A store that exceeds its budget takes the trim of its own program, and Suds
evicts from Go's build cache itself.
Without `--apply` the command prints the plan, with each command that it
would run, and changes nothing. With `--save` it also records the plan in
the journal and prints the command that applies the saved plan. The plan's identifier
binds its whole content, so `--apply PLAN` runs the plan that a person
read and builds no other. Suds refuses a record that changed after it
saved the plan, and it blocks each store that a trim began on since then.

Each trim and each eviction passes one boundary immediately before it
starts, whether a person applies a saved plan or a scheduled run trims:

- The program must prove that no other process reads or writes an entry
  that it removes. A check of the processes holds at its moment alone,
  and no program of this release proves that, so the boundary refuses
  each trim through a store's own program, Docker's included. The plan
  shows each such store as blocked. Suds' eviction from Go's build cache
  follows Go's own rules for each entry.
- No checkout that a client holds overlaps the store, by device and inode
  along either path, and no mount point lies at or beneath the store or a
  held checkout.
- No checkout lies anywhere inside the store, since a program removes
  what it chooses.
- No process of the user holds an entry beneath the store.
- The store is still the directory that the plan measured, with the
  layout that its program writes.

The registry's lock holds from the first such check through the last
program's end.

| Store | Default budget | Trim | What the trim removes |
| :--- | :--- | :--- | :--- |
| `go.build-cache` | 10 GiB | Suds evicts entries itself | The least recently used entries beyond the budget |
| `go.module-cache` | 10 GiB | `go clean -modcache` | Every downloaded module |
| `pnpm.store` | 10 GiB | `pnpm store prune --store-dir DIR --config.use-node-version= --config.update-notifier=false` | Each package file that no project holds by a hard link |
| `ccache.cache` | 10 GiB | `CCACHE_DIR=DIR CCACHE_MAXSIZE=SIZE ccache --cleanup` | The least recently used results beyond the budget |
| `mise.installs` | 20 GiB | `mise prune --yes` | Each tool version that no tracked configuration names |
| `conan.cache` | 20 GiB | `conan cache clean "*" --build --temp` | The build folders and the temporaries of every package |
| `uv.cache` | 10 GiB | `uv cache prune` | Each entry that uv no longer reaches |
| `pip.cache` | 10 GiB | `pip cache purge` | Every cached download and built wheel |
| `npm.cache` | 10 GiB | `npm cache clean --force` | Every cached package |
| `docker.images` | 20 GiB | `docker image prune --all --force` | Each image that no container uses |
| `docker.build-cache` | 10 GiB | `docker builder prune --force` with the builder's size option | The build cache beyond the budget |
| `docker.anonymous-volumes` | 1 GiB | `docker volume prune --force` | Each anonymous volume that no container uses |

Each command names the store that Suds measured. Go, mise, Conan, uv,
pip, npm, and ccache read it from `GOCACHE`, `GOMODCACHE`,
`MISE_DATA_DIR`, `CONAN_HOME`, `UV_CACHE_DIR`, `PIP_CACHE_DIR`,
`npm_config_cache`, or `CCACHE_DIR`. The command of pnpm receives it as
an argument. ccache receives the budget in
`CCACHE_MAXSIZE` for that run alone, so its configuration stays as it
was. ccache reads a limit of zero as no limit, so a budget below a
kibibyte reaches ccache as one kibibyte. Each command runs in the root directory, so no project's
configuration redirects it to another store. Docker's own builder bounds
its cache with `--keep-storage`, and the buildx builder bounds it with
`--max-used-space`, so Suds reads the command's help to choose.

A program's trim decides what leaves. Go offers no trim to a size, so Suds
evicts the entries of its build cache that Go used least recently, until the
cache meets its budget. An entry stays when Go used it within the idle time
or within one more hour, by which Go's record of a use may lag. A cache whose
recent entries exceed the budget stays above it. The eviction leaves Go's
fuzz corpus, its cached executables, and every file that is no entry
([0007](../decisions/0007-go-cache-eviction.md)). Go's module cache leaves
whole, and the next build downloads it again. The
trims of pnpm, mise, and Docker's images remove what nothing references,
so a store can stay beyond its budget after its trim.

Conan's trim keeps every package, so the next build reuses each binary and
rebuilds nothing. The store keeps those packages, which can exceed the
budget alone. uv waits while another uv process holds its cache, so its trim
removes no entry that a running process reads. pip's and npm's trims empty
their caches, and the next installation downloads each package again. npm's
store is its whole directory, and its trim removes `_cacache` alone, so the
packages of `npx` and the logs stay.

The purge of pip follows a symbolic link in `http`, `http-v2`, or `wheels`,
and `PIP_CACHE_DIR` confines nothing beyond them. A plan therefore keeps a
pip cache when one of the three is a link, and the run checks the cache and
the three again before pip starts, refusing a link above any of them. A marker that is a symbolic link proves no
store's owner, so such a store stays unrecognized.

Suds discovers each store and measures it whether or not a tool to maintain
it stands anywhere. The installations that can maintain the store stand on
the search path and in the known places of version managers. mise's own
listing, `mise ls --json` with `mise bin-paths --json`, adds its
installations, and Suds reads it offline. Suds never runs `mise exec`,
reads no shell's initialization, runs no project's script, and installs no
tool. A program that the search finds is the operator's selection. A shim of
mise is a dispatcher, so Suds selects among mise's installations in its
place, and it does the same when no search finds the program. A version that
mise's global configuration names is the operator's selection there too.
Suds runs a selection that can serve the store, or it blocks the trim, and
no other installation stands in for it. Otherwise Suds selects the newest
installed version that handles the store's actual layout, and among
installations of one version, the first by its path.

The program states its own layout under the store's configuration: pnpm
names its store's directory, Conan 2 alone reads the database beneath `p`,
and Suds admits ccache 4.4 and later. A trim of pnpm acts on its own
layout, so where a store holds `v10` and `v11`, the plan names the layout
that no selected pnpm serves. A store without any installed tool reads as
unavailable, with its measure and the missing tool. A tool that stands but
cannot serve the store reads as blocked, with each version's reason.

The trims of npm and pnpm run on Node. Suds starts the selected Node by its
path, and Node receives the program's exact entry file. npm from Node's distribution runs its own
entry point under that installation's Node. A native pnpm runs directly.
Suds asks each candidate Node for `process.execPath`, and binds it only where
Node states the same file, by device and inode. A native launcher that hands
its work to another Node states that other Node, and Suds refuses it. The
check confirms an installation that the selection trusts, and it proves
nothing against a program that states a false path.
Suds refuses every other launcher, since nothing shows which Node it starts,
and it refuses the dispatchers of Volta and asdf and the proxies of
Corepack. Installations under nvm, Volta, asdf, or another location that the
known places do not name stay outside the discovery.

The plan names the file of each program that a trim runs, and for npm and
pnpm the Node and the entry file. The apply refuses a trim once one of those
files no longer exists or another file stands in its place, and no other
program stands in. A file replaced between the apply's last check and the
program's start escapes that check, since Suds starts a program by its path.

The apply holds the maintenance lock from its first trim to its end. It
waits while a maintenance run holds the lock, and no maintenance run
measures while it trims. Immediately before each program starts, and before
the first entry of Go's build cache goes, it marks each maintenance pass in
progress that counted the store, in either mode, and syncs the state
directory. It refuses the store when it cannot read a pass, write its mark,
or sync the directory. The mark comes only after the program passes its own
checks, so a trim that its checks refuse marks nothing. A refusal by the
mark itself, as when Suds marks one pass and cannot mark the other, keeps
the mark that it wrote, which costs that pass only a new measurement.

The apply holds the lock until each program exits and Suds has reaped it.
Each program runs in a process group of its own. A terminal's interrupt
reaches Suds, which then kills the program's group and waits for it before
the apply ends, and so does the deadline of a scheduled run. A process that
leaves the group can outlive the kill. Once Suds has seen an interrupt, the
apply starts no further query of Docker's usage. A scheduled run with the
standing approval passes the same boundary, which refuses each of these
programs in this release, as [Maintenance](maintenance.md) describes. It
reads no container engine, so it trims none of Docker's storage.

The trim of pnpm reads a reference from a file's count of hard links. On a filesystem
that clones files, such as btrfs or APFS, pnpm clones each package into a
project, so no file of the store holds a second link. The trim then removes
every package of the store, and the next installation downloads each one
again. Each project keeps its own clones. On one workstation with btrfs, a
trim took the store from 12.9 GiB to 1.4 GiB.

Each version of pnpm trims its own layout alone, such as `v10` or `v11`
beneath the store. A layout of another version of pnpm stays until that
version trims it.

Suds reports these stores and trims none of them:

- `cargo.registry`, `sccache.cache`, `vcpkg.binary-cache`, and
  `bazel.output-bases` have no budget here. Cargo and sccache bound their
  own stores, and vcpkg offers no trim. `bazel clean --expunge` removes one
  workspace's output base, and Bazel offers no trim of them all.
- A store whose directory lacks its program's marker has no proven owner.
  ccache writes `CACHEDIR.TAG` into the first-level directories, `0` to
  `f`, that it fills, so a ccache store needs one of those tags.
- A named Docker volume that no container uses may hold data that nothing
  regenerates. The plan lists each one as `awaits_person`, and Suds removes
  none.
- A Docker volume that a container uses, named or anonymous, appears in
  `docker.volumes-in-use` with the sum of the sizes. Nothing in Docker's
  layout proves a volume derived, and a container holds it, so only its
  owner removes one. The plan lists the entry as `audit`, and its reason
  names the five largest volumes with their sizes, the largest first, so a
  person sees where the space went.

Another store whose newest entry changed within the idle time stays, because
a build may write it. The journal records each trim with the store's size
before and after it, and `suds journal` lists the run.
