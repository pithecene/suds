// The storage page's side column: the selection's detail and the shared stores. It follows
// the right column of the storage page in `apps/desktop/ui/window.slint`.

import SudsBridge
import SwiftUI

/// The detail of the selected project or checkout.
struct DetailPane: View {
    @Environment(WindowState.self) private var state

    private var selection: Selection { state.selection }

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 8) {
                Heading(selection.hasDetail ? selection.kind : "SELECTION")
                if selection.hasDetail {
                    Text(selection.name)
                        .font(.system(size: 15, weight: .semibold))
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Text(selection.path)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                    // Each row receives its own fact. A row that read the list by its position
                    // could outlive a selection that a filter let go, and read past the end.
                    ForEach(Array(selection.facts.enumerated()), id: \.offset) { _, fact in
                        FactLine(fact: fact)
                    }
                    // A checkout may hold a hundred build directories, so their list scrolls
                    // inside the pane and never sets the window's height.
                    if !selection.builds.isEmpty {
                        Heading("BUILD DIRECTORIES")
                        ScrollView {
                            LazyVStack(alignment: .leading, spacing: 8) {
                                ForEach(Array(selection.builds.enumerated()), id: \.offset) { _, build in
                                    BuildLine(build: build)
                                }
                            }
                            .padding(.trailing, 12)
                        }
                        .frame(minHeight: 60)
                        .accessibilityLabel("Build directories, largest first")
                    }
                } else {
                    Text(
                        "Select a project or a checkout to read its size, its build state, and whether a tool is using it. Escape lets the selection go."
                    )
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                }
            }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .topLeading)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(
            selection.hasDetail ? "\(selection.kind) \(selection.name)" : "Nothing selected"
        )
    }
}

private struct FactLine: View {
    let fact: FactItem

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 0) {
            Caption(fact.label).frame(width: 84, alignment: .leading)
            Text(fact.value)
                .font(.callout)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityElement(children: .combine)
    }
}

private struct BuildLine: View {
    let build: BuildItem

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Text(build.ecosystem).font(.callout)
                Spacer(minLength: 8)
                Text(build.size).font(.callout).monospacedDigit()
            }
            Caption(build.path)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(build.ecosystem), \(build.size), \(build.path)")
    }
}

/// The shared stores in their groups, each against its budget.
struct StoresPane: View {
    @Environment(WindowState.self) private var state

    var body: some View {
        let grouping = Binding(
            get: { state.grouping },
            set: { state.group(by: $0) }
        )
        Card {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    Heading("SHARED STORES")
                    Spacer(minLength: 8)
                    Picker("Group the stores by", selection: grouping) {
                        Text("Ecosystem").tag(StoreGrouping.ecosystem)
                        Text("Tool").tag(StoreGrouping.tool)
                        Text("Class").tag(StoreGrouping.`class`)
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .controlSize(.small)
                    .fixedSize()
                }
                .padding(.horizontal, 16)
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 12) {
                        ForEach(Array(state.stores.enumerated()), id: \.offset) { _, store in
                            StoreLine(store: store) { label in
                                state.toggleStore(label)
                            }
                        }
                    }
                    .padding([.horizontal, .bottom], 16)
                }
            }
            .padding(.top, 16)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Shared stores")
    }
}

/// One row of the stores' pane: a group's head, or a store inset beneath its group.
private struct StoreLine: View {
    let store: StoreItem
    let toggle: (String) -> Void

    private var sizeTint: Color {
        if store.over { return Tones.hard }
        return store.absent ? .secondary : .primary
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if store.group {
                Button {
                    toggle(store.id)
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: store.open ? "chevron.down" : "chevron.right")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(.secondary)
                            .frame(width: 8)
                        Text(store.id).font(.callout.weight(.semibold)).lineLimit(1)
                        Caption(store.budget)
                        Spacer(minLength: 6)
                        Text(store.size).font(.callout).monospacedDigit().foregroundStyle(sizeTint)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("\(store.id), \(store.size), \(store.budget)")
                .accessibilityValue(store.open ? "expanded" : "collapsed")
            } else {
                HStack(spacing: 6) {
                    Text(store.id).font(.callout).lineLimit(1).truncationMode(.middle)
                    Spacer(minLength: 6)
                    Text(store.size).font(.callout).monospacedDigit().foregroundStyle(sizeTint)
                }
            }
            Meter(share: store.share, fill: store.over ? Tones.hard : Tones.normal)
            if !store.group {
                Caption(store.budget)
            }
        }
        .padding(.leading, store.group ? 0 : 14)
        .accessibilityElement(children: store.group ? .contain : .ignore)
        .accessibilityLabel("\(store.id), \(store.size), \(store.budget)")
    }
}
