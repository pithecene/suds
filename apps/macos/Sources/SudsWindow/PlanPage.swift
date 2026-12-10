// The reclaim plan's page: each removal with its mark, the evidence of the selected one,
// what the plan keeps, and the run that follows an approval. It follows the plan's page of
// `apps/desktop/ui/window.slint`. The model owns the approval: the first press asks once
// more, and only the second press starts a run.

import SudsBridge
import SwiftUI

struct PlanPage: View {
    @Environment(WindowState.self) private var state

    private var plan: PlanView { state.plan }
    private var working: Bool { plan.planning || plan.applying }
    /// The header keeps the plan's summary through a run, as the Slint window does.
    private var summary: String { plan.planning || plan.hasOutcome ? "" : plan.summary }

    private var progress: String {
        plan.applying ? "Removing what the plan names…" : "Planning what Suds can remove…"
    }

    private var progressNote: String {
        if plan.closing {
            return "The window closes once the run ends."
        }
        if plan.applying {
            return "Suds verifies each directory again before it removes it."
        }
        return "Suds asks Git about each checkout and reads the working directory of each process. Nothing changes."
    }

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Card {
                VStack(spacing: 0) {
                    HStack(spacing: 10) {
                        Heading(plan.hasOutcome ? "RECLAIM RUN" : "RECLAIM PLAN")
                        Caption(summary)
                        Spacer(minLength: 8)
                        Button(plan.hasOutcome ? "Done" : "Back") {
                            state.planClose()
                        }
                        .disabled(plan.applying)
                        .accessibilityLabel("Return to the storage. Escape does the same.")
                    }
                    .padding(.leading, 16)
                    .padding(.trailing, 12)
                    .frame(height: 46)
                    Divider()
                    content
                }
            }
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Reclaim plan")

            VStack(spacing: 12) {
                EvidencePane()
                KeptPane()
            }
            .frame(width: 340)
        }
    }

    @ViewBuilder
    private var content: some View {
        if working {
            VStack(spacing: 10) {
                Busy(text: progress)
                Caption(progressNote)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if !plan.error.isEmpty {
            Text(plan.error)
                .fixedSize(horizontal: false, vertical: true)
                .padding(16)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else if plan.hasOutcome {
            OutcomeList()
        } else {
            PlanList()
        }
    }
}

/// What a run did with each directory.
private struct OutcomeList: View {
    @Environment(WindowState.self) private var state

    var body: some View {
        VStack(spacing: 0) {
            Text(state.plan.outcomeSummary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(16)
                .frame(maxWidth: .infinity, alignment: .leading)
            Divider()
            List {
                ForEach(Array(state.outcomeRows.enumerated()), id: \.offset) { _, result in
                    StepRow(done: result.removed, name: result.path, detail: result.detail)
                        .listRowInsets(EdgeInsets())
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel("\(result.path), \(result.detail)")
                }
            }
            .listStyle(.plain)
            .accessibilityLabel("What the run did with each directory")
        }
    }
}

/// One line of a run: whether the step succeeded, its path, and what happened.
struct StepRow: View {
    let done: Bool
    let name: String
    let detail: String
    /// A step that did not succeed shows its reason on two lines.
    var tall = false

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: done ? "checkmark" : "minus")
                .font(.caption.weight(.semibold))
                .foregroundStyle(done ? Tones.normal : Tones.soft)
                .frame(width: 14)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 1) {
                Text(name).lineLimit(1).truncationMode(.middle)
                Text(detail)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(tall ? 2 : 1)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 16)
        .frame(height: tall ? 54 : 38)
    }
}

/// The plan's removals, the notice above them, and the approval beneath them.
private struct PlanList: View {
    @Environment(WindowState.self) private var state

    private var plan: PlanView { state.plan }

