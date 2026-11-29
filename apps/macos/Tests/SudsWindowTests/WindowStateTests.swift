// The window's state against a real session of the model. No test measures the workstation or
// builds a plan, and none opens a window. One test shows the reading of `docs/assets`, and one
// reads the journal of an empty home, so a result crosses from Rust to this state.

import Foundation
import SudsBridge
import SwiftUI
import Testing

@testable import SudsWindow

// Two tests change the process's environment, so the suite runs one test at a time.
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
        setenv("SUDS_SHOW_READING", reading, 1)
        defer { unsetenv("SUDS_SHOW_READING") }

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

    @Test func aResultOfASlowActReachesTheStateThroughItsWake() async throws {
        let home = FileManager.default.temporaryDirectory
            .appendingPathComponent("suds-window-tests-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: false)
        let real = ProcessInfo.processInfo.environment["HOME"]
        setenv("HOME", home.path, 1)
        defer {
            if let real {
                setenv("HOME", real, 1)
            }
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
}
