# Desktop Application

This guide tells a contributor how the Suds desktop application works, how to run and
check it, and how to give it a new view. Decision
[0003](../decisions/0003-native-interface.md) states why the window is
native and why its toolkit is Slint.

## Views

The window `suds-desktop` shows one workstation's development storage. It
measures the roots that the settings name, as `suds maintain` measures
them. A measurement changes nothing beneath a root. The window saves each
whole reading in the state directory and opens with the saved one while it
measures again.

The window shows the pressure against the ceiling and each class of
development storage. It groups the checkouts of one repository into a
project: the repository's own checkout and each worktree. A storage map
draws each project and each checkout as a rectangle with the area of its
size on disk, and build state takes its own color. An outline beneath
the map lists each project with its sums, and an open project lists its
checkouts. A filter keeps the checkouts whose path holds its text, and the
projects order by size, name, last change, or build state. A pane shows the
selected project or checkout: its size, its build directories, and its
use by a tool. A second pane groups the shared stores by
ecosystem, by tool, or by storage class, and a click opens a group. An
ecosystem is a language: Cargo and sccache both serve Rust. Each store
stands against its budget, and a store over its budget shows in red.

The button Free space plans a reclaim as `suds reclaim` plans one and
lists each removal with its size and its evidence. A person clears the mark
of a removal to leave it out, and nothing leaves the disk before the person
approves the run. The journal records the run.

The window also states a fault of the scheduled maintenance. A chip beside
the pressure's level counts the notices, and a click on it lists them. A
notice names absent or stale units or a schedule without a run in a day.
Each store that the last scheduled run could not trim has a notice too.

The button History lists each run that the journal records, most recent
first, with its outcome and the bytes that it freed. A selected run lists
its steps, and a step that did not succeed states its reason.

## Layers

The Slint window stands on four crates, and each one knows only the crates
beneath it. The crate `suds-macos` stands on the same crates for the macOS
window. Another crate, `suds-build`, holds the text that a build states
about itself.

| Crate | Path | Holds |
| :--- | :--- | :--- |
| `suds-core` | `crates/suds-core` | The measurements, the plans, the registry, and the journal |
| `suds-build` | `crates/suds-build` | The version, the commit, the owner, and the licence that a build states |
| `suds-view` | `crates/suds-view` | Each view as plain values, without an interface toolkit |
| `suds-window` | `crates/suds-window` | The window's model: its state, each item's text, and the parts of the screen that changed |
| `suds-desktop` | `apps/desktop` | The Slint interface and the code that draws the model |
| `suds-macos` | `apps/macos` | The model as an interface that UniFFI generates for the Swift window |

The crate `suds-view` exists so that a view has one definition. A test reads a view
without a display, and the window of another system draws the same values.
A figure that the window shows belongs in `suds-view`.

The crate `suds-window` exists so that the window has one behavior on each
system. Decision [0005](../decisions/0005-macos-window.md) gives macOS a
window of its own in Swift. The Slint window draws this crate's model, and
the crate `suds-macos` hands the same model to Swift. The Swift package in
`apps/macos` draws it with SwiftUI: the library `SudsWindow` holds the
views, and the executable `Suds` holds the application and its menus. An item's
text, a selection's rule, and the order of a view's states belong in
`suds-window`. Only an element's layout and its color belong in a window.

Inside `crates/suds-window`, these files divide the work.

- `src/present.rs` turns a value of the view model into an item's text. Its
  functions are pure, and its tests need no display. The file `src/plan.rs`
  does the same for a reclaim plan, and `src/history.rs` for the journal's
  runs.
- `src/items.rs` declares each item as plain text and values. A tint is a
  color as `0xRRGGBB`.
- `src/model.rs` holds the window's state and its screen. A window hands
  each event to the model and then draws the parts that the model marks as
  changed. The model starts no thread.

Inside `apps/desktop`, these files divide the work.

- `ui/window.slint` declares every element, its layout, and its
  accessible role and label. It holds no logic beyond a selection or a key.
- `ui/controls.slint` declares the window's own buttons and its tones. The
  test `tests/keys.rs` imports it and sends each button its keys without a
  display, through the toolkit's test backend.
- `src/items.rs` turns each item of the model into the interface's type.
- `src/main.rs` hands each callback to the model, runs each measurement,
  plan, and run on a thread of its own, and sets the interface's
  properties from the parts of the screen that changed.

