# Store Budgets

This guide describes the `suds stores` command, which holds each shared store to a budget.

```sh
suds stores                                  # the plan, with nothing changed
suds stores --apply                          # run each trim that the plan names
suds stores --budget go.build-cache=20G --budget docker.images=40G
```

The command measures each store of the
[development profile](inspect.md#development-profile) and asks Docker for its own
usage. A store that exceeds its budget takes the trim of its own program, and Suds
evicts from Go's build cache itself.
Without `--apply` the command prints the plan, with each command that it
would run, and changes nothing.

| Store | Default budget | Trim | What the trim removes |
| :--- | :--- | :--- | :--- |
| `go.build-cache` | 10 GiB | Suds evicts entries itself | The least recently used entries beyond the budget |
| `go.module-cache` | 10 GiB | `go clean -modcache` | Every downloaded module |
| `pnpm.store` | 10 GiB | `pnpm store prune --store-dir DIR` | Each package file that no project holds by a hard link |
| `ccache.cache` | 10 GiB | `ccache --trim-dir DIR --trim-max-size SIZE` | The least recently used results beyond the budget |
| `mise.installs` | 20 GiB | `mise prune --yes` | Each tool version that no tracked configuration names |
| `conan.cache` | 20 GiB | `conan cache clean "*" --build --temp` | The build folders and the temporaries of every package |
| `uv.cache` | 10 GiB | `uv cache prune` | Each entry that uv no longer reaches |
| `pip.cache` | 10 GiB | `pip cache purge` | Every cached download and built wheel |
| `npm.cache` | 10 GiB | `npm cache clean --force` | Every cached package |
| `docker.images` | 20 GiB | `docker image prune --all --force` | Each image that no container uses |
| `docker.build-cache` | 10 GiB | `docker builder prune --force` with the builder's size option | The build cache beyond the budget |
| `docker.anonymous-volumes` | 1 GiB | `docker volume prune --force` | Each anonymous volume that no container uses |

Each command names the store that Suds measured. The commands of Go,
mise, Conan, uv, pip, and npm receive it in `GOCACHE`, `GOMODCACHE`,
`MISE_DATA_DIR`, `CONAN_HOME`, `UV_CACHE_DIR`, `PIP_CACHE_DIR`, or
`npm_config_cache`, and the commands of pnpm and ccache receive it as an
argument. Each command runs in the root directory, so no project's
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

Suds runs each program from the root directory, outside any project. The
shim that mise writes for a tool names no version there when only a project
pins the tool, and it refuses to run. `suds stores` then selects an
installation from mise's own listing, `mise ls --json`, and runs the program
that `mise bin-paths --json` names for that version. It asks mise offline,
never runs `mise exec`, and installs no tool. A proxy of Corepack may
download pnpm, so the selection takes none. A version that mise's global
configuration names is the operator's selection: Suds runs that version, or
it blocks the trim when the version cannot serve the store or mise has not
installed it. Otherwise Suds selects the newest installed version that
handles the store's actual layout. The program states its own
layout under the store's configuration: pnpm names its store's directory,
Conan 2 alone reads the database beneath `p`, and ccache 4.4 brought the
trim's options. Among installations of one version, Suds takes the first by
its path. When no version can serve the store, the trim reads as blocked,
and the reason names each version and why it cannot serve. A program that
mise did not install runs from the file that the search found, as before.

The plan names the file of each program that a trim runs, and for npm and
pnpm the Node that runs the program's entry point. A program that no search
finds blocks its trim. The apply refuses a trim once one of those
files no longer exists or another file stands in its place, and no other
program stands in.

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
