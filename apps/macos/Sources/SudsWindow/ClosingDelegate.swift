// The window's close button and its Close command ask the model first, so a run that
// removes directories keeps the window open until it ends.

import AppKit

/// Stands before the delegate that SwiftUI gave the window. It asks the model whether the
/// window may close, and passes every other message on, so SwiftUI's own delegate keeps
/// its work.
@MainActor
public final class ClosingDelegate: NSObject, NSWindowDelegate {
    /// Whether the model lets the window close now.
    public var mayClose: () -> Bool = { true }
    /// The delegate that stood on the window before this one.
    private(set) weak var inner: NSWindowDelegate?

    /// Takes the place of the window's delegate and keeps the one that stood there.
    public func stand(before window: NSWindow) {
        if window.delegate === self {
            return
        }
        inner = window.delegate
        window.delegate = self
    }

    /// Keeps `inner` as the delegate that every other message goes to.
    func wrap(_ inner: NSWindowDelegate?) {
        self.inner = inner
    }

    /// The answer to a close request. The model answers first, and a refusal ends the
    /// question. The delegate that stood there may still refuse after the model agrees.
    func decide(inner agrees: () -> Bool) -> Bool {
        mayClose() && agrees()
    }

    public func windowShouldClose(_ sender: NSWindow) -> Bool {
        decide { inner?.windowShouldClose?(sender) ?? true }
    }

    // AppKit sends a window's delegate its messages on the main thread. These two hooks of
    // `NSObject` carry no such promise in their types, so each one stops a call from any
    // other thread before it reads the delegate.

    nonisolated public override func responds(to selector: Selector!) -> Bool {
        if super.responds(to: selector) {
            return true
        }
        return MainActor.assumeIsolated { inner?.responds(to: selector) ?? false }
    }

    nonisolated public override func forwardingTarget(for selector: Selector!) -> Any? {
        MainActor.assumeIsolated { Handed(target: inner) }.target
    }
}

/// Carries the delegate out of the main actor's check to the caller, which is the runtime on
/// that same main thread. The compiler cannot see that the value never changes thread, so
/// this type states it.
private struct Handed: @unchecked Sendable {
    let target: AnyObject?
}
