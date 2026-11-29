// The Suds application on macOS: one window on the workstation's development storage, with
// the system's menus. Decision 0005 states why macOS has a window of its own.

import AppKit
import SudsWindow
import SwiftUI

/// Keeps the application open while a run removes directories, so no removal stops halfway
/// and the journal records each outcome.
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate {
    var state: WindowState?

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

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        state?.leave() ?? true
    }
}

/// Hands the window that holds a view to the delegate, so the close button asks the model.
private struct CloseGuard: NSViewRepresentable {
    let delegate: AppDelegate

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        DispatchQueue.main.async {
            view.window?.delegate = delegate
        }
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {}
}

@main
struct SudsApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @State private var state = WindowState()

    var body: some Scene {
        Window("Suds", id: "suds") {
            WindowView()
                .environment(state)
                .background(CloseGuard(delegate: delegate))
                .task {
                    delegate.state = state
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
