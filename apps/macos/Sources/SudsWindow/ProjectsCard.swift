// The projects' card: the filter and the order, the storage map, and the outline of each
// project with its checkouts. It follows the storage page of `apps/desktop/ui/window.slint`.

import SudsBridge
import SwiftUI

struct ProjectsCard: View {
    @Environment(WindowState.self) private var state
    @FocusState private var filtering: Bool
    /// What the pointer rests on in the map.
    @State private var hover = ""

    /// The least heights of the map and of the outline, and the legend's height, which are
    /// those of the Slint window.
    static let leastMap: CGFloat = 120
    static let leastOutline: CGFloat = 114
    private static let legendHeight: CGFloat = 26

    /// The map's height where the map and the outline share `free` points. Each keeps its
    /// least height, and the map takes two fifths of what remains.
    static func mapHeight(free: CGFloat) -> CGFloat {
        let surplus = max(0, free - leastMap - leastOutline)
        return leastMap + surplus * 2 / 5
    }

    var body: some View {
        @Bindable var state = state
        Card {
            VStack(spacing: 0) {
                HStack(spacing: 10) {
                    // At the window's least width the heading keeps its one line, and the count
                    // gives way first.
                    Heading("PROJECTS").fixedSize()
                    Caption(state.outline.checkoutCount).lineLimit(1)
                    Spacer(minLength: 8)
                    TextField("Filter by path", text: $state.query)
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 240)
                        .focused($filtering)
                        .accessibilityLabel("Filter the checkouts by path")
                    Picker("Order", selection: $state.order) {
                        Text("By size").tag(Order.size)
                        Text("By name").tag(Order.name)
                        Text("By last change").tag(Order.modified)
                        Text("By build state").tag(Order.buildState)
                    }
                    .labelsHidden()
                    .frame(width: 150)
                    .accessibilityLabel("Order of the projects and their checkouts")
                }
                .padding(.leading, 16)
                .padding(.trailing, 12)
                .padding(.vertical, 10)
                Divider()
                // The map and the outline share the height that the legend leaves, two parts to
                // three as in the Slint window, and neither goes beneath its least height.
                GeometryReader { geometry in
                    let free = max(0, geometry.size.height - Self.legendHeight - 1)
                    let mapHeight = Self.mapHeight(free: free)
                    VStack(spacing: 0) {
                        // The storage map: a rectangle's area is its size on disk.
                        StorageMap(hover: $hover)
                            .padding([.top, .horizontal], 10)
                            .frame(height: mapHeight)
                        HStack(spacing: 14) {
                            Caption(hover.isEmpty ? "Area is size on disk. Select a rectangle or a row." : hover)
                            Spacer(minLength: 8)
                            LegendKey(tint: Tones.main, text: "Repository")
                            LegendKey(tint: Tones.linked, text: "Worktree")
                            LegendKey(tint: Tones.build, text: "Build state")
                        }
                        .padding(.horizontal, 12)
                        .frame(height: Self.legendHeight)
                        Divider()
                        OutlineList()
                            .frame(height: max(Self.leastOutline, free - mapHeight))
                    }
                }
                .frame(minHeight: Self.leastMap + Self.legendHeight + 1 + Self.leastOutline)
            }
        }
        .onChange(of: state.query) { state.arrange() }
        .onChange(of: state.order) { state.arrange() }
        .onChange(of: state.searchRequests) { filtering = true }
    }
}

/// The storage map. One drawing holds every rectangle, so a map of many checkouts costs one
/// view.
private struct StorageMap: View {
    @Environment(WindowState.self) private var state
    @Binding var hover: String
    /// The frame and the tile beneath the pointer, by their identifiers.
    @State private var hoverFrame: Int32?
    @State private var hoverTile: Int32?

    private static func rect(x: Float, y: Float, w: Float, h: Float) -> CGRect {
        CGRect(x: CGFloat(x), y: CGFloat(y), width: CGFloat(max(0, w)), height: CGFloat(max(0, h)))
    }

