// The window's state against a real session of the model. No test asks for a slow act, so
// none measures the workstation, builds a plan, or reads the journal, and none opens a window.

import SudsBridge
import SwiftUI
import Testing

@testable import SudsWindow

@MainActor
@Suite struct WindowStateTests {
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
}