## Run

The command `task desktop` builds the release binary and opens the window. The window
measures the roots that `settings.json` names, as `suds maintain` measures
them. A workstation without a root shows the settings file's path and no
figure.

A measurement walks every file beneath the roots, and a large workspace
takes most of a minute. The window therefore saves each whole reading as
`reading.json` in the state directory, and it opens with the saved reading
while it measures again. The storage's card states the saved reading's
time, with its day for a reading of another day. The functions
`suds_view::save_reading` and `suds_view::last_reading` write and read the
file. A reading of another schema counts as none. A reading that Suds
could not save or could not read adds a notice, and the saved reading
opens with the notices of the entries that it left unread.

The window also draws a measurement while it runs. The scan hands over
each workspace, checkout, and store once it fixes the figures, and the
window redraws the cards, the map, the outline, and the stores with the
parts so far. Until the whole reading arrives, the storage's card states
that the window measures, and its pressure level never falls below the
level that the window shows. As parts arrive, a selection stays until a
whole reading lacks its entry, also through a new order. A change of
filter still lets a hidden selection go. The measuring thread builds the next
reading in progress only once the window has drawn the last one. The
Slint window and the macOS window both draw these readings through
`Model::show_partial`.

An archive of a release for Linux holds the window as `bin/suds-desktop`,
beside the script `share/suds/desktop/install.sh`. The script installs
the archive's binary without an argument:

```sh
sh "$(mise where github:pithecene/suds)/share/suds/desktop/install.sh"
```

The binary needs the system's fontconfig library and a Wayland or an X11
session. From a checkout, the command `task desktop:install` builds the
window and runs the same script. The script installs the window for one
user: the binary as `~/.local/bin/suds-desktop`, the desktop entry
`suds.desktop`, and the icon. The entry and the
icon go beneath `XDG_DATA_HOME`, or beneath `~/.local/share` without one,
and the entry names the binary by its full path. A desktop names the window
and shows its icon through that entry, which the window claims by the
identifier `suds`. The window draws no menu bar on Linux. Its first card
carries the two buttons, to measure again and to show About. The Tab key
reaches each button, and Return or Space presses it.

An archive of a release for macOS holds the window as
`share/suds/macos/Suds.app`, beside the program `install`. The program
copies the app into a directory that a person names:

```sh
"$(mise where github:pithecene/suds)/share/suds/macos/install" ~/Applications
```

When the directory holds Suds already, the installer stops and names that
app's version. The option `--replace` puts the archive's app in its place
and moves the installed app to the Trash, and `--remove` moves the
installed app to the Trash alone. Foundation's Trash serves both from
macOS 14 on. The installer finishes and checks each copy under a private
name first: the copy must hold its executable and a valid seal before it
takes the app's place. One rename then publishes it. When another item
took the installed app's place meanwhile, the rename moves that item into
the private directory, where it stays, and the output names it. A copy
that fails partway leaves nothing behind. The installer acts
only on a bundle with the identifier `sh.pithecene.suds`, and it follows
no symbolic link inside the directory, the bundle's `Info.plist` included.
The system resolves the directory's path once, when the installer opens
it, and every later step acts in the directory that it opened, whose
path the output names. A directory that does not exist yet the installer
creates one step at a time, and the path as named must then reach that
directory. The installer acts only in a directory that the
person owns, under directories of that person or of the system. No group
or other account may write any of them, and no volume on the way may
ignore ownership. Their access control entries may allow neither adding,
deleting, or renaming an entry, nor changing the directory's owner or its
list. `~/Applications` passes, and `/Applications`, where
every administrator may write, does not. No setting, journal, registry, reading, or schedule changes, so the data in
`~/Library/Application Support/Suds` stays. From a checkout, `task
macos:bundle` assembles the app in `target/suds-macos/app`, and a second
argument names that app to the installer.

The app runs on macOS 14 and later, on Apple silicon. It carries an ad-hoc
signature: no Developer ID signs it, and Apple has not notarized it, so
Gatekeeper's assessment rejects it.

About states the version, the commit of the build with its date, the
copyright of Pithecene LLC, the licence, and the toolkit's attribution.
The crate `suds-build` holds that text, and `suds --version` prints the
same lines.

A measurement writes nothing: no pressure reading and no journal entry.
The window changes the disk in one place, a reclaim run that a person
approves in the plan's view.

