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

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 6) {
                // The level, the notices, and the buttons keep their whole labels at every
                // width. A narrower card first shortens the heading, then leaves out the time
                // of the measurement, then the heading.
                ViewThatFits(in: .horizontal) {
                    header(heading: true, time: true)
                    header(heading: true, time: false)
                    header(heading: false, time: false)
                }
                .frame(height: 24)
                HStack(alignment: .lastTextBaseline, spacing: 8) {
                    Text(storage.usage).font(.system(size: 24, weight: .semibold))
                    Text("of \(storage.ceiling)").foregroundStyle(.secondary)
                }
                Meter(share: storage.pressureShare, fill: tint, height: 8)
                Caption(storage.pressureFacts)
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(
            "Development storage, \(storage.usage) of \(storage.ceiling), \(storage.level)"
        )
    }

    /// The least width of the heading, which the fitting of the header measures against.
    private static let leastHeading: CGFloat = 96

    private func header(heading: Bool, time: Bool) -> some View {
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
                .popover(isPresented: $showingNotices, arrowEdge: .bottom) {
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
