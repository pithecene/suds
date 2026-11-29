// What the macOS window draws, as the window's model in Rust last stated it.
//
// The model in `suds-window` decides every text, every selection, and the approval of a
// run. This type hands each event to the session on the main thread and copies the parts of
// the screen that the session marks as changed, so the views hold no rule of their own.

import Observation
import SudsBridge

/// Where a wake finds the window's state. It holds the state weakly, so a session that still
/// runs an act keeps no closed window alive.
@MainActor
private final class Receiver {
    weak var state: WindowState?
}

/// What the session calls from the thread of a slow act once the act has a result. The
/// state takes the result on the main thread, so a row's position always names the row that
/// the window shows.
private final class Waker: Wake {
    private let receiver: Receiver

    init(receiver: Receiver) {
        self.receiver = receiver
    }

    func wake() {
        let receiver = receiver
        Task { @MainActor in
            receiver.state?.deliver()
        }
    }
}

@MainActor
@Observable
public final class WindowState {
    private let session: Session

    public private(set) var page: Page = .storage
    private(set) var storage: Storage
    private(set) var outline: Outline
    private(set) var map: Drawn
    private(set) var selection: Selection
    private(set) var stores: [StoreItem]
    private(set) var plan: PlanView
    private(set) var planRows: [PlanItem]
    private(set) var planKept: [KeptItem]
    private(set) var outcomeRows: [OutcomeItem]
    private(set) var journal: Journal
    private(set) var journalRows: [RunItem]

    /// The list that should scroll to its selected row, with a count that tells one request
    /// from the next.
    private(set) var reveal: Reveal?
    private(set) var revealRequests = 0

    /// The filter's text and the order of the projects.
    var query = ""
    var order: Order = .size
    var grouping: StoreGrouping = .ecosystem

    /// Each request for the filter's focus, which the filter watches.
    private(set) var searchRequests = 0

    /// What closes the application once a run has ended.
    public var quit: () -> Void = {}

    /// A state of a new session, which reads the process's own environment.
    public init() {
        let receiver = Receiver()
        let session = Session(wake: Waker(receiver: receiver))
        self.session = session
        storage = session.storage()
        outline = session.outline()
        map = session.map()
        selection = session.selection()
        stores = session.stores()
        plan = session.plan()
        let rows = session.planRows()
        planRows = rows.rows
        planKept = rows.kept
        outcomeRows = session.outcomeRows()
        journal = session.journal()
        journalRows = session.journalRows()
        receiver.state = self
    }

    /// Copies each part of the screen that changed.
    private func draw(_ changes: Changes) {
        if changes.page { page = session.page() }
        if changes.storage { storage = session.storage() }
        if changes.outline { outline = session.outline() }
        if changes.map { map = session.map() }
        if changes.selection { selection = session.selection() }
        if changes.stores { stores = session.stores() }
        if changes.plan { plan = session.plan() }
        if changes.planRows {
            let rows = session.planRows()
            planRows = rows.rows
            planKept = rows.kept
        } else if changes.planMarks {
            // The rows keep their text and their places, so only a changed mark is written.
            let marks = session.planMarks()
            for position in planRows.indices where position < marks.count {
                if planRows[position].included != marks[position] {
                    planRows[position].included = marks[position]
                }
            }
        }
        if changes.outcome { outcomeRows = session.outcomeRows() }
        if changes.journal { journal = session.journal() }
        if changes.journalRows { journalRows = session.journalRows() }
        if let list = changes.reveal {
            reveal = list
            revealRequests += 1
        }
        if changes.quit { quit() }
    }

    /// Installs each result that waits in the session, and draws what they changed.
    fileprivate func deliver() {
        draw(session.deliver())
    }

    /// Asks the filter to take the keyboard's focus.
    public func search() {
        searchRequests += 1
    }

    /// Opens with the saved reading and measures.
    public func open() {
        draw(session.open())
        measure()
    }

    public func measure() { draw(session.measure()) }

    func arrange() { draw(session.arrange(query: query, order: order)) }
    func activate(row: Int) { draw(session.activate(row: Int32(row))) }
    func move(to row: Int32) { draw(session.moveTo(row: row)) }
    func open(row: Int32, open: Bool) { draw(session.openRow(row: row, open: open)) }
    func clear() { draw(session.clear()) }
    func pick(checkout: Int32) { draw(session.pick(checkout: checkout)) }
    func pickProject(frame: Int32) { draw(session.pickProject(frame: frame)) }

    func layout(width: Double, height: Double) {
        draw(session.layout(width: Float(width), height: Float(height)))
    }

    func group(by grouping: StoreGrouping) {
        self.grouping = grouping
        draw(session.groupStores(grouping: grouping))
    }

    func toggleStore(_ label: String) { draw(session.toggleStore(label: label)) }

    func planReclaim(tolerate: Bool) { draw(session.planReclaim(tolerate: tolerate)) }
    func planToggle(_ candidate: Int32) { draw(session.planToggle(candidate: candidate)) }
    func planPick(_ candidate: Int32) { draw(session.planPick(candidate: candidate)) }
    func planStep(_ step: Int32) { draw(session.planStep(step: step)) }
    func planAsk() { draw(session.planAsk()) }
    func planCancel() { draw(session.planCancel()) }
    func planApply() { draw(session.planApply()) }
    func planClose() { draw(session.planClose()) }

    /// Whether the window may close now. A run in progress keeps it open until the run ends.
    public func leave() -> Bool {
        let leave = session.leave()
        draw(leave.changes)
        return leave.mayClose
    }

    func history() { draw(session.history()) }
    func historyPick(_ run: Int32) { draw(session.historyPick(run: run)) }
    func historyStep(_ step: Int32) { draw(session.historyStep(step: step)) }
    func historyClose() { draw(session.historyClose()) }
}
