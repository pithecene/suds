// The history's page: each run that the journal records, and the steps of the selected run.
// It follows the history's page of `apps/desktop/ui/window.slint`.

import SudsBridge
import SwiftUI

struct HistoryPage: View {
    @Environment(WindowState.self) private var state

    private var journal: Journal { state.journal }

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Card {
                VStack(spacing: 0) {
                    HStack(spacing: 10) {
                        Heading("HISTORY")
                        Caption(journal.summary)
                        Spacer(minLength: 8)
                        Button("Back") {
                            state.historyClose()
                        }
                        .accessibilityLabel("Return to the storage. Escape does the same.")
                    }
                    .padding(.leading, 16)
                    .padding(.trailing, 12)
                    .frame(height: 46)
                    Divider()
                    runs
                }
            }
            .accessibilityElement(children: .contain)
            .accessibilityLabel("History")

            StepsPane().frame(width: 400)
        }
    }

    @ViewBuilder
    private var runs: some View {
        if journal.loading {
            Busy(text: "Reading the journal…")
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if !journal.error.isEmpty {
            Text(journal.error)
                .fixedSize(horizontal: false, vertical: true)
                .padding(16)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else if state.journalRows.isEmpty {
            VStack(spacing: 6) {
                Text("The journal records no run.").fontWeight(.semibold)
                Caption("A reclaim, a store's trim, and a move each leave a run here.")
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            ScrollViewReader { proxy in
                List {
                    ForEach(state.journalRows, id: \.id) { row in
                        let picked = journal.selected == row.id
                        RunRow(row: row, selected: picked)
                            .listRowInsets(EdgeInsets())
                            .environment(\.backgroundProminence, picked ? .increased : .standard)
                            .listRowBackground(RowGround(selected: picked))
                            .contentShape(Rectangle())
                            .onTapGesture {
                                state.historyPick(row.id)
                            }
                            .accessibilityAddTraits(picked ? .isSelected : [])
                            .accessibilityAction {
                                state.historyPick(row.id)
                            }
                            .id(row.id)
                    }
                }
                .listStyle(.plain)
                .environment(\.defaultMinListRowHeight, 44)
                .accessibilityLabel(
                    "Runs that the journal records, most recent first. Up and Down select a run."
                )
                .onChange(of: state.revealRequests) {
                    if case .history(let row) = state.reveal {
                        // The model reveals a row by its position, and the list names each row by its id.
                        if Int(row) < state.journalRows.count {
                            proxy.scrollTo(state.journalRows[Int(row)].id)
                        }
                    }
                }
            }
        }
    }
}

private struct RunRow: View {
    let row: RunItem
    let selected: Bool

    private var spoken: String {
        let freed = row.size.isEmpty ? "" : ", freed \(row.size)"
        return "\(row.name), \(row.state), \(row.caption)\(freed)"
    }

    var body: some View {
        let text = Color(nsColor: .alternateSelectedControlTextColor)
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 1) {
                Text(row.name)
                    .foregroundStyle(selected ? text : .primary)
                    .lineLimit(1)
                Caption(row.caption)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Pill(text: row.state, tint: selected ? text : Tones.outcome(row.rank))
            Text(row.size)
                .monospacedDigit()
                .frame(width: 84, alignment: .trailing)
        }
        .padding(.horizontal, 16)
        .frame(height: 44)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spoken)
    }
}

/// What the selected run did with each path.
private struct StepsPane: View {
    @Environment(WindowState.self) private var state

    var body: some View {
        let journal = state.journal
        Card {
            VStack(alignment: .leading, spacing: 8) {
                VStack(alignment: .leading, spacing: 4) {
                    Heading("RUN")
                    if journal.selected == nil {
                        note("Select a run to read what it did with each path.")
                    } else {
                        Text(journal.run)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                        if journal.steps.isEmpty {
                            note("The journal records no step of this run.")
                        }
                    }
                }
                .padding(.horizontal, 16)
                List {
                    ForEach(Array(journal.steps.enumerated()), id: \.offset) { _, step in
                        StepRow(done: step.done, name: step.name, detail: step.detail, tall: !step.done)
                            .listRowInsets(EdgeInsets())
                            .accessibilityElement(children: .ignore)
                            // A screen reader receives the whole path, and the row shows its end.
                            .accessibilityLabel("\(step.path), \(step.detail)")
                    }
                }
                .listStyle(.plain)
                .accessibilityLabel("What the run did with each path")
            }
            .padding(.top, 16)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Steps of the selected run")
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .font(.caption)
            .foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
    }
}
