import AppKit
import PathfinderCore
import SwiftUI

@MainActor
final class PathfinderAppDelegate: NSObject, NSApplicationDelegate {
    var onReopen: (() -> Void)?
    var onTerminate: (() -> Void)?

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag {
            if let existing = sender.windows.first(where: { $0.canBecomeMain }) {
                existing.makeKeyAndOrderFront(nil)
            } else {
                onReopen?()
            }
        }
        sender.activate(ignoringOtherApps: true)
        return true
    }

    func applicationWillTerminate(_ notification: Notification) {
        onTerminate?()
    }
}

@main
struct PathfinderMacApp: App {
    @NSApplicationDelegateAdaptor(PathfinderAppDelegate.self) private var appDelegate
    @State private var state = AppState()
    @Environment(\.openWindow) private var openWindow

    var body: some Scene {
        Window("Pathfinder", id: "main") {
            ContentView(state: state)
                .frame(minWidth: 1020, minHeight: 640)
                .onAppear {
                    wireDelegate()
                }
        }
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("New Thread") {
                    openMainWindowIfNeeded()
                    if let folder = state.activeThread?.cwd ?? state.allProjects.first?.id {
                        state.createNewThread(in: folder)
                    } else {
                        state.addProjectFolder()
                    }
                }
                .keyboardShortcut("n", modifiers: .command)

                Button("Add Project Folder…") {
                    openMainWindowIfNeeded()
                    state.addProjectFolder()
                }
                .keyboardShortcut("o", modifiers: [.command, .shift])

                Button("Open File in Side Pane…") {
                    openMainWindowIfNeeded()
                    state.openFilePickerForSource()
                }
                .keyboardShortcut("o", modifiers: .command)

                Divider()

                Button("Open Database…") {
                    openMainWindowIfNeeded()
                    state.openDatabasePanel()
                }
            }
            CommandMenu("View") {
                Button("Show Main Window") {
                    openMainWindowIfNeeded()
                }
                .keyboardShortcut("1", modifiers: .command)

                Button("Knowledge Graph") {
                    openMainWindowIfNeeded()
                    state.openRightTab(.graph)
                }
                .keyboardShortcut("g", modifiers: .command)

                Button("Plan & Map") {
                    openMainWindowIfNeeded()
                    state.openRightTab(.plan)
                }
                .keyboardShortcut("p", modifiers: .command)

                Button("Toggle Side Pane") {
                    state.isRightPaneVisible.toggle()
                }
                .keyboardShortcut("\\", modifiers: .command)

                Divider()

                Toggle("Hide Empty Threads", isOn: $state.hideEmptyThreads)

                Divider()

                Button("Fit Graph to Window") {
                    state.requestFitToView()
                }
                .keyboardShortcut("0", modifiers: .command)

                Button("Zoom In") {
                    state.zoomIn()
                }
                .keyboardShortcut("+", modifiers: .command)

                Button("Zoom Out") {
                    state.zoomOut()
                }
                .keyboardShortcut("-", modifiers: .command)

                Divider()

                Button("Reload Database") {
                    state.reload()
                }
                .keyboardShortcut("r", modifiers: .command)

                Button(state.snapshot.isDemo ? "Load Local Database" : "Show Demo") {
                    state.toggleDemo()
                }
            }
        }
    }

    private func wireDelegate() {
        appDelegate.onReopen = { [openWindow] in
            openWindow(id: "main")
        }
        appDelegate.onTerminate = { [state] in
            state.shutdown()
        }
    }

    private func openMainWindowIfNeeded() {
        openWindow(id: "main")
        NSApp.activate(ignoringOtherApps: true)
    }
}

private struct ContentView: View {
    @Bindable var state: AppState

    var body: some View {
        NavigationSplitView {
            SidebarView(state: state)
                .navigationSplitViewColumnWidth(min: 220, ideal: 245, max: 310)
        } detail: {
            HSplitView {
                Group {
                    if let thread = state.activeThread {
                        ThreadView(state: state, thread: thread)
                    } else {
                        EmptySessionView(state: state)
                    }
                }
                .frame(minWidth: 420, maxWidth: .infinity, maxHeight: .infinity)

                if state.isRightPaneVisible {
                    RightPaneView(state: state)
                        .frame(minWidth: 320, idealWidth: 460, maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .navigationTitle(state.activeThread?.displayTitle ?? "Pathfinder")
        .navigationSubtitle(
            state.activeThread.map { KnowledgeSnapshot.workspaceDisplayName($0.cwd) } ?? ""
        )
        .toolbar {
            ToolbarItemGroup(placement: .primaryAction) {
                if state.snapshot.isDemo {
                    Text("Demo")
                        .font(.caption.weight(.semibold))
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                        .background(Color.accentColor.opacity(0.15), in: Capsule())
                }

                // Single right-pane toggle button (no duplicates)
                Button {
                    state.isRightPaneVisible.toggle()
                } label: {
                    Label("Side Pane", systemImage: "sidebar.right")
                }
                .help("Toggle Side Pane (⌘\\)")
            }
        }
    }
}

private struct EmptySessionView: View {
    @Bindable var state: AppState

    var body: some View {
        VStack(spacing: 14) {
            Spacer()
            if !state.allProjects.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(state.allProjects.prefix(5)) { project in
                        Button {
                            state.createNewThread(in: project.id)
                        } label: {
                            HStack(spacing: 8) {
                                Image(systemName: "folder")
                                    .foregroundStyle(.secondary)
                                Text(project.name)
                                Spacer()
                                Image(systemName: "plus")
                                    .font(.caption)
                                    .foregroundStyle(.tertiary)
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 7)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                    Divider()
                    Button {
                        state.addProjectFolder()
                    } label: {
                        HStack(spacing: 8) {
                            Image(systemName: "folder.badge.plus")
                                .foregroundStyle(.secondary)
                            Text("Choose another folder…")
                                .foregroundStyle(.secondary)
                            Spacer()
                        }
                        .padding(.horizontal, 12)
                        .padding(.vertical, 7)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
                .frame(width: 280)
                .padding(.vertical, 6)
                .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.secondary.opacity(0.20)))
            } else {
                Button("Add Project Folder…") {
                    state.addProjectFolder()
                }
                .buttonStyle(.borderedProminent)
            }
            Spacer()
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color(nsColor: .textBackgroundColor))
    }
}
