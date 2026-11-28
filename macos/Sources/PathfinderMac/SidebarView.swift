import AppKit
import PathfinderCore
import SwiftUI

struct SidebarView: View {
    @Bindable var state: AppState

    var body: some View {
        List {
            // Minimal Projects & Threads hierarchy (single source of truth)
            ForEach(state.allProjects) { project in
                let isExpanded = Binding<Bool>(
                    get: { state.expandedProjects.contains(project.id) },
                    set: { open in
                        if open {
                            state.expandedProjects.insert(project.id)
                        } else {
                            state.expandedProjects.remove(project.id)
                        }
                    }
                )

                DisclosureGroup(isExpanded: isExpanded) {
                    if project.threads.isEmpty {
                        Button {
                            state.createNewThread(in: project.id)
                        } label: {
                            Text("Start a thread…")
                                .font(.caption)
                                .foregroundStyle(.tertiary)
                        }
                        .buttonStyle(.plain)
                    } else {
                        ForEach(project.threads) { thread in
                            let isSelected = state.activeThreadId == thread.id
                            Button {
                                state.selectThread(thread)
                            } label: {
                                HStack(spacing: 6) {
                                    Text(thread.displayTitle)
                                        .lineLimit(1)
                                        .font(.callout)
                                    Spacer(minLength: 4)
                                    if thread.hasPendingCommitment || thread.hasPendingChange {
                                        Circle()
                                            .fill(Color.orange)
                                            .frame(width: 6, height: 6)
                                    }
                                }
                                .padding(.vertical, 2)
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .listRowBackground(
                                isSelected
                                    ? Color.accentColor.opacity(0.16)
                                    : Color.clear
                            )
                            .contextMenu {
                                Button("Rename…") {
                                    state.beginRename(thread)
                                }
                                Divider()
                                Button("Delete Thread", role: .destructive) {
                                    state.deleteThread(thread)
                                }
                            }
                        }
                    }
                } label: {
                    HStack(spacing: 6) {
                        Text(project.name)
                            .font(.callout.weight(.medium))
                            .lineLimit(1)
                        Spacer()
                        Button {
                            state.createNewThread(in: project.id)
                        } label: {
                            Image(systemName: "plus")
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                        .help("New thread in \(project.name)")
                    }
                    .help(project.id)
                    .contextMenu {
                        Button("New Thread") {
                            state.createNewThread(in: project.id)
                        }
                        Button("Reveal in Finder") {
                            NSWorkspace.shared.selectFile(nil, inFileViewerRootedAtPath: project.id)
                        }
                        Button("Clean Up Empty Threads") {
                            state.cleanEmptyThreads(in: project.id)
                        }
                        Divider()
                        Button("Remove Folder from Sidebar", role: .destructive) {
                            state.removeProjectFromSidebar(project.id)
                        }
                    }
                }
            }

            // Bottom subtle actions inside sidebar
            Section {
                Button {
                    state.addProjectFolder()
                } label: {
                    Label("Add folder…", systemImage: "folder.badge.plus")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)

                if !state.hiddenProjects.isEmpty {
                    Button {
                        state.restoreHiddenProjects()
                    } label: {
                        Label("Restore \(state.hiddenProjects.count) hidden", systemImage: "eye")
                            .font(.caption)
                            .foregroundStyle(.tertiary)
                    }
                    .buttonStyle(.plain)
                }
            }
        }
        .listStyle(.sidebar)
        .searchable(text: $state.searchText, placement: .sidebar, prompt: "Search")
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
