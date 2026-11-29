// The smallest caller of the interface that UniFFI generates from `suds-macos`. The task
// `macos:smoke` compiles it with the generated source and links the Rust library, so an
// export that Rust accepts and Swift cannot use fails the check. The task names an empty
// home for it. Its one slow act reads that home's journal, so it measures nothing, builds
// no plan, and reads nothing of this workstation.

import Foundation

/// A window that records each wake, which arrives on the thread of a slow act.
final class Signal: Wake {
    let woken = DispatchSemaphore(value: 0)

    func wake() {
        // A wake on the main thread would mean that the act ran there and held the window.
        precondition(!Thread.isMainThread, "the act runs on a thread of its own")
        woken.signal()
    }
}

let signal = Signal()
let session = Session(wake: signal)
precondition(session.page() == .storage, "a new session shows the storage")
precondition(!session.storage().measured, "a new session holds no reading")
precondition(session.outline().rows.isEmpty, "a new session lists no project")

// The first press asks about nothing while no plan stands, so no approval follows it.
precondition(!session.planAsk().page, "a press changes no page")
precondition(!session.plan().confirming, "no plan stands to ask about")
precondition(session.leave().mayClose, "no run keeps the window open")
precondition(!session.deliver().storage, "no result waits")

// A reading of the journal crosses the boundary twice: Rust wakes this caller from the
// act's thread, and this caller takes the result on its main thread.
precondition(session.history().page, "the history opens at once")
precondition(session.journal().loading, "the reading is in progress")
precondition(signal.woken.wait(timeout: .now() + 60) == .success, "the act wakes its caller")
precondition(session.journal().loading, "the result waits for the main thread")
precondition(session.deliver().journal, "the delivery installs the reading")
precondition(!session.journal().loading, "the reading ended")
precondition(session.journal().error.isEmpty, "an empty home holds a readable journal")
precondition(session.journalRows().isEmpty, "an empty home records no run")

print("suds-macos \(build()): the generated interface answers and wakes its caller")
