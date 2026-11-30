// The window's whole content: the storage's cards, and beneath them the storage, the
// reclaim plan, or the history. It follows the root of `apps/desktop/ui/window.slint`, and
// its keys are that window's keys.

import SudsBridge
import SwiftUI

public struct WindowView: View {
    @Environment(WindowState.self) private var state
    @FocusState private var focused: Bool

    public init() {}

    private var storage: Storage { state.storage }

    public var body: some View {
        VStack(spacing: 12) {
            // Before the first reading, the window shows only that it measures.
            if !storage.measured && storage.notice.isEmpty {
                Busy(text: "Measuring the development storage…")
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            if !storage.notice.isEmpty {
                NoticeCard()
            }
            if storage.measured {
                HStack(alignment: .top, spacing: 12) {
                    PressureCard()
                    ClassesCard()
                }
                .fixedSize(horizontal: false, vertical: true)
                switch state.page {
                case .storage:
                    HStack(alignment: .top, spacing: 12) {
                        ProjectsCard()
                        VStack(spacing: 12) {
                            DetailPane()
                                // The pane grows only for a list of build directories, and
                                // then shares the column.
                                .layoutPriority(state.selection.builds.isEmpty ? 1 : 0)
                            StoresPane().frame(minHeight: 140)
                        }
                        .frame(width: 340)
                    }
                case .plan:
                    PlanPage()
                case .history:
                    HistoryPage()
                }
            } else if !storage.notice.isEmpty {
                Spacer(minLength: 0)
            }
        }
        .padding(12)
        .frame(minWidth: 880, minHeight: 560)
        .background(Color(nsColor: .windowBackgroundColor))
        .focusable()
        .focusEffectDisabled()
        .focused($focused)
        .onAppear { focused = true }
        .onChange(of: state.page) { focused = true }
        .onKeyPress(.downArrow) { step(1) }
        .onKeyPress(.upArrow) { step(-1) }
        .onKeyPress(.rightArrow) { fold(open: true) }
        .onKeyPress(.leftArrow) { fold(open: false) }
        .onKeyPress(.space) { mark() }
        .onKeyPress(.escape) { leave() }
    }

    /// The Down and the Up key: a move through the list of the page.
    private func step(_ step: Int32) -> KeyPress.Result {
        switch state.page {
        case .plan:
            state.planStep(step)
        case .history:
            state.historyStep(step)
        case .storage:
            let row = state.selection.row ?? -1
            let next = row + step
            // The first Down selects the first row, and a move stops at each end.
            if next >= 0 && next < Int32(state.outline.rows.count) && (step > 0 || row > 0) {
                state.move(to: next)
            }
        }
        return .handled
    }

    /// The Right and the Left key: a project opens or closes, and Left on a checkout moves
    /// to its project.
    private func fold(open: Bool) -> KeyPress.Result {
        guard state.page == .storage, let row = state.selection.row else {
            return .ignored
        }
        state.open(row: row, open: open)
        return .handled
    }

    /// The Space key marks the plan's selected removal.
    private func mark() -> KeyPress.Result {
        guard state.page == .plan, let selected = state.plan.selected else {
            return .ignored
        }
        state.planToggle(selected)
        return .handled
    }

    /// The Escape key leaves the page, or lets the selection go.
    private func leave() -> KeyPress.Result {
        switch state.page {
        case .plan:
            if state.plan.applying {
                return .ignored
            }
            state.planClose()
        case .history:
            state.historyClose()
        case .storage:
            state.clear()
        }
        return .handled
    }
}

/// The reason that the last reading showed nothing, with a way to measure again.
private struct NoticeCard: View {
    @Environment(WindowState.self) private var state

    var body: some View {
        Card {
            HStack(spacing: 12) {
                Text(state.storage.notice)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if !state.storage.measured {
                    Button {
                        state.measure()
                    } label: {
                        Image(systemName: "arrow.clockwise")
                    }
                    .buttonStyle(.borderless)
                    .disabled(state.storage.loading)
                    .help("Measure again")
                    .accessibilityLabel("Measure again")
                }
            }
            .padding(12)
        }
    }
}
