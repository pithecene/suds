// The storage's cards: the pressure against the ceiling, and the classes of development
// storage. They follow the first row of `apps/desktop/ui/window.slint`.

import AppKit
import SudsBridge
import SwiftUI

/// The pressure's card, with the window's buttons.
struct PressureCard: View {
    @Environment(WindowState.self) private var state
    @State private var showingNotices = false

    private var storage: Storage { state.storage }
    private var tint: Color { Tones.level(storage.levelRank) }

    private var noticeCount: String {
        storage.notices.count == 1 ? "1 notice" : "\(storage.notices.count) notices"
    }

    /// The card's width inside its padding.
    @State private var width: CGFloat = 0
    /// The width that the header needs with its heading and its time.
    @State private var widthWithTime: CGFloat = 0
    /// The width that the header needs with its heading alone.
    @State private var widthWithHeading: CGFloat = 0

    var body: some View {
        // A narrow card shortens the heading, then moves the time to a line of its own, then
        // leaves out the heading. It compares widths that change only with the window or the
        // text: a view that fitted its children at each layout cost 80 ms a key at 100,000 rows.
        let fullHeader = width == 0 || width >= widthWithTime
        let withHeading = fullHeader || width >= widthWithHeading
        Card {
            content(heading: withHeading, timeInHeader: fullHeader)
                .frame(maxWidth: .infinity, alignment: .leading)
                .onGeometryChange(for: CGFloat.self) { proxy in
                    proxy.size.width
                } action: { measured in
                    width = measured
                }
                .background(alignment: .topLeading) {
                    measures
                }
                .padding(12)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(
            "Development storage, \(storage.usage) of \(storage.ceiling), \(storage.level)"
        )
    }

    /// Two headers that nobody sees, each at its ideal width, which tell the card the widths
    /// that its header needs.
    private var measures: some View {
        VStack(alignment: .leading, spacing: 0) {
            header(heading: true, time: true, live: false)
                .fixedSize()
                .onGeometryChange(for: CGFloat.self) { proxy in
                    proxy.size.width
                } action: { measured in
                    widthWithTime = measured
                }
            header(heading: true, time: false, live: false)
                .fixedSize()
                .onGeometryChange(for: CGFloat.self) { proxy in
                    proxy.size.width
                } action: { measured in
                    widthWithHeading = measured
                }
        }
        .hidden()
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    private func content(heading: Bool, timeInHeader: Bool) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            // The header asks for no width of its own, so the form that the card chooses
            // never widens the card that the choice measures.
            header(heading: heading, time: timeInHeader)
                .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
                .frame(height: 24)
            HStack(alignment: .lastTextBaseline, spacing: 8) {
                Text(storage.usage).font(.system(size: 24, weight: .semibold))
                Text("of \(storage.ceiling)").foregroundStyle(.secondary)
            }
            Meter(share: storage.pressureShare, fill: tint, height: 8)
            Caption(storage.pressureFacts)
            if !timeInHeader && !storage.caption.isEmpty {
                Caption(storage.caption)
            }
        }
    }

    /// The least width of the heading, which the header's measure counts.
    private static let leastHeading: CGFloat = 96

    /// The header. A header that only measures, `live` false, presents no notices.
    private func header(heading: Bool, time: Bool, live: Bool = true) -> some View {
        HStack(spacing: 8) {
            if heading {
                Heading("DEVELOPMENT STORAGE")
                    .lineLimit(1)
                    .frame(minWidth: Self.leastHeading, idealWidth: Self.leastHeading, alignment: .leading)
            }
            Pill(text: storage.level, tint: tint).fixedSize()
            // The notices stand behind a chip, so their count never moves the storage.
            if !storage.notices.isEmpty {
                Button {
                    showingNotices = true
                } label: {
                    Pill(text: noticeCount, tint: Tones.soft)
                }
                .fixedSize()
                .buttonStyle(.plain)
                .accessibilityLabel("\(noticeCount). Return shows them.")
                .popover(isPresented: live ? $showingNotices : .constant(false), arrowEdge: .bottom) {
                    NoticeList(notices: storage.notices)
                }
            }
            Spacer(minLength: 8)
            if time {
                Caption(storage.caption).fixedSize()
            }
            if storage.loading {
                ProgressView().controlSize(.small)
            }
            if state.page == .storage {
                Button("Free space…") {
                    state.planReclaim(tolerate: false)
                }
                .fixedSize()
                .disabled(storage.loading)
                .accessibilityLabel(
                    "Free space. Suds plans what it can remove and removes nothing before an approval."
                )
                Button("History") {
                    state.history()
                }
                .fixedSize()
                .accessibilityLabel("History. Each run that the journal records.")
            }
            Button {
                state.measure()
            } label: {
                Image(systemName: "arrow.clockwise")
            }
            .buttonStyle(.borderless)
            .disabled(storage.loading)
            .help("Measure again")
            .accessibilityLabel("Measure again. Command and R does the same.")
            Button {
                showAbout()
            } label: {
                Image(systemName: "info.circle")
            }
            .buttonStyle(.borderless)
            .help("About Suds")
            .accessibilityLabel("About Suds")
        }
    }
}

