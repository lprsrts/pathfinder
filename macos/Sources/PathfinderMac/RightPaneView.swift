import PathfinderCore
import SwiftUI

struct RightPaneView: View {
    @Bindable var state: AppState
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        VStack(spacing: 0) {
            // Unified 38px top bar: inline tab strip + `+` menu + single right-pane toggle on far right
            HStack(spacing: 4) {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 3) {
                        ForEach(state.openRightTabs) { tab in
                            RightTabPill(
                                tab: tab,
                                isActive: state.activeRightTabId == tab.id,
                                onSelect: { state.activeRightTabId = tab.id },
                                onClose: { state.closeRightTab(tab.id) }
                            )
                        }
                    }
                }

                Spacer(minLength: 4)

                Menu {
                    Button {
                        state.openRightTab(.browser(nil))
                    } label: {
                        Label("Browser", systemImage: "globe")
                    }
                    Button {
                        state.openRightTab(.files)
                    } label: {
                        Label("Files", systemImage: "folder")
                    }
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
                    Divider()
                    Button {
                        state.openFilePickerForSource()
                    } label: {
                        Label("Open File…", systemImage: "doc.text")
                    }
                } label: {
                    Image(systemName: "plus")
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(.secondary)
                        .frame(width: 24, height: 24)
                        .contentShape(Rectangle())
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .help("Open panel")

                Button {
                    state.isRightPaneVisible = false
                } label: {
                    Image(systemName: "sidebar.right")
                        .font(.system(size: 12.5, weight: .regular))
                        .foregroundStyle(.secondary)
                        .frame(width: 26, height: 26)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Hide Side Pane (⌘\\)")
            }
            .padding(.horizontal, 10)
            .frame(height: Theme.topBarHeight)
            .background(
                ZStack {
                    Theme.paneBackground(scheme: colorScheme)
                    WindowDragArea()
                }
            )

            Rectangle()
                .fill(Theme.hairline)
                .frame(height: 1)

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
        .background(Theme.paneBackground(scheme: colorScheme))
    }

    private var emptyLauncher: some View {
        VStack(alignment: .leading, spacing: 6) {
            launcherRow(
                icon: "globe",
                title: "Browser",
                shortcut: "⌘B"
            ) {
                state.openRightTab(.browser(nil))
            }
            launcherRow(
                icon: "folder",
                title: "Files",
                shortcut: "⌘⇧F"
            ) {
                state.openRightTab(.files)
            }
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
        }
        .frame(maxWidth: 240)
    }

    private func launcherRow(
        icon: String,
        title: String,
        shortcut: String,
        action: @escaping () -> Void
    ) -> some View {
        LauncherButtonRow(icon: icon, title: title, shortcut: shortcut, action: action)
    }
}

private struct RightTabPill: View {
    let tab: RightTabItem
    let isActive: Bool
    let onSelect: () -> Void
    let onClose: () -> Void

    @Environment(\.colorScheme) private var colorScheme
    @State private var isHovered: Bool = false

    var body: some View {
        HStack(spacing: 5) {
            Button(action: onSelect) {
                HStack(spacing: 5) {
                    Image(systemName: tab.systemImage)
                        .font(.system(size: 10.5))
                        .foregroundStyle(isActive ? Color.primary : Color.secondary)
                    Text(tab.title)
                        .font(.system(size: 11.5, weight: isActive ? .medium : .regular))
                        .foregroundStyle(isActive ? Color.primary : Color.secondary)
                        .lineLimit(1)
                }
            }
            .buttonStyle(.plain)

            Button(action: onClose) {
                Image(systemName: "xmark")
                    .font(.system(size: 8.5, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .frame(width: 14, height: 14)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .opacity(isHovered || isActive ? 0.85 : 0.0)
        }
        .padding(.leading, 8)
        .padding(.trailing, 5)
        .padding(.vertical, 4)
        .background(
            pillBackground,
            in: RoundedRectangle(cornerRadius: 6)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 6)
                .strokeBorder(isActive ? Theme.hairline : Color.clear)
        )
        .onHover { isHovered = $0 }
    }

    private var pillBackground: Color {
        if isActive {
            return Theme.cardSurface(scheme: colorScheme)
        }
        if isHovered {
            return Theme.hoverRowBackground(scheme: colorScheme)
        }
        return .clear
    }
}

private struct LauncherButtonRow: View {
    let icon: String
    let title: String
    let shortcut: String
    let action: () -> Void

    @Environment(\.colorScheme) private var colorScheme
    @State private var isHovered: Bool = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                Image(systemName: icon)
                    .font(.system(size: 12.5))
                    .foregroundStyle(.secondary)
                    .frame(width: 18)
                Text(title)
                    .font(.system(size: 13))
                    .foregroundStyle(.primary.opacity(0.9))
                Spacer()
                Text(shortcut)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(.tertiary)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .background(
                isHovered ? Theme.hoverRowBackground(scheme: colorScheme) : Color.clear,
                in: RoundedRectangle(cornerRadius: 7)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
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

/// Interactive DAG with compact scope toggle & inline floating concept inspector (no separate Inspector tab).
private struct GraphTabContainer: View {
    @Bindable var state: AppState
    @Environment(\.colorScheme) private var colorScheme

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
            .padding(7)
            .background(Theme.cardSurface(scheme: colorScheme).opacity(0.92), in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Theme.hairline))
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
                .background(Theme.cardSurface(scheme: colorScheme), in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Theme.hairline))
                .shadow(color: .black.opacity(0.24), radius: 14, y: 5)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
                .padding(14)
            }
        }
    }
}

// MARK: - Plan Tab

private struct PlanPaneView: View {
    @Bindable var state: AppState
    @Environment(\.colorScheme) private var colorScheme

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
                        Rectangle()
                            .fill(Theme.hairline)
                            .frame(height: 1)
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
                            isActive ? Color.accentColor.opacity(0.08) : Theme.cardSurface(scheme: colorScheme),
                            in: RoundedRectangle(cornerRadius: 10)
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 10)
                                .strokeBorder(isActive ? Color.accentColor.opacity(0.35) : Theme.hairline)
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
