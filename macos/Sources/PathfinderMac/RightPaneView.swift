import PathfinderCore
import SwiftUI

struct RightPaneView: View {
    @Bindable var state: AppState

    var body: some View {
        VStack(spacing: 0) {
            // Minimal dynamic tab strip (only open tabs + `+` menu, no duplicate sidebar toggle)
            HStack(spacing: 4) {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 4) {
                        ForEach(state.openRightTabs) { tab in
                            let isActive = state.activeRightTabId == tab.id
                            HStack(spacing: 5) {
                                Button {
                                    state.activeRightTabId = tab.id
                                } label: {
                                    HStack(spacing: 4) {
                                        Image(systemName: tab.systemImage)
                                            .font(.caption2)
                                        Text(tab.title)
                                            .font(.caption.weight(isActive ? .semibold : .regular))
                                            .lineLimit(1)
                                    }
                                }
                                .buttonStyle(.plain)

                                Button {
                                    state.closeRightTab(tab.id)
                                } label: {
                                    Image(systemName: "xmark")
                                        .font(.system(size: 9, weight: .semibold))
                                        .foregroundStyle(.secondary)
                                }
                                .buttonStyle(.plain)
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .background(
                                isActive ? Color.accentColor.opacity(0.14) : Color.secondary.opacity(0.08),
                                in: RoundedRectangle(cornerRadius: 7)
                            )
                            .foregroundStyle(isActive ? Color.accentColor : Color.primary)
                        }
                    }
                }

                Menu {
                    Button {
                        state.openRightTab(.graph)
                    } label: {
                        Label("Knowledge Graph", systemImage: "point.3.connected.trianglepath.dotted")
                    }
                    Button {
                        state.openRightTab(.plan)
                    } label: {
                        Label("Plan & Map", systemImage: "list.bullet.rectangle")
                    }
                    Button {
                        state.openFilePickerForSource()
                    } label: {
                        Label("Open File…", systemImage: "doc.text")
                    }
                } label: {
                    Image(systemName: "plus")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                        .frame(width: 22, height: 22)
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .help("Open panel")
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 7)

            Divider()

            // Active tab content (or Claude-style centered launcher)
            if let tab = state.activeRightTab {
                switch tab {
                case .source(let ref):
                    SourceViewerView(source: ref)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                case .graph:
                    GraphTabContainer(state: state)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                case .plan:
                    PlanPaneView(state: state)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            } else {
                emptyLauncher
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color(nsColor: .windowBackgroundColor))
    }

    private var emptyLauncher: some View {
        VStack(alignment: .leading, spacing: 14) {
            launcherRow(
                icon: "point.3.connected.trianglepath.dotted",
                title: "Knowledge Graph",
                shortcut: "⌘G"
            ) {
                state.openRightTab(.graph)
            }
            launcherRow(
                icon: "list.bullet.rectangle",
                title: "Plan & Map",
                shortcut: "⌘P"
            ) {
                state.openRightTab(.plan)
            }
            launcherRow(
                icon: "doc.text",
                title: "Open File",
                shortcut: "⌘O"
            ) {
                state.openFilePickerForSource()
            }
        }
        .frame(maxWidth: 230)
    }

    private func launcherRow(
        icon: String,
        title: String,
        shortcut: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 10) {
                Image(systemName: icon)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .frame(width: 18)
                Text(title)
                    .font(.callout)
                Spacer()
                Text(shortcut)
                    .font(.caption.monospaced())
                    .foregroundStyle(.tertiary)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

/// Interactive DAG with compact scope toggle & inline floating concept inspector (no separate Inspector tab).
private struct GraphTabContainer: View {
    @Bindable var state: AppState

    var body: some View {
        ZStack(alignment: .topLeading) {
            DAGCanvasView(state: state)
                .frame(maxWidth: .infinity, maxHeight: .infinity)

            // Compact top-left scope & domain filter bar
            HStack(spacing: 6) {
                Picker("Scope", selection: $state.graphAllWorkspaces) {
                    Text("This Project").tag(false)
                    Text("All (\(state.snapshot.concepts.count))").tag(true)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(width: 170)
                .onChange(of: state.graphAllWorkspaces) { _, _ in
                    state.requestFitToView()
                }

                if !state.snapshot.domains.isEmpty {
                    Menu {
                        Button("All Domains") {
                            state.selectedDomain = nil
                            state.requestFitToView()
                        }
                        Divider()
                        ForEach(state.snapshot.domains, id: \.self) { dom in
                            Button(dom) {
                                state.selectedDomain = dom
                                state.requestFitToView()
                            }
                        }
                    } label: {
                        Text(state.selectedDomain ?? "Domain")
                            .font(.caption)
                    }
                    .controlSize(.small)
                }
            }
            .padding(8)
            .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 10))
            .padding(12)

            // Floating concept inspector card when a node is selected
            if state.selectedConcept != nil {
                VStack(spacing: 0) {
                    HStack {
                        Text("Concept Details")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                        Spacer()
                        Button {
                            state.selectedConceptId = nil
                        } label: {
                            Image(systemName: "xmark")
                                .font(.caption2.weight(.semibold))
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                    }
                    .padding(.horizontal, 12)
                    .padding(.top, 10)
                    .padding(.bottom, 4)

                    ConceptInspectorView(state: state)
                }
                .frame(width: 280, height: 320)
                .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.primary.opacity(0.12)))
                .shadow(color: .black.opacity(0.22), radius: 12, y: 4)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
                .padding(14)
            }
        }
    }
}

private struct PlanPaneView: View {
    @Bindable var state: AppState

    var body: some View {
        if let thread = state.activeThread, !thread.parts.isEmpty {
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    if let goal = thread.goal, !goal.isEmpty {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Goal")
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(.secondary)
                            Text(goal)
                                .font(.callout)
                        }
                        Divider()
                    }

                    Text("Parts (\(thread.parts.count))")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)

                    ForEach(Array(thread.parts.enumerated()), id: \.element.id) { idx, part in
                        let isActive = thread.activePartId == part.id
                        VStack(alignment: .leading, spacing: 6) {
                            HStack(alignment: .firstTextBaseline, spacing: 6) {
                                Text(part.statusSymbol)
                                    .font(.callout.monospaced())
                                    .foregroundStyle(isActive ? Color.accentColor : Color.secondary)
                                Text("\(idx + 1). \(part.title)")
                                    .font(.callout.weight(isActive ? .semibold : .medium))
                                Spacer()
                            }
                            if !part.note.isEmpty {
                                Text(part.note)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            if !part.concepts.isEmpty {
                                HStack(spacing: 4) {
                                    ForEach(part.concepts, id: \.self) { cid in
                                        Button(cid) {
                                            state.selectAndFocus(cid)
                                        }
                                        .buttonStyle(.bordered)
                                        .controlSize(.mini)
                                    }
                                }
                            }
                        }
                        .padding(10)
                        .background(
                            isActive ? Color.accentColor.opacity(0.08) : Color.secondary.opacity(0.05),
                            in: RoundedRectangle(cornerRadius: 10)
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 10)
                                .strokeBorder(isActive ? Color.accentColor.opacity(0.35) : Color.clear)
                        )
                    }
                }
                .padding(14)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            ContentUnavailableView(
                "No Plan Yet",
                systemImage: "list.bullet.rectangle",
                description: Text("Type `/plan` in the thread to map out the parts to understand.")
            )
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}
