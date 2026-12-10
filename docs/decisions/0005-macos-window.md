# 0005 macOS Window

Status: Proposed (2026-11-21).

## Context

Decision 0003 specifies one Slint interface in Rust for macOS and Linux.
It leaves open whether a native window must use the system's own controls.

On 2026-11-21 the owner asked for a macOS window that matches the Slint
window and uses Swift and the system's own controls.

The trial for decision 0003 ran on Linux. Menu bars, dialogs, and screen
reader access still need testing on macOS.

## Decision

1. On macOS, Suds's window is a native application in Swift. It draws
   with the system's own controls. This item replaces items 3 and 4 of
   decision 0003 on macOS.
2. On Linux, the window stays the Slint interface of decision 0003.
3. The macOS window follows the Slint window's views and covers the
   development storage subjects listed in item 1 of decision 0003.
4. The macOS window follows the plan, approval, and journal requirements
   of item 5 of decision 0003. The window presents the plan for a person's
   approval, then calls `suds-core` in process to apply the approved plan
   and record the result in the same journal the command line uses.
5. Both windows call `suds-core` in process for measurements and
   maintenance rules, as item 2 of decision 0003 requires.
6. Both windows draw one model. The crate `suds-window` holds the window's
   state, each item's text, and the parts of the screen that changed, and
   it names no interface toolkit. The model also holds the approval of a
   run: its first press asks once more, and only its second press returns
   a plan to apply. A window holds an element's layout and its color alone,
   so the two windows state one text and follow one rule.
7. The Swift window reaches that model through the crate `suds-macos` in
   `apps/macos`. UniFFI generates the crate's Swift interface and the C
   scaffolding beneath it. The window calls the model from its main thread
   alone. The bridge runs each accepted act once on a thread of its own,
   as the Slint window does, and wakes the window. The window then takes
   the result on its main thread. It holds no handle on an act. The
   section Bindings below holds the trial.

## Bindings

The trial of 2026-11-29 ran on a macOS workstation. It used the pinned Rust
1.98.1 and Swift 6.3.3, which the Command Line Tools supply. The
workstation held no Xcode.

| Binding | Result under `unsafe_code = "deny"` |
| :--- | :--- |
| A hand-written C export | The compiler refuses `#[unsafe(no_mangle)]` |
| UniFFI 0.33.0 | The crate compiles, and it writes no `unsafe` code |

UniFFI's macros generate the exported functions, and the denial admits
the code that a macro generates. The Slint window's generated module
stands under the same rule. The generated Swift source compiled in the
Swift 6 language mode, linked the Rust static library, and a command-line
program read the model's values through it.

The trial opened no window and built no application bundle.

## Alternatives

- **Slint on macOS too.** Developers would maintain one frontend for both
  systems. Slint draws its own controls on macOS, and the owner asked
  for the system's own controls.
- **SwiftUI on macOS and GTK on Linux.** Each system receives its own
  controls. Developers would replace the working Linux window as well, and
  the owner asked only about macOS.
- **The web view of decision 0001.** Developers could reuse the React
  components. The owner asked for the system's own controls.
- **A second copy of the window's rules in Swift.** The Slint window's
  code would stay unchanged. Each rule of wording and of selection would
  then stand twice, and the two windows would drift apart.
- **A hand-written C interface.** The workspace would gain no dependency.
  Each exported function needs `unsafe` code, which the workspace denies.

## Consequences

- A contributor changes a shared view's text or rule once, in
  `suds-window`, and changes its layout in each frontend.
- The workspace depends on UniFFI, pinned to an exact version.
- Contributors pin a Swift toolchain and add a check for the Swift window
  to the macOS CI job.
- The Slint window's attribution dialog stays on Linux alone.

## Open Questions

- **SwiftUI or AppKit.** The Slint trial drew up to 100,000 rows on Linux.
  How does each macOS toolkit handle a table of that size? The first
  window draws with SwiftUI, and its lists have no measurement at that
  size. A measured shortfall moves a list to AppKit, and the model beneath
  it stays unchanged.

  Answered on 10 December 2026: at 100,000 rows the SwiftUI list of the
  projects outline took about seven seconds for each key, so the outline
  moved to an AppKit table. The model beneath it stayed unchanged. The
  desktop guide's [limits](../guides/desktop.md#limits) give the
  measurement.