| Key | Act |
| :--- | :--- |
| Control and Q | Closes the window |
| Control and F | Moves to the filter |
| Control and R | Measures again |
| Up and Down | Move through the outline, the plan's removals, or the history's runs |
| Space | Marks or clears the selected removal of the plan |
| Right and Left | Open and close the selected project |
| Escape | Lets the selection go, or leaves the plan's view or the history |

A click on a project's row opens or closes it. A second click on a selected
checkout, or a click on the map's empty space, also lets the selection go.

### Scheduled Maintenance

A scheduled run of `suds maintain` that fails tells nobody, so the window
states the schedule's faults in its notices. A chip beside the pressure's
level counts the notices and lists them on a click, so a notice never
moves the storage. Each
measurement reads the scheduler's units, the time of the last pressure
reading, and the journal's last stores run under the standing approval,
and changes nothing. The notices state units that are absent or stale, a
schedule without a run in a day, and each store that the last scheduled
run could not trim. A sound schedule adds no notice.

The window installs nothing. A notice names the command
`suds schedule --install`, which plans the units, and `--apply`, which
places them. The function `suds_view::upkeep` reads the standing, and
`suds_window::present::upkeep` holds the text.

### Projects

A project is one repository, whichever directories hold its clones. The
view model names a project by the remote `origin` in the main checkout's
Git configuration, so each clone of that remote and each worktree joins one
project. A repository without that remote stands alone under its path.

### Storage Map

The map follows the squarified layout of Bruls, Huizing, and van Wijk. A
rectangle's area is the entry's size on disk. A project's frame holds a tile
for each of its checkouts, and a tile shows its build state's part in the
color of build state. The outline's bars use the same colors and measure
every row against the largest project, so a checkout's bar is a part of its
project's bar. The function `suds_view::map` computes each rectangle, and
`window.slint` only places them.

A selection in the map and a selection in the outline are one selection.
The window names it by path, so it follows its entry into a new reading.

### Reclaim Plan

The button Free space opens the plan's view and plans as `suds reclaim`
plans without an option: build state, and each worktree after its tool
released it. Planning changes nothing. The view lists each removal with
its size, largest first, and a mark beside it. A pane shows each fact
that the plan found for the selected removal, and a second pane counts the
kept directories by reason.

A person clears a mark to leave a removal out. A worktree that stays keeps
its build state, so clearing the mark of build state also clears the mark
of its worktree. The button Remove asks once
more, and then the core applies the marked part of the plan. The core
verifies each directory again before it removes it, and the journal
records the run as it records one from the command line. The view then
shows what the run did with each directory, and the window measures again
once the person leaves the view.

While the system hides the working directory of a process that the person
owns, the plan keeps each directory. The view names those processes, and
its button plans again and tolerates them, which is the effect of the
option `--tolerate-unreadable-processes`.

The window stays open during a run. A request to close it waits until the
run ends, so no removal stops halfway and the journal records each outcome.
A run that fails may still have changed the disk, so the window measures
again after a failed run too.

A plan of a partial inspection can miss a directory. The view then states
the count of roots and of entries that Suds could not read.

The function `suds_view::propose` builds the plan, and `suds_view::apply`
runs it. The file `src/plan.rs` of `suds-window` holds the view's text.

### History

The button History reads the journal and lists each run, most recent
first: a reclaim, a store trim, or a move. The reading changes nothing and
creates no journal. A row shows the run's start in the system's time zone, the count of its
steps that succeeded, the bytes that it freed, and its outcome. A reclaim
and a store trim also state whose approval admitted them: a person's, or
the standing approval of `suds maintain`.

The journal marks a run without a step as complete, and earlier releases
marked one as refused. Such a run did nothing, so the history labels it as
idle work under either status, apart from a refusal. A run without a
completion record shows as unfinished.

A selected run lists each of its steps in a pane. A step's row shows the
end of its path, because the end tells two directories of one project
apart, and a screen reader receives the whole path. A step that did not
succeed states its reason.

The function `suds_view::history` reads the journal, and the file
`src/history.rs` of `suds-window` holds the view's text. The history reverses no move yet,
so an undo still needs `suds undo`.

## Check

