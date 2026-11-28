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
        for window in NSApp.windows {
            Self.configureChrome(window)
        }
    }

    static func configureChrome(_ window: NSWindow) {
        window.styleMask.insert(.fullSizeContentView)
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.toolbar = nil
        alignTrafficLights(in: window)
    }

    static func alignTrafficLights(in window: NSWindow) {
        let buttons: [NSWindow.ButtonType] = [.closeButton, .miniaturizeButton, .zoomButton]
        let leftInset: CGFloat = 14
        let spacing: CGFloat = 20
        for (idx, kind) in buttons.enumerated() {
            guard let btn = window.standardWindowButton(kind),
                  let container = btn.superview
            else { continue }
            var frame = btn.frame
            let targetCenterFromTop = Theme.topBarHeight / 2
            frame.origin.y = container.bounds.height - targetCenterFromTop - (frame.height / 2)
            frame.origin.x = leftInset + CGFloat(idx) * spacing
            btn.setFrameOrigin(frame.origin)
        }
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
        .windowStyle(.hiddenTitleBar)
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

                Button("Browser") {
                    openMainWindowIfNeeded()
                    state.openRightTab(.browser(nil))
                }
                .keyboardShortcut("b", modifiers: .command)

                Button("Files") {
                    openMainWindowIfNeeded()
                    state.openRightTab(.files)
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

                Button("Toggle Sidebar") {
                    state.isSidebarVisible.toggle()
                }
                .keyboardShortcut("s", modifiers: [.command, .shift])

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

/// Allows dragging the window from custom hidden-titlebar header regions.
struct WindowDragArea: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView {
        DraggableHeaderNSView()
    }

    func updateNSView(_ nsView: NSView, context: Context) {}
}

private final class DraggableHeaderNSView: NSView {
    override func mouseDown(with event: NSEvent) {
        window?.performDrag(with: event)
    }
}

/// Configures the hosting NSWindow so traffic lights sit centered inside our 38px bar.
private struct WindowChromeConfigurator: NSViewRepresentable {
    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        DispatchQueue.main.async {
            if let window = view.window {
                context.coordinator.attach(to: window)
            }
        }
        return view
    }

    func updateNSView(_ nsView: NSView, context: Context) {
        if let window = nsView.window {
            context.coordinator.attach(to: window)
            PathfinderAppDelegate.alignTrafficLights(in: window)
        }
    }

    static func dismantleNSView(_ nsView: NSView, coordinator: Coordinator) {
        coordinator.detach()
    }

    @MainActor
    final class Coordinator {
        private weak var attachedWindow: NSWindow?
        private var observers: [NSObjectProtocol] = []

        func attach(to window: NSWindow) {
            PathfinderAppDelegate.configureChrome(window)
            guard attachedWindow !== window else { return }
            detach()
            attachedWindow = window

            let names: [Notification.Name] = [
                NSWindow.didResizeNotification,
                NSWindow.didEndLiveResizeNotification,
                NSWindow.didBecomeKeyNotification,
                NSWindow.didExitFullScreenNotification,
            ]
            for name in names {
                let obs = NotificationCenter.default.addObserver(
                    forName: name,
                    object: window,
                    queue: .main
                ) { [weak window] _ in
                    Task { @MainActor in
                        if let window {
                            PathfinderAppDelegate.alignTrafficLights(in: window)
                        }
                    }
                }
                observers.append(obs)
            }
        }

        func detach() {
            for obs in observers {
                NotificationCenter.default.removeObserver(obs)
            }
            observers.removeAll()
        }
    }
}

/// Thin 1px visual divider with a 6px hit target and native macOS resize cursor.
private struct PaneSplitDivider: View {
    let onDrag: (CGFloat) -> Void
    @State private var isHovered = false
    @State private var lastDragX: CGFloat?

    var body: some View {
        ZStack {
            Rectangle()
                .fill(isHovered ? Color.accentColor.opacity(0.45) : Theme.hairline)
                .frame(width: 1)
        }
        .frame(width: 1)
        .frame(maxHeight: .infinity)
        .contentShape(Rectangle().inset(by: -3))
        .onHover { inside in
            isHovered = inside
            if inside {
                NSCursor.resizeLeftRight.push()
            } else {
                NSCursor.pop()
            }
        }
        .gesture(
            DragGesture(minimumDistance: 1, coordinateSpace: .global)
                .onChanged { value in
                    if let last = lastDragX {
                        onDrag(value.location.x - last)
                    }
                    lastDragX = value.location.x
                }
                .onEnded { _ in
                    lastDragX = nil
                }
        )
    }
}

