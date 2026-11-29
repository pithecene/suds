// The smallest caller of the interface that UniFFI generates from `suds-macos`. The task
// `macos:smoke` compiles it with the generated source and links the Rust library, so an
// export that Rust accepts and Swift cannot use fails the check. It asks for no slow act, so
// it measures nothing, builds no plan, and reads no journal.

/// A window that takes no result, because this caller starts no act.
final class Silent: Wake {
    func wake() {}
}

let session = Session(wake: Silent())
precondition(session.page() == .storage, "a new session shows the storage")
precondition(!session.storage().measured, "a new session holds no reading")
precondition(session.outline().rows.isEmpty, "a new session lists no project")

// The first press asks about nothing while no plan stands, so no approval follows it.
precondition(!session.planAsk().page, "a press changes no page")
precondition(!session.plan().confirming, "no plan stands to ask about")
precondition(session.leave().mayClose, "no run keeps the window open")
precondition(!session.deliver().storage, "no result waits")

print("suds-macos \(build()): the generated interface answers")
