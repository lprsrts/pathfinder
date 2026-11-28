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
                .frame(minWidth: 980, minHeight: 620)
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

            CommandGroup(after: .sidebar) {
                Button("Show Main Window") {
                    openMainWindowIfNeeded()
                }
                .keyboardShortcut("1", modifiers: .command)

                Button("New Tab") {
                    openMainWindowIfNeeded()
                    state.newRightTab()
                }
                .keyboardShortcut("t", modifiers: .command)

                Button("Browser") {
                    openMainWindowIfNeeded()
                    state.openRightTab(.browser(nil))
                }
                .keyboardShortcut("b", modifiers: .command)

                Button("Files") {
                    openMainWindowIfNeeded()
                    state.openRightTab(.file(nil, showTree: true))
                }
                .keyboardShortcut("f", modifiers: [.command, .shift])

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

                if !state.hiddenProjects.isEmpty {
                    Button("Restore \(state.hiddenProjects.count) Hidden Folders") {
                        state.restoreHiddenProjects()
                    }
                }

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
    @State private var columnVisibility: NavigationSplitViewVisibility = .all
    @State private var inspectorWidth: CGFloat = 520

    var body: some View {
        NavigationSplitView(columnVisibility: $columnVisibility) {
            SidebarView(state: state)
                .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
                .navigationSplitViewColumnWidth(min: 200, ideal: 235, max: 300)
        } detail: {
            Group {
                if let thread = state.activeThread {
                    ThreadView(state: state, thread: thread)
                } else {
                    EmptySessionView(state: state)
                }
            }
            .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
            .navigationTitle("")
            .toolbar {
                ToolbarItem(placement: .navigation) {
                    Button {
                        if let folder = state.activeThread?.cwd ?? state.allProjects.first?.id {
                            state.createNewThread(in: folder)
                        } else {
                            state.addProjectFolder()
                        }
                    } label: {
                        Label("New Thread", systemImage: "square.and.pencil")
                    }
                    .help("New Thread (⌘N)")
                }

                if state.isRightPaneVisible && !state.openRightTabs.isEmpty {
                    ToolbarItem(placement: .primaryAction) {
                        SafariTabBar(
                            tabs: state.openRightTabs,
                            activeTabId: state.activeRightTabId,
                            availableWidth: max(120, inspectorWidth - 108),
                            onSelect: { state.activeRightTabId = $0 },
                            onClose: { state.closeRightTab($0) },
                            onSwitchContent: { tabId, content in
                                state.setTabContent(id: tabId, content)
                            }
                        )
                    }
                    .sharedBackgroundVisibility(.hidden)
                }

                ToolbarItemGroup(placement: .primaryAction) {
                    Button {
                        state.newRightTab()
                    } label: {
                        Label("New Tab", systemImage: "plus")
                    }
                    .help("New Tab (⌘T)")

                    Button {
                        state.isRightPaneVisible.toggle()
                    } label: {
                        Label("Side Pane", systemImage: "sidebar.right")
                    }
                    .help("Toggle Side Pane (⌘\\)")
                }
            }
        }
        .inspector(isPresented: $state.isRightPaneVisible) {
            RightPaneView(state: state)
                .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
                .onGeometryChange(for: CGFloat.self) { proxy in
                    proxy.size.width
                } action: { newWidth in
                    if newWidth > 0, abs(inspectorWidth - newWidth) > 1 {
                        inspectorWidth = newWidth
                    }
                }
                .inspectorColumnWidth(min: 300, ideal: 520, max: 900)
        }
        .toolbarBackgroundVisibility(.hidden, for: .windowToolbar)
    }
}

private struct EmptySessionView: View {
    @Bindable var state: AppState

    var body: some View {
        ContentUnavailableView {
            Label("Start a Pathfinder Thread", systemImage: "bubble.left.and.bubble.right")
        } description: {
            Text("Pick a thread from the sidebar or start a new one in a project folder.")
        } actions: {
            if let first = state.allProjects.first {
                Button("New Thread in \(first.name)") {
                    state.createNewThread(in: first.id)
                }
                .buttonStyle(.borderedProminent)
            }
            Button("Add Project Folder…") {
                state.addProjectFolder()
            }
            .buttonStyle(.bordered)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