    /// A frame's or a tile's rectangle, which leaves one point to its neighbor.
    private static func shown(x: Float, y: Float, w: Float, h: Float) -> CGRect {
        rect(x: x, y: y, w: w - 1, h: h - 1)
    }

    private func tile(at point: CGPoint) -> TileItem? {
        state.map.tiles.last { Self.shown(x: $0.x, y: $0.y, w: $0.w, h: $0.h).contains(point) }
    }

    private func frame(at point: CGPoint) -> FrameItem? {
        state.map.frames.last { Self.shown(x: $0.x, y: $0.y, w: $0.w, h: $0.h).contains(point) }
    }

    private func rest(at point: CGPoint?) {
        let tile = point.flatMap(tile(at:))
        let frame = point.flatMap(frame(at:))
        hoverTile = tile?.id
        hoverFrame = tile == nil ? frame?.id : nil
        hover = tile?.tip ?? frame?.tip ?? ""
    }

    private func click(at point: CGPoint) {
        if let tile = tile(at: point) {
            state.pick(checkout: tile.id)
        } else if let frame = frame(at: point) {
            state.pickProject(frame: frame.id)
        } else {
            state.clear()
        }
    }

    private func draw(_ context: GraphicsContext) {
        let selection = state.selection
        for frame in state.map.frames {
            let rect = Self.shown(x: frame.x, y: frame.y, w: frame.w, h: frame.h)
            let shape = Path(roundedRect: rect, cornerRadius: 2)
            context.fill(shape, with: .color(frame.detailed ? Tones.track : Tones.main))
            var inside = context
            inside.clip(to: shape)
            if !frame.detailed {
                let build = Self.rect(x: frame.bx, y: frame.by, w: frame.bw, h: frame.bh)
                inside.fill(Path(build), with: .color(Tones.build))
            }
            if frame.labelled {
                let name = Text(frame.name)
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(.secondary)
                inside.draw(name, at: CGPoint(x: rect.minX + 4, y: rect.minY + 7.5), anchor: .leading)
            }
            if frame.id == selection.frame {
                context.stroke(Path(roundedRect: rect.insetBy(dx: 1, dy: 1), cornerRadius: 2), with: .color(.primary), lineWidth: 2)
            } else if frame.id == hoverFrame {
                context.stroke(Path(roundedRect: rect.insetBy(dx: 1, dy: 1), cornerRadius: 2), with: .color(Tones.outline), lineWidth: 2)
            }
        }
        for tile in state.map.tiles {
            let rect = Self.shown(x: tile.x, y: tile.y, w: tile.w, h: tile.h)
            context.fill(Path(rect), with: .color(Color(tint: tile.tint)))
            var inside = context
            inside.clip(to: Path(rect))
            let build = Self.rect(x: tile.bx, y: tile.by, w: tile.bw, h: tile.bh)
            inside.fill(Path(build), with: .color(Tones.build))
            if tile.w > 64 && tile.h > 20 {
                let name = Text(tile.name).font(.system(size: 10)).foregroundStyle(.white)
                inside.draw(name, at: CGPoint(x: rect.minX + 5, y: rect.minY + 3), anchor: .topLeading)
            }
            if tile.id == selection.tile {
                context.stroke(Path(rect.insetBy(dx: 1, dy: 1)), with: .color(.primary), lineWidth: 2)
            } else if tile.id == hoverTile {
                context.stroke(Path(rect.insetBy(dx: 1, dy: 1)), with: .color(Tones.outline), lineWidth: 2)
            }
        }
    }

