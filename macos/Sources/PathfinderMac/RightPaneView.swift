import PathfinderCore
import SwiftUI

struct RightPaneView: View {
    @Bindable var state: AppState

    var body: some View {
        VStack(spacing: 0) {
            // Stock macOS segmented Picker for open right-pane tabs + native close button
            if !state.openRightTabs.isEmpty {
                HStack(spacing: 8) {
                    Picker(
                        "Open Panels",
                        selection: Binding(
                            get: { state.activeRightTabId ?? state.openRightTabs.first?.id ?? "" },
                            set: { state.activeRightTabId = $0 }
                        )
                    ) {
                        ForEach(state.openRightTabs) { tab in
                            Label(tab.title, systemImage: tab.systemImage)
                                .tag(tab.id)
                        }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()

                    if let activeId = state.activeRightTabId {
                        Button {
                            state.closeRightTab(activeId)
                        } label: {
                            Image(systemName: "xmark")
                                .font(.caption)
                        }
                        .buttonStyle(.borderless)
                        .help("Close Tab")
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)

                Divider()
            }

            // Keep all open tabs alive in a ZStack so switching tabs never reloads
            // WKWebView pages, PDFView documents/scroll positions, or code viewers.
            ZStack {
                if state.openRightTabs.isEmpty {
                    emptyLauncher
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    ForEach(state.openRightTabs) { tab in
                        let isActive = state.activeRightTabId == tab.id
                        Group {
                            switch tab {
                            case .browser(let url):
                                BrowserView(initialURL: url)
                            case .files:
                                FilesTabContainer(state: state)
                            case .source(let ref):
                                SourceViewerView(source: ref)
                            case .graph:
                                GraphTabContainer(state: state)
                            case .plan:
                                PlanPaneView(state: state)
                            }
                        }
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .opacity(isActive ? 1 : 0)
                        .allowsHitTesting(isActive)
                        .zIndex(isActive ? 1 : 0)
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var emptyLauncher: some View {
        ContentUnavailableView {
            Label("Side Panel", systemImage: "sidebar.right")
        } description: {
            Text("Open a tool here or click any citation or link in the thread.")
        } actions: {
            HStack(spacing: 8) {
                Button {
                    state.openRightTab(.browser(nil))
                } label: {
                    Label("Browser", systemImage: "globe")
                }
                .buttonStyle(.bordered)

                Button {
                    state.openRightTab(.files)
                } label: {
                    Label("Files", systemImage: "folder")
                }
                .buttonStyle(.bordered)

                Button {
                    state.openRightTab(.graph)
                } label: {
                    Label("Graph", systemImage: "point.3.connected.trianglepath.dotted")
                }
                .buttonStyle(.bordered)

                Button {
                    state.openRightTab(.plan)
                } label: {
                    Label("Plan", systemImage: "list.bullet.rectangle")
                }
                .buttonStyle(.bordered)
            }
        }
    }
}

// MARK: - Files Tab (Split Open File Viewer + Live Project File Tree)

private struct FilesTabContainer: View {
    @Bindable var state: AppState

    var body: some View {
        HSplitView {
            SourceViewerView(
                source: state.activeFileSource,
                emptyTitle: "Open files appear here",
                emptySubtitle: "Pick a file in the tree"
            )
            .frame(minWidth: 200, maxWidth: .infinity, maxHeight: .infinity)

            FileTreeView(
                rootPath: state.activeProjectRootPath,
                selectedPath: state.activeFileSource?.fileURL?.path ?? state.activeFileSource?.rawPath,
                onSelectFile: { url in
                    state.openFileInFilesTab(url)
                }
            )
            .frame(minWidth: 180, idealWidth: 230, maxWidth: 320, maxHeight: .infinity)
        }
    }
}

// MARK: - Knowledge Graph Tab

private struct GraphTabContainer: View {
    @Bindable var state: AppState

    var body: some View {
        ZStack(alignment: .topLeading) {
            DAGCanvasView(state: state)
                .frame(maxWidth: .infinity, maxHeight: .infinity)

            // Native Liquid Glass scope & domain filter bar
            HStack(spacing: 8) {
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
            .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .padding(12)

            // Native Liquid Glass floating concept inspector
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
                                .font(.caption2)
                        }
                        .buttonStyle(.borderless)
                    }
                    .padding(.horizontal, 12)
                    .padding(.top, 10)
                    .padding(.bottom, 4)

                    ConceptInspectorView(state: state)
                }
                .frame(width: 280, height: 320)
                .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
                .padding(14)
            }
        }
    }
}

// MARK: - Plan Tab

private struct PlanPaneView: View {
    @Bindable var state: AppState

    var body: some View {
        if let thread = state.activeThread, !thread.parts.isEmpty {
            List {
                if let goal = thread.goal, !goal.isEmpty {
                    Section("Goal") {
                        Text(goal)
                            .font(.callout)
                    }
                }

                Section("Parts (\(thread.parts.count))") {
                    ForEach(Array(thread.parts.enumerated()), id: \.element.id) { idx, part in
                        let isActive = thread.activePartId == part.id
                        VStack(alignment: .leading, spacing: 6) {
                            HStack(alignment: .firstTextBaseline, spacing: 6) {
                                Text(part.statusSymbol)
                                    .font(.callout.monospaced())
                                    .foregroundStyle(isActive ? Color.accentColor : Color.secondary)
                                Text("\(idx + 1). \(part.title)")
                                    .font(.callout.weight(isActive ? .semibold : .regular))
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
                        .padding(.vertical, 2)
                    }
                }
            }
            .listStyle(.inset)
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
