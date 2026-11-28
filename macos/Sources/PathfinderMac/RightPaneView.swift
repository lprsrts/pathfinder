import PathfinderCore
import SwiftUI

struct RightPaneView: View {
    @Bindable var state: AppState

    var body: some View {
        VStack(spacing: 0) {
            // Safari-style Liquid Glass tab bar integrated directly into the side panel
            if !state.openRightTabs.isEmpty {
                SafariTabBar(
                    tabs: state.openRightTabs,
                    activeTabId: state.activeRightTabId,
                    onSelect: { state.activeRightTabId = $0 },
                    onClose: { state.closeRightTab($0) },
                    onSwitchContent: { tabId, content in
                        state.setTabContent(id: tabId, content)
                    }
                )
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .background(.bar)

                Divider()
            }

            // Keep open browser & file tabs alive in a ZStack so switching tabs never reloads
            // WebView pages, PDFView documents/scroll positions, or code viewers.
            ZStack {
                if state.openRightTabs.isEmpty {
                    TabStartView(
                        onPickBrowser: { state.openRightTab(.browser(nil)) },
                        onPickFiles: { state.openRightTab(.file(nil, showTree: true)) },
                        onPickGraph: { state.openRightTab(.graph) },
                        onPickPlan: { state.openRightTab(.plan) },
                        onOpenFile: { state.openFilePickerForSource() }
                    )
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    ForEach(state.openRightTabs) { tab in
                        let isActive = state.activeRightTabId == tab.id
                        let shouldKeepAlive: Bool = switch tab.content {
                        case .browser, .file: true
                        case .newTab, .graph, .plan: isActive
                        }
                        if shouldKeepAlive {
                            Group {
                                switch tab.content {
                                case .newTab:
                                    TabStartView(
                                        onPickBrowser: { state.setTabContent(id: tab.id, .browser(nil)) },
                                        onPickFiles: { state.setTabContent(id: tab.id, .file(nil, showTree: true)) },
                                        onPickGraph: { state.setTabContent(id: tab.id, .graph) },
                                        onPickPlan: { state.setTabContent(id: tab.id, .plan) },
                                        onOpenFile: { state.openFilePickerForSource() }
                                    )
                                case .browser(let url):
                                    BrowserView(initialURL: url) { newURL in
                                        state.updateBrowserTabURL(id: tab.id, url: newURL)
                                    }
                                case .file(let ref, let showTree):
                                    FileTabContainer(
                                        state: state,
                                        tabId: tab.id,
                                        source: ref,
                                        showTree: showTree
                                    )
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
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
    }
}

private struct TabStartView: View {
    let onPickBrowser: () -> Void
    let onPickFiles: () -> Void
    let onPickGraph: () -> Void
    let onPickPlan: () -> Void
    let onOpenFile: () -> Void

    var body: some View {
        ContentUnavailableView {
            Label("New Tab", systemImage: "square.grid.2x2")
        } description: {
            Text("Choose a tool for this tab, or click any citation or link in the thread.")
        } actions: {
            VStack(spacing: 8) {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 8) {
                        startButtons
                    }
                    VStack(spacing: 8) {
                        HStack(spacing: 8) {
                            Button(action: onPickBrowser) {
                                Label("Browser", systemImage: "globe")
                            }
                            .buttonStyle(.glass)

                            Button(action: onPickFiles) {
                                Label("Files", systemImage: "folder")
                            }
                            .buttonStyle(.glass)
                        }
                        HStack(spacing: 8) {
                            Button(action: onPickGraph) {
                                Label("Graph", systemImage: "point.3.connected.trianglepath.dotted")
                            }
                            .buttonStyle(.glass)

                            Button(action: onPickPlan) {
                                Label("Plan", systemImage: "list.bullet.rectangle")
                            }
                            .buttonStyle(.glass)
                        }
                    }
                }

                Button(action: onOpenFile) {
                    Label("Open File…", systemImage: "doc.text")
                }
                .buttonStyle(.accessoryBarAction)
                .controlSize(.small)
                .foregroundStyle(.secondary)
            }
        }
    }

    @ViewBuilder
    private var startButtons: some View {
        Button(action: onPickBrowser) {
            Label("Browser", systemImage: "globe")
        }
        .buttonStyle(.glass)

        Button(action: onPickFiles) {
            Label("Files", systemImage: "folder")
        }
        .buttonStyle(.glass)

        Button(action: onPickGraph) {
            Label("Graph", systemImage: "point.3.connected.trianglepath.dotted")
        }
        .buttonStyle(.glass)

        Button(action: onPickPlan) {
            Label("Plan", systemImage: "list.bullet.rectangle")
        }
        .buttonStyle(.glass)
    }
}

// MARK: - Safari-style macOS 27 Liquid Glass Tab Bar

private struct SafariTabBar: View {
    let tabs: [RightTabItem]
    let activeTabId: String?
    let onSelect: (String) -> Void
    let onClose: (String) -> Void
    let onSwitchContent: (String, RightTabContent) -> Void

    @Namespace private var activeTabNamespace
    @State private var barWidth: CGFloat = 400

    private var perTabWidth: CGFloat {
        let count = max(1, tabs.count)
        let separators = CGFloat(max(0, count - 1)) * 5
        let ideal = (barWidth - 6 - separators) / CGFloat(count)
        return max(116, ideal)
    }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                GlassEffectContainer(spacing: 4) {
                    HStack(spacing: 2) {
                        ForEach(Array(tabs.enumerated()), id: \.element.id) { idx, tab in
                            let isActive = activeTabId == tab.id
                            let nextIsActive = idx + 1 < tabs.count && tabs[idx + 1].id == activeTabId

                            SafariTabItemView(
                                tab: tab,
                                isActive: isActive,
                                width: perTabWidth,
                                namespace: activeTabNamespace,
                                onSelect: {
                                    withAnimation(.interactiveSpring(duration: 0.24)) {
                                        onSelect(tab.id)
                                    }
                                },
                                onClose: {
                                    withAnimation(.interactiveSpring(duration: 0.22)) {
                                        onClose(tab.id)
                                    }
                                },
                                onSwitchContent: { content in onSwitchContent(tab.id, content) }
                            )
                            .id(tab.id)

                            if idx + 1 < tabs.count && !isActive && !nextIsActive {
                                Rectangle()
                                    .fill(Color(nsColor: .separatorColor))
                                    .frame(width: 1, height: 14)
                            }
                        }
                    }
                    .padding(3)
                }
            }
            .frame(maxWidth: .infinity, minHeight: 34, maxHeight: 34)
            .background(
                Color(nsColor: .quaternaryLabelColor).opacity(0.28),
                in: Capsule()
            )
            .onGeometryChange(for: CGFloat.self) { proxy in
                proxy.size.width
            } action: { newWidth in
                if newWidth > 0, abs(barWidth - newWidth) > 1 {
                    barWidth = newWidth
                }
            }
            .onChange(of: activeTabId) { _, newId in
                if let newId {
                    withAnimation(.easeOut(duration: 0.15)) {
                        proxy.scrollTo(newId, anchor: .center)
                    }
                }
            }
        }
    }
}

private struct SafariTabItemView: View {
    let tab: RightTabItem
    let isActive: Bool
    let width: CGFloat
    let namespace: Namespace.ID
    let onSelect: () -> Void
    let onClose: () -> Void
    let onSwitchContent: (RightTabContent) -> Void

    @State private var isHovered = false
    @State private var isCloseHovered = false

    var body: some View {
        HStack(spacing: 4) {
            // Dedicated leading close slot so × never overlaps the tab icon
            Button(action: onClose) {
                Image(systemName: "xmark")
                    .font(.system(size: 8.5, weight: .semibold))
                    .foregroundStyle(isCloseHovered ? .primary : .secondary)
                    .frame(width: 16, height: 16)
                    .background(
                        isCloseHovered ? Color(nsColor: .quaternaryLabelColor) : Color.clear,
                        in: Circle()
                    )
                    .contentShape(Circle())
            }
            .buttonStyle(.plain)
            .opacity(isHovered ? 1 : 0)
            .allowsHitTesting(isHovered)
            .onHover { isCloseHovered = $0 }
            .help("Close Tab")

            Spacer(minLength: 0)

            HStack(spacing: 5) {
                Image(systemName: tab.systemImage)
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(isActive ? .primary : .secondary)
                Text(tab.title)
                    .font(.system(size: 12, weight: isActive ? .medium : .regular))
                    .foregroundStyle(isActive ? .primary : .secondary)
                    .lineLimit(1)
            }

            Spacer(minLength: 0)

            // Visual balance slot matching the leading 16pt close button
            Color.clear
                .frame(width: 16, height: 16)
        }
        .padding(.horizontal, 6)
        .frame(width: width, height: 28)
        .contentShape(Capsule())
        .onTapGesture(perform: onSelect)
        .modifier(SafariTabSurface(isActive: isActive, isHovered: isHovered, namespace: namespace))
        .animation(.easeOut(duration: 0.14), value: isHovered)
        .onHover { isHovered = $0 }
        .contextMenu {
            Button {
                onSwitchContent(.browser(nil))
            } label: {
                Label("Switch to Browser", systemImage: "globe")
            }
            Button {
                onSwitchContent(.file(nil, showTree: true))
            } label: {
                Label("Switch to Files", systemImage: "folder")
            }
            Button {
                onSwitchContent(.graph)
            } label: {
                Label("Switch to Knowledge Graph", systemImage: "point.3.connected.trianglepath.dotted")
            }
            Button {
                onSwitchContent(.plan)
            } label: {
                Label("Switch to Plan", systemImage: "list.bullet.rectangle")
            }
            Button {
                onSwitchContent(.newTab)
            } label: {
                Label("Reset to Start Page", systemImage: "square.grid.2x2")
            }
            Divider()
            Button("Close Tab", role: .destructive, action: onClose)
        }
    }
}

private struct SafariTabSurface: ViewModifier {
    let isActive: Bool
    let isHovered: Bool
    let namespace: Namespace.ID

    func body(content: Content) -> some View {
        if isActive {
            content
                .glassEffect(.regular.interactive(), in: .capsule)
                .glassEffectID("activeTab", in: namespace)
        } else if isHovered {
            content.background(.quaternary, in: Capsule())
        } else {
            content
        }
    }
}

// MARK: - Unified File / Source Tab (Viewer + Toggleable Project File Tree)

private struct FileTabContainer: View {
    @Bindable var state: AppState
    let tabId: String
    let source: SourceRef?
    let showTree: Bool

    var body: some View {
        if showTree {
            HSplitView {
                SourceViewerView(
                    source: source,
                    emptyTitle: "Open files appear here",
                    emptySubtitle: "Pick a file in the tree",
                    isFileTreeVisible: true,
                    onToggleFileTree: { state.toggleFileTree(forTab: tabId) }
                )
                .frame(minWidth: 120, maxWidth: .infinity, maxHeight: .infinity)

                FileTreeView(
                    rootPath: state.activeProjectRootPath,
                    selectedPath: source?.fileURL?.path ?? source?.rawPath,
                    onSelectFile: { url in
                        state.openFileInTab(url, tabId: tabId)
                    }
                )
                .frame(minWidth: 120, idealWidth: 200, maxWidth: 300, maxHeight: .infinity)
            }
        } else {
            SourceViewerView(
                source: source,
                isFileTreeVisible: false,
                onToggleFileTree: { state.toggleFileTree(forTab: tabId) }
            )
            .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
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