/// The notices of a whole reading, one for each line.
struct NoticeList: View {
    let notices: [String]
    /// The height that the whole list asks for.
    @State private var height: CGFloat = 0

    /// The most that the popover shows before its list scrolls.
    static let most: CGFloat = 360

    /// The height of the popover's list for a list that asks for `asked` points: its own
    /// height up to the limit, and the limit past it. The frame keeps one point before the
    /// first measurement, because a list without height reports none.
    static func shown(asked: CGFloat) -> CGFloat {
        min(max(asked, 1), most)
    }

    var body: some View {
        // A reading may hold a notice for each store that a trim failed on. A short list
        // keeps its own height, and a long one scrolls beneath the limit.
        ScrollView {
            list.background(
                GeometryReader { geometry in
                    Color.clear
                        .onAppear { height = geometry.size.height }
                        .onChange(of: geometry.size.height) { _, new in height = new }
                }
            )
        }
        .frame(width: 460, height: Self.shown(asked: height))
    }

    private var list: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(Array(notices.enumerated()), id: \.offset) { position, notice in
                if position > 0 {
                    Divider()
                }
                Text(notice)
                    .font(.callout)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(14)
        .frame(width: 460, alignment: .leading)
    }
}

/// Shows the system's About panel with what this build states of itself.
@MainActor
public func showAbout() {
    let notice = buildNotice().joined(separator: "\n")
    let credits = NSAttributedString(
        string: "Bounded development storage for one workstation.\n\n\(notice)",
        attributes: [
            .font: NSFont.systemFont(ofSize: NSFont.smallSystemFontSize),
            .foregroundColor: NSColor.secondaryLabelColor,
        ]
    )
    NSApp.orderFrontStandardAboutPanel(options: [
        .applicationName: "Suds",
        .applicationVersion: build(),
        .version: "",
        .credits: credits,
    ])
}

/// The card of the storage's classes, each with its share of the whole.
struct ClassesCard: View {
    @Environment(WindowState.self) private var state

    private var classes: [ClassItem] { state.storage.classes }

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 8) {
                Heading("BY CLASS").frame(height: 24)
                ShareBar(classes: classes)
                // The classes stand in two columns, so the card stays as tall as the pressure's.
                HStack(alignment: .top, spacing: 24) {
                    ForEach(0..<2, id: \.self) { column in
                        VStack(alignment: .leading, spacing: 6) {
                            let lines = Array(classes.enumerated()).filter { $0.offset % 2 == column }
                            ForEach(lines, id: \.offset) { _, item in
                                ClassLine(item: item)
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Storage by class")
    }
}

/// One bar that each class divides by its share.
private struct ShareBar: View {
    let classes: [ClassItem]

    var body: some View {
        GeometryReader { geometry in
            let shown = classes.filter { $0.share > 0 }
            let gaps = CGFloat(max(shown.count - 1, 0)) * 2
            let whole = CGFloat(shown.reduce(0) { $0 + $1.share })
            HStack(spacing: 2) {
                ForEach(Array(shown.enumerated()), id: \.offset) { _, item in
                    let part = whole > 0 ? CGFloat(item.share) / whole : 0
                    RoundedRectangle(cornerRadius: 3)
                        .fill(Color(tint: item.tint))
                        .frame(width: max(0, (geometry.size.width - gaps) * part))
                }
            }
        }
        .frame(height: 12)
        .accessibilityHidden(true)
    }
}

private struct ClassLine: View {
    let item: ClassItem

    var body: some View {
        HStack(spacing: 8) {
            Circle().fill(Color(tint: item.tint)).frame(width: 8, height: 8)
            Text(item.label).font(.callout)
            Caption(item.detail)
        }
        .frame(height: 18)
        .accessibilityElement(children: .combine)
    }
}
