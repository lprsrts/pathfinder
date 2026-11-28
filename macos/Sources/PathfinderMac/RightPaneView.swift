import PathfinderCore
import SwiftUI

struct RightPaneView: View {
    @Bindable var state: AppState

    var body: some View {
        VStack(spacing: 0) {
            // Safari-style macOS 27 Liquid Glass tab strip:
            // equal-width tabs, vertical hairlines between inactive tabs,
            // Liquid Glass capsule on the active tab, hover-revealed leading close button.
            if !state.openRightTabs.isEmpty {
                SafariTabBar(
                    tabs: state.openRightTabs,
                    activeTabId: state.activeRightTabId,
                    onSelect: { state.activeRightTabId = $0 },
                    onClose: { state.closeRightTab($0) }
                )
                .padding(.horizontal, 8)
                .padding(.top, 8)
                .padding(.bottom, 6)

                Divider()
            }

            // Keep all open tabs alive in a ZStack so switching tabs never reloads
            // WebView pages, PDFView documents/scroll positions, or code viewers.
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
        .background(Color(nsColor: .windowBackgroundColor))
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(Color(nsColor: .separatorColor).opacity(0.6), lineWidth: 0.5)
        )
        .padding(.top, 6)
        .padding(.bottom, 8)
        .padding(.leading, 6)
        .padding(.trailing, 8)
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

// MARK: - Safari-style macOS 27 Liquid Glass Tab Bar

private struct SafariTabBar: View {
    let tabs: [RightTabItem]
    let activeTabId: String?
    let onSelect: (String) -> Void
    let onClose: (String) -> Void

    var body: some View {
        GlassEffectContainer(spacing: 4) {
            HStack(spacing: 0) {
                ForEach(Array(tabs.enumerated()), id: \.element.id) { idx, tab in
                    let isActive = activeTabId == tab.id
                    let nextIsActive = idx + 1 < tabs.count && tabs[idx + 1].id == activeTabId

                    SafariTabItemView(
                        tab: tab,
                        isActive: isActive,
                        onSelect: { onSelect(tab.id) },
                        onClose: { onClose(tab.id) }
                    )

                    if idx + 1 < tabs.count && !isActive && !nextIsActive {
                        Rectangle()
                            .fill(Color(nsColor: .separatorColor))
                            .frame(width: 1, height: 14)
                    }
                }
            }
        }
        .frame(height: 28)
    }
}

private struct SafariTabItemView: View {
    let tab: RightTabItem
    let isActive: Bool
    let onSelect: () -> Void
    let onClose: () -> Void

    @State private var isHovered = false

    var body: some View {
        ZStack(alignment: .leading) {
            // Centered icon + title (Safari style)
            Button(action: onSelect) {
                HStack(spacing: 6) {
                    Image(systemName: tab.systemImage)
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(isActive ? .primary : .secondary)
                    Text(tab.title)
                        .font(.system(size: 12, weight: isActive ? .medium : .regular))
                        .foregroundStyle(isActive ? .primary : .secondary)
                        .lineLimit(1)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .padding(.horizontal, 24)
                .contentShape(Capsule())
            }
            .buttonStyle(.plain)

            // Hover-revealed leading close button (Safari style)
            if isHovered {
                Button(action: onClose) {
                    Image(systemName: "xmark")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(.secondary)
                        .frame(width: 16, height: 16)
                        .contentShape(Circle())
                }
                .buttonStyle(.borderless)
                .padding(.leading, 8)
                .help("Close Tab")
            }
        }
        .frame(maxWidth: .infinity, minHeight: 28, maxHeight: 28)
        .modifier(SafariTabSurface(isActive: isActive, isHovered: isHovered))
        .onHover { isHovered = $0 }
    }
}

private struct SafariTabSurface: ViewModifier {
    let isActive: Bool
    let isHovered: Bool

    func body(content: Content) -> some View {
        if isActive {
            content.glassEffect(.regular, in: .capsule)
        } else if isHovered {
            content.background(.quaternary, in: Capsule())
        } else {
            content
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
                    .padding(.bottom, 6)

                    Divider()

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