    var body: some View {
        VStack(spacing: 0) {
            if !plan.hidden.isEmpty {
                HStack(spacing: 12) {
                    Text(plan.hidden)
                        .font(.callout)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if plan.held {
                        Button("Plan without them") {
                            state.planReclaim(tolerate: true)
                        }
                        .accessibilityLabel(
                            "Plan again, and proceed although the system hides those processes"
                        )
                    }
                }
                .padding(.vertical, 12)
                .padding(.leading, 16)
                .padding(.trailing, 12)
                Divider()
            }
            if state.planRows.isEmpty {
                VStack(spacing: 6) {
                    Text("The plan removes nothing.").fontWeight(.semibold)
                    Caption("Each directory that Suds considered has a reason to stay.")
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                rows
            }
            Divider()
            HStack(spacing: 12) {
                Text(plan.prompt)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if plan.confirming {
                    Button("Cancel", role: .cancel) {
                        state.planCancel()
                    }
                }
                Button(plan.action, role: plan.confirming ? .destructive : nil) {
                    if plan.confirming {
                        state.planApply()
                    } else {
                        state.planAsk()
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(plan.count <= 0)
                .accessibilityLabel(plan.actionLabel)
            }
            .padding(.vertical, 12)
            .padding(.leading, 16)
            .padding(.trailing, 12)
            .frame(minHeight: 56)
        }
    }

    private var rows: some View {
        ScrollViewReader { proxy in
            List {
                ForEach(state.planRows, id: \.id) { row in
                    let picked = plan.selected == row.id
                    PlanRow(row: row, selected: picked) {
                        state.planToggle(row.id)
                    }
                    .listRowInsets(EdgeInsets())
                    .environment(\.backgroundProminence, picked ? .increased : .standard)
                    .listRowBackground(RowGround(selected: picked))
                    .contentShape(Rectangle())
                    .onTapGesture {
                        state.planPick(row.id)
                    }
                    .accessibilityAddTraits(picked ? .isSelected : [])
                    .id(row.id)
                }
            }
            .listStyle(.plain)
            .environment(\.defaultMinListRowHeight, 44)
            .accessibilityLabel(
                "Directories that the plan removes, largest first. Up and Down select a removal, and Space marks it."
            )
            .onChange(of: state.revealRequests) {
                if case .plan(let row) = state.reveal {
                    // The model reveals a row by its position, and the list names each row by its id.
                    if Int(row) < state.planRows.count {
                        proxy.scrollTo(state.planRows[Int(row)].id)
                    }
                }
            }
        }
    }
}

private struct PlanRow: View {
    let row: PlanItem
    let selected: Bool
    let toggle: () -> Void

    var body: some View {
        let included = Binding(get: { row.included }, set: { _ in toggle() })
        HStack(spacing: 12) {
            Toggle("Remove \(row.name)", isOn: included)
                .toggleStyle(.checkbox)
                .labelsHidden()
            RoundedRectangle(cornerRadius: 2)
                .fill(row.checkout ? Tones.linked : Tones.build)
                .frame(width: 8, height: 8)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 1) {
                Text(row.name)
                    .foregroundStyle(selected ? Color(nsColor: .alternateSelectedControlTextColor) : .primary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .opacity(row.included ? 1 : 0.5)
                Caption(row.caption)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Text(row.size)
                .monospacedDigit()
                .opacity(row.included ? 1 : 0.5)
                .frame(width: 84, alignment: .trailing)
        }
        .padding(.horizontal, 16)
        .frame(height: 44)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("\(row.name), \(row.caption), \(row.size), \(row.reason)")
    }
}

/// Each fact that the plan found for the selected removal, with its path first.
private struct EvidencePane: View {
    @Environment(WindowState.self) private var state

    var body: some View {
        let evidence = state.plan.evidence
        Card {
            VStack(alignment: .leading, spacing: 8) {
                Heading("EVIDENCE")
                if evidence.isEmpty {
                    Text("Select a removal to read each fact that the plan found for it.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                } else {
                    ScrollView {
                        VStack(alignment: .leading, spacing: 8) {
                            ForEach(Array(evidence.enumerated()), id: \.offset) { position, fact in
                                Text(fact)
                                    .font(.callout)
                                    .foregroundStyle(position == 0 ? .secondary : .primary)
                                    .textSelection(.enabled)
                                    .fixedSize(horizontal: false, vertical: true)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                            }
                        }
                    }
                    .frame(maxHeight: 320)
                    // Another removal's evidence starts at its path.
                    .id(state.plan.selected)
                }
            }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .topLeading)
        }
        .fixedSize(horizontal: false, vertical: true)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Evidence for the selected removal")
    }
}

/// What the plan keeps, by reason.
private struct KeptPane: View {
    @Environment(WindowState.self) private var state

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 8) {
                Heading("KEPT").padding(.horizontal, 16)
                ScrollView {
                    VStack(alignment: .leading, spacing: 10) {
                        if state.planKept.isEmpty && !state.plan.planning {
                            Text("The plan keeps nothing that it considered.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        ForEach(Array(state.planKept.enumerated()), id: \.offset) { _, group in
                            VStack(alignment: .leading, spacing: 2) {
                                Text(group.label)
                                    .font(.callout)
                                    .fixedSize(horizontal: false, vertical: true)
                                Caption(group.detail)
                            }
                            .accessibilityElement(children: .ignore)
                            .accessibilityLabel("\(group.label), \(group.detail)")
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding([.horizontal, .bottom], 16)
                }
            }
            .padding(.top, 16)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .frame(minHeight: 140)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("What the plan keeps, by reason")
    }
}