private struct ContentView: View {
    @Bindable var state: AppState
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        GeometryReader { geo in
            let totalWidth = geo.size.width
            let sidebarW: CGFloat = state.isSidebarVisible
                ? min(max(200, state.sidebarWidth), min(340, totalWidth * 0.35))
                : 0
            let remainingW = max(320, totalWidth - sidebarW - (state.isSidebarVisible ? 1 : 0))
            let rightW: CGFloat = state.isRightPaneVisible
                ? min(max(300, remainingW * CGFloat(state.rightPaneRatio)), max(300, remainingW - 360))
                : 0
            let centerW = max(360, remainingW - rightW - (state.isRightPaneVisible ? 1 : 0))

            HStack(spacing: 0) {
                if state.isSidebarVisible {
                    SidebarView(state: state)
                        .frame(width: sidebarW)
                        .frame(maxHeight: .infinity)

                    PaneSplitDivider(
                        onDrag: { dx in
                            state.sidebarWidth = min(340, max(200, state.sidebarWidth + dx))
                        }
                    )
                }

                // Center pane with unified 38px header bar
                VStack(spacing: 0) {
                    centerTopBar

                    Rectangle()
                        .fill(Theme.hairline)
                        .frame(height: 1)

                    Group {
                        if let thread = state.activeThread {
                            ThreadView(state: state, thread: thread)
                        } else {
                            EmptySessionView(state: state)
                        }
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
                .frame(width: centerW)
                .frame(maxHeight: .infinity)
                .background(Theme.mainBackground(scheme: colorScheme))

                if state.isRightPaneVisible {
                    PaneSplitDivider(
                        onDrag: { dx in
                            guard remainingW > 0 else { return }
                            let newRightW = rightW - dx
                            let newRatio = Double(newRightW / remainingW)
                            state.rightPaneRatio = min(0.75, max(0.25, newRatio))
                        }
                    )

                    RightPaneView(state: state)
                        .frame(width: rightW)
                        .frame(maxHeight: .infinity)
                }
            }
            .frame(width: totalWidth, height: geo.size.height, alignment: .leading)
        }
        .ignoresSafeArea(.all, edges: .top)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Theme.mainBackground(scheme: colorScheme))
        .background(WindowChromeConfigurator())
    }

    private var centerTopBar: some View {
        HStack(spacing: 8) {
            if !state.isSidebarVisible {
                Button {
                    state.isSidebarVisible = true
                } label: {
                    Image(systemName: "sidebar.left")
                        .font(.system(size: 12.5))
                        .foregroundStyle(.secondary)
                        .frame(width: 26, height: 26)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Show Sidebar (⌘⇧S)")
            }

            HStack(spacing: 6) {
                Text(state.activeThread?.displayTitle ?? "Pathfinder")
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(.primary.opacity(0.92))
                    .lineLimit(1)

                if let cwd = state.activeThread?.cwd {
                    Text(KnowledgeSnapshot.workspaceDisplayName(cwd))
                        .font(.system(size: 11.5))
                        .foregroundStyle(.tertiary)
                        .lineLimit(1)
                }
            }

            Spacer(minLength: 8)

            if state.snapshot.isDemo {
                Text("Demo")
                    .font(.system(size: 10.5, weight: .medium))
                    .foregroundStyle(Color.accentColor)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(Color.accentColor.opacity(0.14), in: Capsule())
            }

            if !state.isRightPaneVisible {
                Button {
                    state.isRightPaneVisible = true
                } label: {
                    Image(systemName: "sidebar.right")
                        .font(.system(size: 12.5))
                        .foregroundStyle(.secondary)
                        .frame(width: 26, height: 26)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Show Side Pane (⌘\\)")
            }
        }
        .padding(.leading, state.isSidebarVisible ? 14 : 76)
        .padding(.trailing, 10)
        .frame(height: Theme.topBarHeight)
        .background(
            ZStack {
                Theme.mainBackground(scheme: colorScheme)
                WindowDragArea()
            }
        )
    }
}

private struct EmptySessionView: View {
    @Bindable var state: AppState
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        VStack(spacing: 14) {
            Spacer()
            if !state.allProjects.isEmpty {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(state.allProjects.prefix(5)) { project in
                        EmptyProjectRow(name: project.name) {
                            state.createNewThread(in: project.id)
                        }
                    }
                    Rectangle()
                        .fill(Theme.hairline)
                        .frame(height: 1)
                        .padding(.vertical, 4)
                    Button {
                        state.addProjectFolder()
                    } label: {
                        HStack(spacing: 8) {
                            Image(systemName: "folder.badge.plus")
                                .font(.system(size: 12.5))
                                .foregroundStyle(.secondary)
                            Text("Choose another folder…")
                                .font(.system(size: 12.5))
                                .foregroundStyle(.secondary)
                            Spacer()
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 7)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
                .frame(width: 280)
                .padding(6)
                .background(Theme.cardSurface(scheme: colorScheme), in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Theme.hairline))
            } else {
                Button("Add Project Folder…") {
                    state.addProjectFolder()
                }
                .buttonStyle(.borderedProminent)
            }
            Spacer()
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Theme.mainBackground(scheme: colorScheme))
    }
}

private struct EmptyProjectRow: View {
    let name: String
    let action: () -> Void

    @Environment(\.colorScheme) private var colorScheme
    @State private var isHovered: Bool = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: "folder")
                    .font(.system(size: 12.5))
                    .foregroundStyle(.secondary)
                Text(name)
                    .font(.system(size: 13))
                Spacer()
                Image(systemName: "plus")
                    .font(.system(size: 11))
                    .foregroundStyle(.tertiary)
                    .opacity(isHovered ? 1.0 : 0.45)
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
