// The window's state against a real session of the model. No test measures the workstation or
// builds a plan, and none opens a window. One test shows the reading of `docs/assets`, and one
// reads the journal of an empty home, so a result crosses from Rust to this state.

import AppKit
import Foundation
import SudsBridge
import SwiftUI
import Testing

@testable import SudsWindow

// Two tests change the process's environment, so the suite runs one test at a time.
/// Sets a variable of the process's environment, and returns what puts back its value or
/// its absence.
private func override(_ name: String, with value: String) -> () -> Void {
    let before = ProcessInfo.processInfo.environment[name]
    setenv(name, value, 1)
    return {
        if let before {
            setenv(name, before, 1)
        } else {
            unsetenv(name)
        }
    }
}

/// A delegate that records what reaches it and answers a close request as told.
@MainActor
private final class Recorder: NSObject, NSWindowDelegate {
    private(set) var resizes = 0

    func windowDidResize(_ notification: Notification) {
        resizes += 1
    }
}

@MainActor
@Suite(.serialized) struct WindowStateTests {
    @Test func aNewWindowShowsTheStorageAndHoldsNoReading() {
        let state = WindowState()
        #expect(state.page == .storage)
        #expect(!state.storage.measured)
        #expect(state.outline.rows.isEmpty)
        #expect(state.selection.row == nil)
    }

    @Test func anApprovalWithoutAPlanStartsNoRun() {
        let state = WindowState()
        // The first press asks about nothing while no plan stands.
        state.planAsk()
        #expect(!state.plan.confirming)
        state.planApply()
        #expect(!state.plan.applying)
    }

    @Test func theWindowMayCloseWhileNoRunRemovesDirectories() {
        let state = WindowState()
        #expect(state.leave())
        #expect(!state.plan.closing)
    }

    @Test func aRequestForTheFiltersFocusCountsOnce() {
        let state = WindowState()
        state.search()
        #expect(state.searchRequests == 1)
    }

    @Test func aTintIsItsRedItsGreenAndItsBlue() {
        let resolved = Color(tint: 0x4c7fe0).resolve(in: EnvironmentValues())
        #expect(abs(Double(resolved.red) - 0x4c / 255.0) < 0.01)
        #expect(abs(Double(resolved.green) - 0x7f / 255.0) < 0.01)
        #expect(abs(Double(resolved.blue) - 0xe0 / 255.0) < 0.01)
    }

