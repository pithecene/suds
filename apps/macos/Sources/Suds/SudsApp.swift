// The Suds application on macOS: one window on the workstation's development storage, with
// the system's menus. Decision 0005 states why macOS has a window of its own.

import AppKit
import SudsWindow
import SwiftUI

/// Keeps the application open while a run removes directories, so no removal stops halfway
/// and the journal records each outcome.
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    var state: WindowState?
    /// The delegate that asks the model before the window closes. A window holds its
    /// delegate weakly, so the application keeps it.
    let closing = ClosingDelegate()

    func applicationDidFinishLaunching(_ notification: Notification) {
        // A build outside an application bundle has no place in the Dock until it asks.
        NSApp.setActivationPolicy(.regular)
        NSApp.activate()
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard let state else {
            return .terminateNow
        }
        return state.leave() ? .terminateNow : .terminateCancel
    }
}

/// A view that tells its owner each time a window takes it.
private final class AttachedView: NSView {
    var attached: ((NSWindow) -> Void)?

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let window {
            attached?(window)
        }
    }
}

/// Puts the closing delegate before the window that holds this view, at the moment the
/// window takes the view and again at each update, so the close button asks the model.
private struct CloseGuard: NSViewRepresentable {
    let closing: ClosingDelegate

    func makeNSView(context: Context) -> NSView {
        let view = AttachedView()
        view.attached = { window in closing.stand(before: window) }
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {
        if let window = view.window {
            closing.stand(before: window)
        }
    }
}

@main
struct SudsApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @State private var state = WindowState()

    var body: some Scene {
        Window("Suds", id: "suds") {
            WindowView()
                .environment(state)
                .background(CloseGuard(closing: delegate.closing))
                .task {
                    delegate.state = state
                    delegate.closing.mayClose = { state.leave() }
                    state.quit = { NSApp.terminate(nil) }
                    state.open()
                }
        }
        .defaultSize(width: 1280, height: 820)
        .commands {
            CommandGroup(replacing: .appInfo) {
                Button("About Suds") {
                    showAbout()
                }
            }
            CommandGroup(replacing: .newItem) {}
            CommandGroup(after: .toolbar) {
                Button("Measure Again") {
                    state.measure()
                }
                .keyboardShortcut("r")
            }
            CommandGroup(after: .textEditing) {
                Button("Filter by Path") {
                    state.search()
                }
                .keyboardShortcut("f")
                .disabled(state.page != .storage)
            }
        }
    }
}
