# Contributing to Suds

## Prerequisites

The [mise](https://mise.jdx.dev/) version manager installs the pinned
versions of Rust, rustfmt, Clippy,
[Task](https://taskfile.dev/), and yamlfmt. A contributor runs this command from the repository's root:

```sh
mise install
```

The repository is a Cargo workspace. The `crates/suds-core` crate holds the
inspection, the planner, the executor, and the journal. The `apps/cli`
crate holds the `suds` command, and `apps/desktop` holds the desktop
application. Neither interface invokes the other.

## Development Tasks

| Command | Description |
| :--- | :--- |
| `task build` | Build the release binary |
| `task test` | Run the unit and command-line tests |
| `task lint` | Check formatting, Clippy lints, and YAML formatting |
| `task format` | Format the Rust sources and YAML files (alias `task fmt`) |
| `task check` | Build, test, and lint |
| `task inspect -- ARGS` | Run the debug build of `suds inspect` with `ARGS` |
| `task desktop` | Run the desktop application |
| `task desktop:install` | Install the desktop application for this user |
| `task desktop:check` | Build, test, and lint the desktop application, its view model, and the window's model |
| `task macos:check` | Build, test, and lint the macOS window's bridge, and run its Swift caller |
| `task macos:build` | Build the macOS window |
| `task macos:test` | Run the macOS window's tests, which open no window |
| `task macos` | Run the macOS window |

The `task check` command needs no network service, container, or elevated
privilege once `mise install` has run. The `task desktop:check` command
needs a display's libraries, and CI runs it on Linux. The `task macos:check`
command needs a Swift compiler, and CI runs it on macOS.

The macOS window needs a Swift 6 toolchain, which the Command Line Tools
supply, and a full Xcode installation is unnecessary. The package builds in
the Swift 6 language mode for macOS 14 and later. CI tests it with Swift
6.3.3: it selects Xcode 26.6 on the `macos-26` runner, and that release
holds Swift 6.3.3 and the macOS 26.5 SDK. A CI step fails when either
version differs.

In CI, each pull request passes `task check` on macOS and Linux. It also
passes `task desktop:check` on Linux, and `task macos:check`,
`task macos:test`, and `task macos:build` on macOS.

## Tests

Tests build temporary fixture trees and never read the home directory of
the test machine. A test that depends on one platform carries a
`cfg` gate for that platform. When the environment cannot create a
condition that a test requires, such as a mount point, the test returns
early and states the reason.

The stores tests stand a native program in for Node, which the tests compile
from `crates/suds-core/tests/native/node.rs`. Other tests run the host's real
Node and npm, and skip where the search path holds no Node.
`SUDS_REAL_NODE` names the Node to run instead, such as an installation
whose distribution holds npm, and `SUDS_REAL_PNPM` names a native pnpm,
without which its test skips. With `SUDS_REQUIRE_REAL_NODE` set, a host
without Node or npm fails those tests, and CI sets it on macOS and Linux.

## Code Style

- The `task format` command formats the Rust sources and YAML files.
- Clippy runs with every warning denied.
- [AGENTS.md](AGENTS.md) states the guardrails that apply to every change.

## Commits

Use [Conventional Commits](https://www.conventionalcommits.org/), with a
[gitmoji](https://gitmoji.dev/) after the scope:

```text
type(scope): <emoji> short imperative description
```

These commit subjects illustrate the format:

```text
feat(inspect): ✨ report skipped mount points
fix(scan): 🐛 count a broken symbolic link once
docs(readme): 📝 describe the exit statuses
```

## Pull Requests

- Branch from `main`, and never commit to `main` directly.
- Title each pull request in the format of a commit subject.
- Keep each pull request to one concern.

## Releases

A pull request that changes what a user sees adds its entry under
`[Unreleased]` in [CHANGELOG.md](CHANGELOG.md). A release then passes these
steps:

1. A release pull request moves the entries under a dated section for the
   version and sets the version in `Cargo.toml` and `Cargo.lock`.
2. Once it merges, the release's author writes the release notes and runs
   `bosun release X.Y.Z --notes notes.md`. The command checks the notes
   against the version's changelog section and writes them into an
   annotated tag `vX.Y.Z` on the head of `main`, which it pushes. Bosun asks
   Git to sign the tag when `user.signingkey` names a key, and Git's own
   `tag.gpgSign` setting can sign it otherwise. The workflow checks no
   signature.

   The notes' References section links each pull request to its page,
   followed by what the change does, as in
   `[#174](https://github.com/pithecene/suds/pull/174): trim the Conan, uv, pip, and npm caches`.
   The author runs `git fetch origin --tags` and takes each reference from
   `git log vW.X.Y..origin/main`, where `vW.X.Y` is the previous release.
   Bosun tags the head of `origin/main`, so each reference names a commit
   that the tag holds.
3. The tag starts the release workflow. Its release check runs the release
   gate on the changelog and on the tag's notes, and confirms that
   `Cargo.toml` states the tag's version. `task check` runs at the tag on
   macOS and Linux, and each platform's archive builds.
4. A maintainer approves the run in the `release` environment, and the
   workflow publishes the archives under the checked notes. It refuses to
   publish when the tag names another object at the moment of comparison
   than the object that the check read. The organization's ruleset
   `Immutable tags` refuses an update of an existing tag in place. It allows
   deletion, so a person may delete a malformed tag and create the name
   again, and the workflow then compares whichever object the name holds.

A published release keeps its tag, so a correction of its notes goes into
`release-notes/vX.Y.Z.md`, and a person then sets the release's body on
GitHub to that file. A correction may only turn each bare reference into
its link and what the change does, line for line, which
`.github/scripts/check-correction.sh` checks.
The `Verify Published` workflow compares the body with the correction where
one exists, and with the tag's notes otherwise.

A run from a tag uses the workflow that the tag's commit holds. When that
commit holds these checks and GitHub lost the tag's run, run
`gh workflow run release.yaml --ref vX.Y.Z` to release it again. Use no
command of this section for an older tag, such as `v0.1.10`: its own
workflow takes a separate input and publishes without approval.

## Security

Report a vulnerability privately, as [SECURITY.md](SECURITY.md) describes,
and never in a public issue or pull request.

## License

Each contributor licenses every contribution to Suds under the Apache
License 2.0.