    @Test func aNamedReadingReachesTheOutlineAndTheSelection() throws {
        // This file stands four directories beneath the repository's root.
        var root = URL(fileURLWithPath: #filePath)
        for _ in 0..<5 {
            root.deleteLastPathComponent()
        }
        let reading = root.appendingPathComponent("docs/assets/reading.json").path
        let restore = override("SUDS_SHOW_READING", with: reading)
        defer { restore() }

        let state = WindowState()
        // A window that shows a named reading measures nothing.
        state.open()
        #expect(state.storage.measured)
        #expect(!state.storage.loading)
        #expect(!state.storage.classes.isEmpty)
        try #require(!state.outline.rows.isEmpty)

        state.move(to: 0)
        #expect(state.selection.row == 0)
        #expect(state.selection.hasDetail)
        #expect(state.selection.name == state.outline.rows[0].name)
    }

    @Test func aFilterThatHidesTheSelectedCheckoutRedrawsTheDetail() throws {
        var root = URL(fileURLWithPath: #filePath)
        for _ in 0..<5 {
            root.deleteLastPathComponent()
        }
        let reading = root.appendingPathComponent("docs/assets/reading.json").path
        let restore = override("SUDS_SHOW_READING", with: reading)
        defer { restore() }

        let state = WindowState()
        state.open()
        try #require(!state.outline.rows.isEmpty)
        // A checkout's detail lists more facts than an empty selection, and the view draws
        // each of them before the filter lets the checkout go.
        state.move(to: 0)
        state.open(row: 0, open: true)
        state.move(to: 1)
        try #require(!state.selection.facts.isEmpty)

        // The view is drawn in a hosting view that no window shows.
        let hosting = NSHostingView(rootView: WindowView().environment(state))
        hosting.frame = NSRect(x: 0, y: 0, width: 1280, height: 820)
        hosting.layoutSubtreeIfNeeded()

        state.query = "no checkout holds this text"
        state.arrange()
        #expect(state.selection.facts.isEmpty)
        // The detail pane drew a fact for each position before, and draws none now.
        hosting.layoutSubtreeIfNeeded()
        #expect(!state.selection.hasDetail)
    }

    @Test func theOutlinesTableHoldsARowForEachRowOfTheModel() throws {
        var root = URL(fileURLWithPath: #filePath)
        for _ in 0..<5 {
            root.deleteLastPathComponent()
        }
        let reading = root.appendingPathComponent("docs/assets/reading.json").path
        let restore = override("SUDS_SHOW_READING", with: reading)
        defer { restore() }

        let state = WindowState()
        state.open()
        try #require(!state.outline.rows.isEmpty)
        let hosting = NSHostingView(rootView: WindowView().environment(state))
        hosting.frame = NSRect(x: 0, y: 0, width: 1280, height: 820)
        hosting.layoutSubtreeIfNeeded()
        let table = try #require(Self.table(in: hosting))
        #expect(table.numberOfRows == state.outline.rows.count)

        // Opening a project adds its checkouts' rows, and a filter that holds no path empties
        // the table.
        state.open(row: 0, open: true)
        hosting.layoutSubtreeIfNeeded()
        #expect(table.numberOfRows == state.outline.rows.count)
        state.query = "no checkout holds this text"
        state.arrange()
        hosting.layoutSubtreeIfNeeded()
        #expect(table.numberOfRows == 0)
    }

    @Test func theOutlinesTableReportsTheModelsSelection() throws {
        var root = URL(fileURLWithPath: #filePath)
        for _ in 0..<5 {
            root.deleteLastPathComponent()
        }
        let reading = root.appendingPathComponent("docs/assets/reading.json").path
        let restore = override("SUDS_SHOW_READING", with: reading)
        defer { restore() }

        let state = WindowState()
        state.open()
        try #require(state.outline.rows.count > 1)
        let hosting = NSHostingView(rootView: WindowView().environment(state))
        hosting.frame = NSRect(x: 0, y: 0, width: 1280, height: 820)
        hosting.layoutSubtreeIfNeeded()
        let table = try #require(Self.table(in: hosting))
        #expect(table.selectedRow == -1)

        // An assistive application reads the selected row from the table, so the table holds
        // the model's selection after each move and lets it go after a clear.
        state.move(to: 1)
        hosting.layoutSubtreeIfNeeded()
        #expect(state.selection.row == 1)
        #expect(table.selectedRow == 1)
        #expect(table.accessibilitySelectedRows()?.count == 1)

        // An assistive application that clears the table's selection leaves the model's, and
        // the table takes the model's selection back.
        table.setAccessibilitySelectedRows([])
        hosting.layoutSubtreeIfNeeded()
        #expect(state.selection.row == 1)
        #expect(table.selectedRow == 1)
        table.deselectAll(nil)
        #expect(table.selectedRow == 1)

        state.move(to: 0)
        hosting.layoutSubtreeIfNeeded()
        #expect(table.selectedRow == 0)
        state.clear()
        hosting.layoutSubtreeIfNeeded()
        #expect(state.selection.row == nil)
        #expect(table.selectedRow == -1)
    }

    /// The first table beneath `view`.
    private static func table(in view: NSView) -> NSTableView? {
        if let table = view as? NSTableView {
            return table
        }
        for child in view.subviews {
            if let table = table(in: child) {
                return table
            }
        }
        return nil
    }

    @Test func aResultOfASlowActReachesTheStateThroughItsWake() async throws {
        let home = FileManager.default.temporaryDirectory
            .appendingPathComponent("suds-window-tests-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: false)
        let restore = override("HOME", with: home.path)
        defer {
            restore()
            try? FileManager.default.removeItem(at: home)
        }

        // The session reads its home once, here, so the act reads the empty home's journal.
        let state = WindowState()
        state.history()
        #expect(state.page == .history)
        #expect(state.journal.loading)

        // The wake arrives from the act's thread, and the state takes the result on this one.
        for _ in 0..<600 where state.journal.loading {
            try await Task.sleep(for: .milliseconds(50))
        }
        #expect(!state.journal.loading)
        #expect(state.journal.error.isEmpty)
        #expect(state.journalRows.isEmpty)
    }

    @Test func theModelsRefusalKeepsTheWindowOpenWhateverTheOtherDelegateSays() {
        let closing = ClosingDelegate()
        var asked = 0
        closing.mayClose = { false }
        #expect(!closing.decide { asked += 1; return true })
        // A refusal ends the question, so the other delegate hears nothing of it.
        #expect(asked == 0)

        closing.mayClose = { true }
        #expect(closing.decide { asked += 1; return true })
        #expect(!closing.decide { asked += 1; return false })
        #expect(asked == 2)
    }

    @Test func everyOtherMessageGoesToTheDelegateThatStoodThere() {
        let closing = ClosingDelegate()
        let resize = #selector(NSWindowDelegate.windowDidResize(_:))
        // Alone, the closing delegate answers the close request and nothing else.
        #expect(closing.responds(to: #selector(NSWindowDelegate.windowShouldClose(_:))))
        #expect(!closing.responds(to: resize))
        #expect(closing.forwardingTarget(for: resize) == nil)

        let recorder = Recorder()
        closing.wrap(recorder)
        #expect(closing.responds(to: resize))
        #expect(closing.forwardingTarget(for: resize) as AnyObject? === recorder)
        // A message that the closing delegate does not answer reaches the other one, once.
        let proxy: NSWindowDelegate = closing
        proxy.windowDidResize?(Notification(name: NSWindow.didResizeNotification))
        #expect(recorder.resizes == 1)
        #expect(!closing.responds(to: #selector(NSWindowDelegate.windowDidMove(_:))))
    }

    @Test func theMapAndTheOutlineShareTheSurplusTwoPartsToThree() {
        let least = ProjectsCard.leastMap + ProjectsCard.leastOutline
        // Beneath both least heights, each keeps its own.
        #expect(ProjectsCard.mapHeight(free: least - 40) == ProjectsCard.leastMap)
        #expect(ProjectsCard.mapHeight(free: least) == ProjectsCard.leastMap)
        // Thirty points more give the map twelve and the outline eighteen.
        #expect(ProjectsCard.mapHeight(free: least + 30) == ProjectsCard.leastMap + 12)
    }

    @Test func theNoticeListKeepsItsOwnHeightUpToTheLimit() {
        let most = NoticeList.most
        #expect(NoticeList.shown(asked: 120) == 120)
        #expect(NoticeList.shown(asked: most) == most)
        #expect(NoticeList.shown(asked: most + 500) == most)
        // A list that grows short again takes its own height again.
        #expect(NoticeList.shown(asked: 80) == 80)
        // Before the first measurement the list still has a height to measure in.
        #expect(NoticeList.shown(asked: 0) == 1)
    }
}
