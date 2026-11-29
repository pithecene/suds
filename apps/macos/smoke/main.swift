// The smallest caller of the interface that UniFFI generates from `suds-macos`. The task
// `macos:smoke` compiles it with the generated source and links the Rust library, so an
// export that Rust accepts and Swift cannot use fails the check. It runs no slow act, so it
// measures nothing and reads no journal.

let session = Session()
precondition(session.page() == .storage, "a new session shows the storage")
precondition(!session.storage().measured, "a new session holds no reading")

let begun = session.planReclaim(tolerate: false)
precondition(begun.work != nil, "the first request for a plan is accepted")
precondition(session.page() == .plan && session.plan().planning, "the plan's view opens")
precondition(session.planReclaim(tolerate: false).work == nil, "a second request gets no work")
precondition(session.planApply().work == nil, "an approval without a plan gets no work")

print("suds-macos \(build()): the generated interface answers")
