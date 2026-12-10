// The outline's rows in an AppKit table. A SwiftUI List rediffed and updated every row at each
// change of the selection, and a lazy stack laid out every row above the one in view: at
// 100,000 rows either took seconds for one key. The table asks only for the rows in view, and
// a change of the selection redraws only the two rows that it concerns. Each row is still the
// SwiftUI row that the outline draws, so its text and its rules stay the model's.

import AppKit
import SudsBridge
import SwiftUI

struct OutlineTable: NSViewRepresentable {
    let rows: [RowItem]
    let selected: Int32?
    /// The row to bring into view, and the count of the request that asks for it.
    let reveal: Int?
    let revealRequests: Int
    let activate: (Int) -> Void

    static let rowHeight: CGFloat = 38

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeNSView(context: Context) -> NSScrollView {
        let table = NSTableView()
        table.style = .plain
        table.headerView = nil
        table.rowHeight = Self.rowHeight
        table.intercellSpacing = .zero
        table.gridStyleMask = .solidHorizontalGridLineMask
        table.gridColor = .separatorColor
        table.backgroundColor = .clear
        // The model owns the selection and the window owns the keys, so the table neither
        // selects a row nor takes the keyboard's focus.
        table.selectionHighlightStyle = .none
        table.refusesFirstResponder = true
        table.focusRingType = .none
        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("row"))
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        table.setAccessibilityLabel("Projects and their checkouts")
        table.dataSource = context.coordinator
        table.delegate = context.coordinator
        context.coordinator.table = table

        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.drawsBackground = false
        return scroll
    }

    /// The table takes the size that its card proposes. A view that fits the window's other
    /// cards asks each view for its ideal size, and AppKit would answer that question for a
    /// table by laying out every row.
    func sizeThatFits(_ proposal: ProposedViewSize, nsView: NSScrollView, context: Context) -> CGSize? {
        CGSize(width: proposal.width ?? 0, height: proposal.height ?? 0)
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        let coordinator = context.coordinator
        coordinator.activate = activate
        guard let table = coordinator.table else {
            return
        }
        if coordinator.rows != rows {
            coordinator.rows = rows
            coordinator.selected = selected
            table.reloadData()
            coordinator.mirror(in: table)
        } else {
            // The equal rows replace the held ones, so that the next comparison meets one
            // buffer and returns without reading each row.
            coordinator.rows = rows
            if coordinator.selected != selected {
                var changed = IndexSet()
                for row in [coordinator.selected, selected] {
                    if let row, Int(row) < rows.count {
                        changed.insert(Int(row))
                    }
                }
                coordinator.selected = selected
                table.reloadData(forRowIndexes: changed, columnIndexes: IndexSet(integer: 0))
                coordinator.mirror(in: table)
            }
        }
        if coordinator.revealRequests != revealRequests {
            coordinator.revealRequests = revealRequests
            if let reveal, reveal < rows.count {
                table.scrollRowToVisible(reveal)
            }
        }
    }

    @MainActor
    final class Coordinator: NSObject, NSTableViewDataSource, NSTableViewDelegate {
        weak var table: NSTableView?
        var rows: [RowItem] = []
        var selected: Int32?
        var revealRequests = 0
        var activate: (Int) -> Void = { _ in }

        /// Whether the coordinator itself is changing the table's selection.
        private var mirroring = false

        private static let cellIdentifier = NSUserInterfaceItemIdentifier("outline-row")

        /// Copies the model's selection into the table, so that an assistive application reads the
        /// selected row from the table itself. The table draws no highlight of its own, and it
        /// refuses a person's selection, so the model stays the selection's one authority.
        func mirror(in table: NSTableView) {
            var wanted = IndexSet()
            if let selected, Int(selected) < table.numberOfRows {
                wanted.insert(Int(selected))
            }
            if table.selectedRowIndexes == wanted {
                return
            }
            mirroring = true
            table.selectRowIndexes(wanted, byExtendingSelection: false)
            mirroring = false
        }

        /// A selection that the table changed on its own, as an assistive application may, goes
        /// back to the model's.
        func tableViewSelectionDidChange(_ notification: Notification) {
            guard !mirroring, let table = notification.object as? NSTableView else {
                return
            }
            mirror(in: table)
        }

        func numberOfRows(in tableView: NSTableView) -> Int {
            rows.count
        }

        func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
            guard row < rows.count else {
                return nil
            }
            let cell =
                tableView.makeView(withIdentifier: Self.cellIdentifier, owner: nil) as? OutlineCellView
                ?? OutlineCellView(identifier: Self.cellIdentifier)
            let activate = activate
            cell.show(
                OutlineCell(item: rows[row], selected: selected == Int32(row)) {
                    activate(row)
                })
            return cell
        }

        func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool {
            false
        }
    }
}

/// A table's cell that holds one row of the outline, and takes another row when the table
/// reuses it.
final class OutlineCellView: NSTableCellView {
    private let hosting = NSHostingView(rootView: OutlineCell.empty)

    init(identifier: NSUserInterfaceItemIdentifier) {
        super.init(frame: .zero)
        self.identifier = identifier
        hosting.translatesAutoresizingMaskIntoConstraints = false
        addSubview(hosting)
        NSLayoutConstraint.activate([
            hosting.leadingAnchor.constraint(equalTo: leadingAnchor),
            hosting.trailingAnchor.constraint(equalTo: trailingAnchor),
            hosting.topAnchor.constraint(equalTo: topAnchor),
            hosting.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("The outline builds its cells in code.")
    }

    func show(_ cell: OutlineCell) {
        hosting.rootView = cell
    }
}

/// One row of the outline with its ground, its click, and its accessibility.
struct OutlineCell: View {
    let item: RowItem?
    let selected: Bool
    let activate: () -> Void

    static let empty = OutlineCell(item: nil, selected: false) {}

    var body: some View {
        if let item {
            OutlineRow(item: item, selected: selected)
                // On the selection's ground, the secondary text and the figures take the
                // system's light tones, as they do in a list's own selection.
                .environment(\.backgroundProminence, selected ? .increased : .standard)
                .background(RowGround(selected: selected))
                .contentShape(Rectangle())
                .onTapGesture {
                    activate()
                }
                .accessibilityAddTraits(selected ? .isSelected : [])
                .accessibilityAction {
                    activate()
                }
        }
    }
}