    var body: some View {
        GeometryReader { geometry in
            Canvas { context, _ in
                draw(context)
            }
            .contentShape(Rectangle())
            .onTapGesture { point in
                click(at: point)
            }
            .onContinuousHover { phase in
                switch phase {
                case .active(let point): rest(at: point)
                case .ended: rest(at: nil)
                }
            }
            .onChange(of: geometry.size, initial: true) {
                state.layout(width: geometry.size.width, height: geometry.size.height)
            }
        }
        .clipped()
        .accessibilityElement()
        .accessibilityLabel(
            "Storage map. Each rectangle's area is the size of a checkout, inside its project."
        )
    }
}

/// The outline: each project, and beneath an open one, its checkouts.
private struct OutlineList: View {
    @Environment(WindowState.self) private var state

    /// The selected row, when the last request to reveal a row concerns the outline.
    private var reveal: Int? {
        guard case .outline = state.reveal, let row = state.selection.row else {
            return nil
        }
        return Int(row)
    }

    var body: some View {
        OutlineTable(
            rows: state.outline.rows,
            selected: state.selection.row,
            reveal: reveal,
            revealRequests: state.revealRequests
        ) { position in
            state.activate(row: position)
        }
    }
}

struct OutlineRow: View {
    let item: RowItem
    let selected: Bool

    private var stateTint: Color {
        switch item.stateRank {
        case 1: Tones.main
        case 2: Tones.normal
        default: .secondary
        }
    }

    private var spoken: String {
        let kind = item.project ? "Project" : "Checkout"
        let standing = item.state.isEmpty ? "" : ", \(item.state)"
        return "\(kind) \(item.name), \(item.caption), \(item.total), \(item.build)\(standing)"
    }

    var body: some View {
        // A narrow row leaves out the last change, then the state, then the bar. Every row
        // fits against the same name area, with a checkout's indent inside it, so all the rows
        // at one width show the same columns. The detail states a hidden last change.
        ViewThatFits(in: .horizontal) {
            line(modified: true, state: true, bar: true)
            line(modified: false, state: true, bar: true)
            line(modified: false, state: false, bar: true)
            line(modified: false, state: false, bar: false)
        }
        .padding(.leading, 12)
        .padding(.trailing, 16)
        .frame(height: 38)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spoken)
        .accessibilityValue(item.project ? (item.open ? "expanded" : "collapsed") : "")
    }

    /// The least width of the name's area, which the fitting of a row measures against. It holds
    /// a checkout's indent, so a project and its checkouts fit at the same width.
    static let leastName: CGFloat = 162

    /// How far a checkout's name stands in from its project's.
    static let checkoutIndent: CGFloat = 22

    private func line(modified: Bool, state: Bool, bar: Bool) -> some View {
        HStack(spacing: 10) {
            Image(systemName: item.open ? "chevron.down" : "chevron.right")
                .font(.caption2.weight(.semibold))
                .foregroundStyle(.secondary)
                .frame(width: 12)
                .opacity(item.project ? 1 : 0)
            VStack(alignment: .leading, spacing: 1) {
                Text(item.name)
                    .fontWeight(item.project ? .semibold : .regular)
                    .foregroundStyle(selected ? Color(nsColor: .alternateSelectedControlTextColor) : .primary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Caption(item.caption)
            }
            .padding(.leading, item.project ? 0 : Self.checkoutIndent)
            .frame(minWidth: Self.leastName, idealWidth: Self.leastName, maxWidth: .infinity, alignment: .leading)
            if state {
                Text(item.state)
                    .font(.caption)
                    .foregroundStyle(stateTint)
                    .lineLimit(1)
                    .frame(width: 116, alignment: .trailing)
            }
            if bar {
                Split(share: item.share, buildShare: item.buildShare, fill: Color(tint: item.tint))
                    .frame(width: 150)
            }
            Text(item.total)
                .fontWeight(item.project ? .semibold : .regular)
                .monospacedDigit()
                .lineLimit(1)
                .frame(width: 78, alignment: .trailing)
            Caption(item.build).lineLimit(1).frame(width: 104, alignment: .trailing)
            if modified {
                Caption(item.modified).frame(width: 74, alignment: .trailing)
            }
        }
    }
}
