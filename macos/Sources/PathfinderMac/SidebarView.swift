import AppKit
import PathfinderCore
import SwiftUI

struct SidebarView: View {
    @Bindable var state: AppState
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        VStack(spacing: 0) {
            // Single-row 38px sidebar header aligned with traffic lights & center/right top bars
            HStack(spacing: 6) {
                Spacer()
                Button {
                    state.isSidebarVisible = false
                } label: {
                    Image(systemName: "sidebar.left")
                        .font(.system(size: 12.5))
                        .foregroundStyle(.secondary)
                        .frame(width: 26, height: 26)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Hide Sidebar (⌘⇧S)")
            }
            .padding(.leading, 76)
            .padding(.trailing, 8)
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

            // Compact inline search field
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 11))
                    .foregroundStyle(.tertiary)
                TextField("Search", text: $state.searchText)
                    .textFieldStyle(.plain)
                    .font(.system(size: 12))
                if !state.searchText.isEmpty {
                    Button {
                        state.searchText = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(.tertiary)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(Theme.elevatedSurface(scheme: colorScheme), in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Theme.hairline))
            .padding(.horizontal, 10)
            .padding(.top, 10)
            .padding(.bottom, 6)

            // Projects & Threads hierarchy
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 2) {
                    ForEach(state.allProjects) { project in
                        let isExpanded = state.expandedProjects.contains(project.id)

                        ProjectHeaderRow(
                            project: project,
                            isExpanded: isExpanded,
                            onToggle: {
                                if isExpanded {
                                    state.expandedProjects.remove(project.id)
                                } else {
                                    state.expandedProjects.insert(project.id)
                                }
                            },
                            onNewThread: {
                                state.createNewThread(in: project.id)
                            },
                            onReveal: {
                                NSWorkspace.shared.selectFile(nil, inFileViewerRootedAtPath: project.id)
                            },
                            onCleanEmpty: {
                                state.cleanEmptyThreads(in: project.id)
                            },
                            onRemove: {
                                state.removeProjectFromSidebar(project.id)
                            }
                        )

                        if isExpanded {
                            if project.threads.isEmpty {
                                Button {
                                    state.createNewThread(in: project.id)
                                } label: {
                                    Text("Start a thread…")
                                        .font(.system(size: 11.5))
                                        .foregroundStyle(.tertiary)
                                        .padding(.leading, 26)
                                        .padding(.vertical, 4)
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                        .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain)
                            } else {
                                ForEach(project.threads) { thread in
                                    ThreadSidebarRow(
                                        thread: thread,
                                        isSelected: state.activeThreadId == thread.id,
                                        onSelect: { state.selectThread(thread) },
                                        onRename: { state.beginRename(thread) },
                                        onDelete: { state.deleteThread(thread) }
                                    )
                                }
                            }
                        }
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
            }

            Rectangle()
                .fill(Theme.hairline)
                .frame(height: 1)

            // Bottom subtle actions
            VStack(alignment: .leading, spacing: 4) {
                SidebarFooterButton(icon: "folder.badge.plus", title: "Add folder…") {
                    state.addProjectFolder()
                }

                if !state.hiddenProjects.isEmpty {
                    SidebarFooterButton(
                        icon: "eye",
                        title: "Restore \(state.hiddenProjects.count) hidden",
                        isSubtle: true
                    ) {
                        state.restoreHiddenProjects()
                    }
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 8)
        }
        .background(Theme.paneBackground(scheme: colorScheme))
        .alert(
            "Rename Thread",
            isPresented: Binding(
                get: { state.renamingThread != nil },
                set: { if !$0 { state.renamingThread = nil } }
            )
        ) {
            TextField("Thread title", text: $state.renameDraft)
            Button("Cancel", role: .cancel) { state.renamingThread = nil }
            Button("Rename") { state.commitRename() }
        }
    }
}

private struct ProjectHeaderRow: View {
    let project: ProjectGroup
    let isExpanded: Bool
    let onToggle: () -> Void
    let onNewThread: () -> Void
    let onReveal: () -> Void
    let onCleanEmpty: () -> Void
    let onRemove: () -> Void

    @Environment(\.colorScheme) private var colorScheme
    @State private var isHovered: Bool = false

    var body: some View {
        HStack(spacing: 5) {
            Button(action: onToggle) {
                HStack(spacing: 6) {
                    Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 8.5, weight: .semibold))
                        .foregroundStyle(.tertiary)
                        .frame(width: 10)
                    Text(project.name)
                        .font(.system(size: 12.5, weight: .medium))
                        .foregroundStyle(.primary.opacity(0.9))
                        .lineLimit(1)
                    Spacer(minLength: 4)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            Button(action: onNewThread) {
                Image(systemName: "plus")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(.secondary)
                    .frame(width: 20, height: 20)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .opacity(isHovered ? 1.0 : 0.0)
            .help("New thread in \(project.name)")
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 5)
        .background(
            isHovered ? Theme.hoverRowBackground(scheme: colorScheme) : Color.clear,
            in: RoundedRectangle(cornerRadius: 6)
        )
        .onHover { isHovered = $0 }
        .help(project.id)
        .contextMenu {
            Button("New Thread", action: onNewThread)
            Button("Reveal in Finder", action: onReveal)
            Button("Clean Up Empty Threads", action: onCleanEmpty)
            Divider()
            Button("Remove Folder from Sidebar", role: .destructive, action: onRemove)
        }
    }
}

private struct ThreadSidebarRow: View {
    let thread: ThreadRecord
    let isSelected: Bool
    let onSelect: () -> Void
    let onRename: () -> Void
    let onDelete: () -> Void

    @Environment(\.colorScheme) private var colorScheme
    @State private var isHovered: Bool = false

    var body: some View {
        Button(action: onSelect) {
            HStack(spacing: 6) {
                Text(thread.displayTitle)
                    .font(.system(size: 12.5, weight: isSelected ? .medium : .regular))
                    .foregroundStyle(isSelected ? Color.primary : Color.primary.opacity(0.78))
                    .lineLimit(1)
                Spacer(minLength: 4)
                if thread.hasPendingCommitment || thread.hasPendingChange {
                    Circle()
                        .fill(Color.orange)
                        .frame(width: 6, height: 6)
                }
            }
            .padding(.leading, 22)
            .padding(.trailing, 8)
            .padding(.vertical, 5)
            .background(
                rowBackground,
                in: RoundedRectangle(cornerRadius: 6)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
        .contextMenu {
            Button("Rename…", action: onRename)
            Divider()
            Button("Delete Thread", role: .destructive, action: onDelete)
        }
    }

    private var rowBackground: Color {
        if isSelected {
            return Theme.activeRowBackground(scheme: colorScheme)
        }
        if isHovered {
            return Theme.hoverRowBackground(scheme: colorScheme)
        }
        return .clear
    }
}

private struct SidebarFooterButton: View {
    let icon: String
    let title: String
    var isSubtle: Bool = false
    let action: () -> Void

    @Environment(\.colorScheme) private var colorScheme
    @State private var isHovered: Bool = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 7) {
                Image(systemName: icon)
                    .font(.system(size: isSubtle ? 11 : 12))
                Text(title)
                    .font(.system(size: isSubtle ? 11.5 : 12.5))
                Spacer()
            }
            .foregroundStyle(isSubtle ? AnyShapeStyle(.tertiary) : AnyShapeStyle(.secondary))
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(
                isHovered ? Theme.hoverRowBackground(scheme: colorScheme) : Color.clear,
                in: RoundedRectangle(cornerRadius: 6)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
    }
}