The command `task desktop:check` builds the window, runs the tests of `suds-desktop`,
`suds-view`, and `suds-window`, and lints each. CI runs the same task on Linux.
The command `task macos:check` builds, tests, and lints `suds-macos`. It then
generates the Swift interface, links `apps/macos/smoke/main.swift` against
the Rust library, and runs that caller in a new, empty home. The caller reads
that home's journal, so it also checks the wake from Rust to Swift. CI runs
the task on macOS.

The command `task macos:generate` builds the bridge's release library and
writes its Swift interface into the package, where Git ignores it. The
command `task macos:build` then builds the application, and `task
macos:test` runs the package's tests against a real session of the model.
Those tests measure nothing and open no window. One shows the reading of
`docs/assets`, and one reads the journal of an empty home. The command
`task macos` runs the application.

A contributor without a free display can still see the window. An X server
that draws to memory holds it, and ImageMagick saves the picture.

```sh
Xvfb :96 -screen 0 1280x820x24 &
env -u WAYLAND_DISPLAY DISPLAY=:96 target/release/suds-desktop &
sleep 30
DISPLAY=:96 import -window root window.png
```

The first measurement of a large workspace takes some seconds, so the
picture waits for it.

A picture for a document shows no real workstation. The variable
`SUDS_SHOW_READING` names a file in the form of `reading.json`. The window
then shows that file's reading and measures nothing, and its refresh
button does nothing. The plan and the history still read the real
workstation.

```sh
SUDS_SHOW_READING=docs/assets/reading.json target/release/suds-desktop
```

### Screen Reader Access

Slint publishes the window's elements on the accessibility bus only while
the session reports a running screen reader. On Linux, this command sets
that report, and the same command with `false` clears it.

```sh
busctl --user set-property org.a11y.Bus /org/a11y/bus \
  org.a11y.Status ScreenReaderEnabled b true
```

A script can then read the window's tree through AT-SPI, for example with
Python's `gi.repository.Atspi`. The checkout list must reach the bus as a
list whose items each carry a label. An element without a label reaches a
screen reader as nothing, so each new element takes `accessible-role` and
`accessible-label` in `window.slint`.

## New Views

A new view takes eight steps, in this order. The last three give the
macOS window the same view, as item 3 of decision 0005 requires.

1. Add the view's values and their test to `suds-view`. Read the core
   through its public functions. Only an approved run writes, as
   `reclaim.rs` applies a plan through the core.
2. Add the items' text to `present.rs` in `suds-window`, with a test for
   each rule of wording.
3. Add the view's state and its part of the screen to `model.rs`, with a
   test for each rule of its behavior.
4. Declare the view's elements in `window.slint`, each with its role and
   its label.
5. Set the elements' properties in `main.rs` from the part of the screen
   that changed, on the interface's thread.
6. Add the view's part of the screen to `apps/macos/src/lib.rs`: its
   record, its reader, its mark among the changes, and its events.
7. Draw the view in `apps/macos/Sources/SudsWindow`, each element with its
   accessibility label, and copy its part in `WindowState.draw`.
8. Run `task macos:check` and `task macos:test`. Neither opens a window.

A view that changes the disk follows item 5 of decision 0003. It builds a
plan through the core, shows the plan, and applies it only on a person's
approval, so the journal records the change as it records one from the
command line.

## Limits

- The Slint window runs on Linux alone.
- An offscreen harness drew the macOS window's views in light and dark,
  from 880 to 1,800 points wide. It drew each page and a reclaim's run.
  The menu bar and the dialogs have no such evidence. A close by the
  window's button or by the menu has none, and no screen reader has
  spoken the window.
- On a 10-core Apple silicon Mac, the macOS outline holds 100,000 rows.
  It selects a row or answers a key in under a second. A filter that
  leaves a hundred rows draws in under half a second. A new order takes
  up to three seconds, and so does a filter cleared to show every row.
  Of that time, about 1.2 seconds pass before the new rows reach Swift:
  the model arranges them, and the bridge copies them. The window's
  update of its table and its drawing take the rest.
- The registry's records have no view yet. The window shows a store trim
  in the history and starts none.
- The history reverses no move. An undo still needs the command line.
- The plan's view takes no option. A plan of every worktree, or one with
  another idle time, still needs the command line.
- The map has no key of its own. A person reaches each of its entries
  through the outline.
- The window shows no inspection of a root and plans no move of a
  Downloads entry. The web-view application of decision 0001 held both
  and left the repository, and the command line serves both.
- The archive's check reads the macOS app's bundle without opening it.
  No evidence shows the app opening from the Finder.
