import AppKit
import PathfinderCore
import SwiftUI

/// Pure native macOS Liquid Glass sidebar using stock `List(.sidebar)` + `DisclosureGroup` + `.searchable`.
struct SidebarView: View {
    @Bindable var state: AppState

    var body: some View {
        List(selection: Binding(
            get: { state.activeThreadId },
            set: { newId in
                guard let newId else { return }
                for p in state.allProjects {
                    if let t = p.threads.first(where: { $0.id == newId }) {
                        state.selectThread(t)
                        return
                    }
                }
            }
        )) {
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
                        Text("No Threads")
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(project.threads) { thread in
                            HStack(spacing: 6) {
                                Text(thread.displayTitle)
                                    .lineLimit(1)
                                Spacer(minLength: 4)
                                if thread.hasPendingCommitment || thread.hasPendingChange {
                                    Circle()
                                        .fill(Color.orange)
                                        .frame(width: 6, height: 6)
                                }
                            }
                            .padding(.vertical, 2)
                            .tag(thread.id)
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
                        Label(project.name, systemImage: "folder")
                            .lineLimit(1)
                        Spacer()
                        Button {
                            state.createNewThread(in: project.id)
                        } label: {
                            Label("New Thread", systemImage: "plus")
                                .labelStyle(.iconOnly)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.borderless)
                        .controlSize(.small)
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
