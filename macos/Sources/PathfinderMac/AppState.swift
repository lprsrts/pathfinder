import AppKit
import Foundation
import Observation
import PathfinderCore
import SwiftUI

enum RightTabItem: Identifiable, Hashable {
    case browser(id: String = UUID().uuidString, url: URL?)
    case files
    case graph
    case plan
    case source(SourceRef)

    var id: String {
        switch self {
        case .browser(let id, _): "tab-browser-\(id)"
        case .files: "tab-files"
        case .graph: "tab-graph"
        case .plan: "tab-plan"
        case .source(let ref): "tab-source-\(ref.rawPath)"
        }
    }

    var title: String {
        switch self {
        case .browser(_, let url):
            if let host = url?.host, !host.isEmpty {
                return host.replacingOccurrences(of: "www.", with: "")
            }
            return "Browser"
        case .files: return "Files"
        case .graph: return "Knowledge Graph"
        case .plan: return "Plan"
        case .source(let ref): return URL(fileURLWithPath: ref.rawPath).lastPathComponent
        }
    }

    var systemImage: String {
        switch self {
        case .browser: "globe"
        case .files: "folder"
        case .graph: "point.3.connected.trianglepath.dotted"
        case .plan: "list.bullet.rectangle"
        case .source(let ref): ref.isPDF ? "doc.richtext" : "doc.text"
        }
    }
}

struct ThreadLayoutState: Codable, Equatable {
    var isRightPaneVisible: Bool
    var rightPaneRatio: Double
    var openTabIds: [String]
    var activeTabId: String?
}

@MainActor
@Observable
final class AppState {
    var snapshot: KnowledgeSnapshot

    // Active thread (nil = clean New Session landing screen)
    var activeThreadId: String?

    // Sidebar visibility & width
    var isSidebarVisible: Bool = true
    var sidebarWidth: CGFloat = 240

    // Right pane: dynamic open tabs + 50/50 ratio of remaining width (saved per thread)
    var isRightPaneVisible: Bool = false {
        didSet { saveCurrentThreadLayout() }
    }
    var rightPaneRatio: Double = 0.5 {
        didSet { saveCurrentThreadLayout() }
    }
    var openRightTabs: [RightTabItem] = [] {
        didSet { saveCurrentThreadLayout() }
    }
    var activeRightTabId: String? {
        didSet { saveCurrentThreadLayout() }
    }
    var activeFileSource: SourceRef?

    private var savedThreadLayouts: [String: ThreadLayoutState] = [:]
    private var isRestoringLayout: Bool = false
    private static let threadLayoutsKey = "pf.threadLayouts"

    // Sidebar organization (persisted in UserDefaults)
    var expandedProjects: Set<String> = []
    var customProjects: [String] = []
    var hiddenProjects: Set<String> = []
    var hideEmptyThreads: Bool = true
    var searchText: String = ""

    // Rename sheet state
    var renamingThread: ThreadRecord?
    var renameDraft: String = ""

    // Graph / DAG filter state
    var graphAllWorkspaces: Bool = false
    var selectedDomain: String?
    var activeStates: Set<VisualState> = Set(VisualState.allCases)
    var selectedConceptId: String?
    var hoveredConceptId: String?
    var statusMessage: String?

    // Camera state
    var zoom: CGFloat = 1.0
    var pan: CGSize = .zero
    var fitRequestToken: Int = 0
    var focusNodeRequest: (id: String, token: Int)?

    // Composer & live streaming state
    var composerText: String = ""
    var attachedFiles: [URL] = []
    var isStreaming: Bool = false
    var streamingText: String = ""
    var streamingSteps: [TurnStep] = []
    var lastError: String?

    private let store = KnowledgeStore()
    private let bridge = PathfinderBridge()
    private var fileWatcher: DispatchSourceFileSystemObject?
    private var walWatcher: DispatchSourceFileSystemObject?
    private var watchedURL: URL?

    private static let customProjectsKey = "pf.customProjects"
    private static let hiddenProjectsKey = "pf.hiddenProjects"

    init() {
        self.customProjects = UserDefaults.standard.stringArray(forKey: Self.customProjectsKey) ?? []
        self.hiddenProjects = Set(UserDefaults.standard.stringArray(forKey: Self.hiddenProjectsKey) ?? [])
        if let data = UserDefaults.standard.data(forKey: Self.threadLayoutsKey),
           let decoded = try? JSONDecoder().decode([String: ThreadLayoutState].self, from: data)
        {
            self.savedThreadLayouts = decoded
        }

        let args = CommandLine.arguments
        if args.contains("--demo") {
            self.snapshot = KnowledgeStore.demoSnapshot()
            self.statusMessage = "Demo"
            self.setupInitialSelection()
            return
        }

        let explicitDB: URL? = {
            if let idx = args.firstIndex(of: "--db"), idx + 1 < args.count {
                return URL(fileURLWithPath: args[idx + 1])
            }
            return nil
        }()

        let targetURL = explicitDB ?? PathfinderPaths.resolveDatabasePath()
        if let url = targetURL, FileManager.default.fileExists(atPath: url.path) {
            do {
                let loaded = try store.loadSnapshot(from: url)
                if loaded.concepts.isEmpty && loaded.projects.isEmpty {
                    self.snapshot = KnowledgeStore.demoSnapshot()
                    self.statusMessage = "Demo"
                } else {
                    self.snapshot = loaded
                    self.statusMessage = nil
                }
                startWatching(url: url)
            } catch {
                self.snapshot = KnowledgeStore.demoSnapshot()
                self.statusMessage = error.localizedDescription
            }
        } else {
            self.snapshot = KnowledgeStore.demoSnapshot()
            self.statusMessage = "Demo"
        }
        setupInitialSelection()
    }

    private func setupInitialSelection() {
        let visible = allProjects
        if let firstProject = visible.first {
            expandedProjects.insert(firstProject.id)
            if let firstThread = firstProject.threads.first {
                activeThreadId = firstThread.id
                restoreLayout(for: firstThread.id)
            }
        }
    }

    private func saveCurrentThreadLayout() {
        guard !isRestoringLayout, let tid = activeThreadId else { return }
        let encoded = ThreadLayoutState(
            isRightPaneVisible: isRightPaneVisible,
            rightPaneRatio: rightPaneRatio,
            openTabIds: openRightTabs.map(encodeTab),
            activeTabId: activeRightTabId
        )
        savedThreadLayouts[tid] = encoded
        if let data = try? JSONEncoder().encode(savedThreadLayouts) {
            UserDefaults.standard.set(data, forKey: Self.threadLayoutsKey)
        }
    }

    private func restoreLayout(for threadId: String) {
        isRestoringLayout = true
        defer { isRestoringLayout = false }

        if let saved = savedThreadLayouts[threadId] {
            let threadCwd = snapshot.projects
                .flatMap(\.threads)
                .first(where: { $0.id == threadId })?
                .cwd ?? ""
            isRightPaneVisible = saved.isRightPaneVisible
            rightPaneRatio = min(0.75, max(0.25, saved.rightPaneRatio))
            openRightTabs = saved.openTabIds.compactMap { decodeTab($0, cwd: threadCwd) }
            if let active = saved.activeTabId, openRightTabs.contains(where: { $0.id == active }) {
                activeRightTabId = active
            } else {
                activeRightTabId = openRightTabs.first?.id
            }
        } else {
            isRightPaneVisible = false
            rightPaneRatio = 0.5
            openRightTabs = []
            activeRightTabId = nil
        }
    }

    private func encodeTab(_ tab: RightTabItem) -> String {
        switch tab {
        case .browser(let id, let url):
            return "browser:\(id)|\(url?.absoluteString ?? "")"
        case .files:
            return "files"
        case .graph:
            return "graph"
        case .plan:
            return "plan"
        case .source(let ref):
            let storedPath = ref.fileURL?.path ?? ref.rawPath
            return "source:\(storedPath)|\(ref.page.map(String.init) ?? "")|\(ref.startLine.map(String.init) ?? "")|\(ref.endLine.map(String.init) ?? "")"
        }
    }

    private func decodeTab(_ raw: String, cwd: String) -> RightTabItem? {
        if raw == "files" { return .files }
        if raw == "graph" { return .graph }
        if raw == "plan" { return .plan }
        if raw.hasPrefix("browser:") {
            let rest = String(raw.dropFirst("browser:".count))
            if let bar = rest.firstIndex(of: "|") {
                let id = String(rest[..<bar])
                let urlStr = String(rest[rest.index(after: bar)...])
                return .browser(
                    id: id.isEmpty ? UUID().uuidString : id,
                    url: urlStr.isEmpty ? nil : URL(string: urlStr)
                )
            }
            return .browser(url: rest.isEmpty ? nil : URL(string: rest))
        }
        if raw.hasPrefix("source:") {
            let rest = String(raw.dropFirst("source:".count))
            let parts = rest.split(separator: "|", omittingEmptySubsequences: false).map(String.init)
            guard let path = parts.first, !path.isEmpty else { return nil }
            let page = parts.count > 1 ? Int(parts[1]) : nil
            let sLine = parts.count > 2 ? Int(parts[2]) : nil
            let eLine = parts.count > 3 ? Int(parts[3]) : nil
            let url: URL? = if FileManager.default.fileExists(atPath: path) {
                URL(fileURLWithPath: path)
            } else if !cwd.isEmpty {
                CitationParser.resolveFile(rawPath: path, cwd: cwd)
            } else {
                nil
            }
            return .source(
                SourceRef(
                    id: path,
                    display: URL(fileURLWithPath: path).lastPathComponent,
                    rawPath: path,
                    fileURL: url,
                    page: page,
                    startLine: sLine,
                    endLine: eLine
                )
            )
        }
        return nil
    }

    // MARK: - Right Pane Tab Management

    var activeRightTab: RightTabItem? {
        guard let id = activeRightTabId else { return nil }
        return openRightTabs.first { $0.id == id }
    }

    func openRightTab(_ tab: RightTabItem) {
        if let existingIdx = openRightTabs.firstIndex(where: { $0.id == tab.id }) {
            // Update source ref (e.g. new page/line in same PDF)
            openRightTabs[existingIdx] = tab
        } else {
            openRightTabs.append(tab)
        }
        activeRightTabId = tab.id
        isRightPaneVisible = true
        if case .graph = tab {
            requestFitToView()
        }
    }

    func closeRightTab(_ id: String) {
        guard let idx = openRightTabs.firstIndex(where: { $0.id == id }) else { return }
        openRightTabs.remove(at: idx)
        if activeRightTabId == id {
            if openRightTabs.isEmpty {
                activeRightTabId = nil
            } else {
                activeRightTabId = openRightTabs[min(idx, openRightTabs.count - 1)].id
            }
        }
    }

    func openURLInBrowser(_ url: URL) {
        if let existing = openRightTabs.first(where: {
            if case .browser(_, let existingURL) = $0 { return existingURL == url }
            return false
        }) {
            activeRightTabId = existing.id
            isRightPaneVisible = true
            return
        }
        openRightTab(.browser(url: url))
    }

    func updateBrowserTabURL(id: String, url: URL) {
        guard let idx = openRightTabs.firstIndex(where: {
            if case .browser(let tabId, _) = $0 { return tabId == id }
            return false
        }) else { return }
        if case .browser(_, let current) = openRightTabs[idx], current == url {
            return
        }
        openRightTabs[idx] = .browser(id: id, url: url)
    }

    func openSourceRef(_ ref: SourceRef) {
        activeFileSource = ref
        openRightTab(.source(ref))
    }

    func openFileInFilesTab(_ url: URL) {
        let ref = SourceRef(
            id: url.path,
            display: url.lastPathComponent,
            rawPath: url.path,
            fileURL: url,
            page: nil,
            startLine: nil,
            endLine: nil
        )
        activeFileSource = ref
        openRightTab(.files)
    }

    var activeProjectRootPath: String? {
        activeThread?.cwd ?? allProjects.first?.id
    }

    func openFilePickerForSource() {
        let panel = NSOpenPanel()
        panel.title = "Open File in Side Pane"
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        if let cwd = activeThread?.cwd {
            panel.directoryURL = URL(fileURLWithPath: cwd)
        }
        if panel.runModal() == .OK, let url = panel.url {
            let ref = SourceRef(
                id: url.path,
                display: url.lastPathComponent,
                rawPath: url.path,
                fileURL: url,
                page: nil,
                startLine: nil,
                endLine: nil
            )
            openSourceRef(ref)
        }
    }

    // MARK: - Projects & Threads Organization

    var allProjects: [ProjectGroup] {
        var byPath: [String: ProjectGroup] = Dictionary(uniqueKeysWithValues: snapshot.projects.map { ($0.id, $0) })
        for custom in customProjects where byPath[custom] == nil {
            byPath[custom] = ProjectGroup(path: custom, threads: [])
        }
        let q = searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()

        let groups = byPath.values
            .filter { !hiddenProjects.contains($0.id) }
            .map { group -> ProjectGroup in
                let threads = group.threads.filter { t in
                    if !hideEmptyThreads { return true }
                    if t.id == activeThreadId { return true }
                    return !t.history.isEmpty || (t.goal != nil && !(t.goal?.isEmpty ?? true))
                }
                return ProjectGroup(path: group.id, threads: threads)
            }
            .sorted { lhs, rhs in
                let lt = lhs.threads.first?.updatedAt ?? ""
                let rt = rhs.threads.first?.updatedAt ?? ""
                if lt != rt { return lt > rt }
                return lhs.name.localizedCaseInsensitiveCompare(rhs.name) == .orderedAscending
            }

        guard !q.isEmpty else { return groups }
        return groups.compactMap { group in
            if group.name.lowercased().contains(q) { return group }
            let matching = group.threads.filter { $0.displayTitle.lowercased().contains(q) }
            guard !matching.isEmpty else { return nil }
            return ProjectGroup(path: group.id, threads: matching)
        }
    }

    var activeThread: ThreadRecord? {
        guard let id = activeThreadId else { return nil }
        for p in snapshot.projects {
            if let t = p.threads.first(where: { $0.id == id }) {
                return t
            }
        }
        return nil
    }

    func selectThread(_ thread: ThreadRecord) {
        activeThreadId = thread.id
        lastError = nil
        restoreLayout(for: thread.id)
        if activeRightTabId == RightTabItem.graph.id {
            requestFitToView()
        }
    }

    func addProjectFolder() {
        let panel = NSOpenPanel()
        panel.title = "Add Project Folder"
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        if panel.runModal() == .OK, let url = panel.url {
            let path = url.path
            hiddenProjects.remove(path)
            if !customProjects.contains(path) {
                customProjects.insert(path, at: 0)
            }
            persistFolders()
            expandedProjects.insert(path)
            createNewThread(in: path)
        }
    }

    func removeProjectFromSidebar(_ path: String) {
        hiddenProjects.insert(path)
        customProjects.removeAll { $0 == path }
        persistFolders()
        if activeThread?.cwd == path {
            activeThreadId = allProjects.first?.threads.first?.id
        }
    }

    func restoreHiddenProjects() {
        hiddenProjects.removeAll()
        persistFolders()
    }

    private func persistFolders() {
        UserDefaults.standard.set(customProjects, forKey: Self.customProjectsKey)
        UserDefaults.standard.set(Array(hiddenProjects), forKey: Self.hiddenProjectsKey)
    }

    func createNewThread(in folderPath: String) {
        hiddenProjects.remove(folderPath)
        expandedProjects.insert(folderPath)
        lastError = nil
        Task {
            do {
                let newId = try await bridge.createSession(cwd: folderPath)
                reload()
                activeThreadId = newId
            } catch {
                lastError = error.localizedDescription
            }
        }
    }

    func deleteThread(_ thread: ThreadRecord) {
        if activeThreadId == thread.id {
            activeThreadId = nil
        }
        Task {
            do {
                try await bridge.deleteSession(sessionId: thread.id)
                reload()
                if activeThreadId == nil {
                    activeThreadId = allProjects.first?.threads.first?.id
                }
            } catch {
                lastError = error.localizedDescription
            }
        }
    }

    func cleanEmptyThreads(in folderPath: String) {
        guard let project = snapshot.projects.first(where: { $0.id == folderPath }) else { return }
        let empties = project.threads.filter {
            $0.history.isEmpty && ($0.goal == nil || $0.goal?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == true)
        }
        guard !empties.isEmpty else { return }
        Task {
            for t in empties {
                try? await bridge.deleteSession(sessionId: t.id)
                if activeThreadId == t.id { activeThreadId = nil }
            }
            reload()
        }
    }

    func beginRename(_ thread: ThreadRecord) {
        renamingThread = thread
        renameDraft = thread.displayTitle
    }

    func commitRename() {
        guard let thread = renamingThread else { return }
        let newTitle = renameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        renamingThread = nil
        guard !newTitle.isEmpty else { return }
        Task {
            do {
                try await bridge.renameSession(sessionId: thread.id, title: newTitle)
                reload()
            } catch {
                lastError = error.localizedDescription
            }
        }
    }

    // MARK: - Messaging & Streaming

    func sendMessage(_ explicitText: String? = nil) {
        let raw = (explicitText ?? composerText).trimmingCharacters(in: .whitespacesAndNewlines)
        guard !raw.isEmpty, !isStreaming else { return }
        guard let thread = activeThread else { return }

        if explicitText == nil {
            composerText = ""
        }
        let files = attachedFiles.map(\.path)
        attachedFiles.removeAll()

        isStreaming = true
        streamingText = ""
        streamingSteps = []
        lastError = nil

        let sessionId = thread.id
        Task { [weak self] in
            guard let self else { return }
            do {
                try await self.bridge.sendTurn(sessionId: sessionId, text: raw, files: files) { [weak self] event in
                    Task { @MainActor in
                        guard let self else { return }
                        switch event {
                        case .delta(let chunk):
                            self.streamingText += chunk
                        case .thought(let text):
                            if let last = self.streamingSteps.last,
                               case .thought(let id, let prev) = last
                            {
                                self.streamingSteps[self.streamingSteps.count - 1] = .thought(id: id, text: prev + text)
                            } else {
                                self.streamingSteps.append(.thought(id: UUID().uuidString, text: text))
                            }
                        case .toolStart(let id, let title, _):
                            self.streamingSteps.append(.tool(id: id, title: title, ok: nil, detail: ""))
                        case .toolUpdate(let id, let summary):
                            if let idx = self.streamingSteps.lastIndex(where: { $0.id == id }),
                               case .tool(_, let title, let ok, _) = self.streamingSteps[idx]
                            {
                                self.streamingSteps[idx] = .tool(id: id, title: title, ok: ok, detail: summary)
                            }
                        case .toolEnd(let id, let ok):
                            if let idx = self.streamingSteps.lastIndex(where: { $0.id == id }),
                               case .tool(_, let title, _, let detail) = self.streamingSteps[idx]
                            {
                                self.streamingSteps[idx] = .tool(id: id, title: title, ok: ok, detail: detail)
                            }
                        case .finished:
                            self.isStreaming = false
                            self.streamingText = ""
                            self.streamingSteps = []
                            self.reload()
                        case .failed(let err):
                            self.isStreaming = false
                            self.lastError = err
                        }
                    }
                }
            } catch {
                self.isStreaming = false
                self.lastError = error.localizedDescription
            }
        }
    }

    func pickAttachments() {
        let panel = NSOpenPanel()
        panel.title = "Attach Files"
        panel.allowsMultipleSelection = true
        panel.canChooseDirectories = false
        if panel.runModal() == .OK {
            for url in panel.urls where !attachedFiles.contains(url) {
                attachedFiles.append(url)
            }
        }
    }

    // MARK: - DAG / Understanding Computations

    var effectiveGraphWorkspace: String? {
        graphAllWorkspaces ? nil : activeThread?.cwd
    }

    var viewsByConceptId: [String: ConceptView] {
        Understanding.views(
            concepts: snapshot.concepts,
            events: snapshot.events,
            workspace: effectiveGraphWorkspace
        )
    }

    var filteredConcepts: [Concept] {
        let views = viewsByConceptId
        let ws = effectiveGraphWorkspace

        return snapshot.concepts.filter { concept in
            if let ws, !concept.workspaces.contains(ws) {
                let hasLocalEvent = snapshot.events.contains { $0.concept == concept.id && $0.workspace == ws }
                if !hasLocalEvent { return false }
            }
            if let dom = selectedDomain, concept.domain != dom {
                return false
            }
            let view = views[concept.id] ?? ConceptView(state: .unknown)
            return activeStates.contains(view.visualBucket)
        }
    }

    var layout: DAGLayout {
        DAGLayouter.layout(
            concepts: filteredConcepts,
            prerequisites: snapshot.prerequisites,
            views: viewsByConceptId
        )
    }

    var selectedConcept: Concept? {
        guard let id = selectedConceptId else { return nil }
        return snapshot.concepts.first { $0.id == id }
    }

    var selectedView: ConceptView? {
        guard let id = selectedConceptId else { return nil }
        return viewsByConceptId[id]
    }

    func events(for conceptId: String) -> [KnowledgeEvent] {
        snapshot.events
            .filter { $0.concept == conceptId }
            .sorted { $0.id > $1.id }
    }

    func prerequisites(of conceptId: String) -> [Concept] {
        let ids = Set(snapshot.prerequisites.filter { $0.concept == conceptId }.map(\.needs))
        return snapshot.concepts.filter { ids.contains($0.id) }
    }

    func dependents(of conceptId: String) -> [Concept] {
        let ids = Set(snapshot.prerequisites.filter { $0.needs == conceptId }.map(\.concept))
        return snapshot.concepts.filter { ids.contains($0.id) }
    }

    func connectedIds(around focusId: String) -> Set<String> {
        var set: Set<String> = [focusId]
        for p in snapshot.prerequisites {
            if p.concept == focusId { set.insert(p.needs) }
            if p.needs == focusId { set.insert(p.concept) }
        }
        return set
    }

    func selectAndFocus(_ conceptId: String) {
        selectedConceptId = conceptId
        openRightTab(.graph)
        let nextToken = (focusNodeRequest?.token ?? 0) + 1
        focusNodeRequest = (id: conceptId, token: nextToken)
    }

    func requestFitToView() {
        fitRequestToken += 1
    }

    func zoomIn() {
        zoom = min(2.4, zoom * 1.18)
    }

    func zoomOut() {
        zoom = max(0.35, zoom / 1.18)
    }

    func toggleDemo() {
        if snapshot.isDemo, let url = watchedURL ?? PathfinderPaths.resolveDatabasePath(),
           FileManager.default.fileExists(atPath: url.path)
        {
            reload(from: url)
        } else {
            snapshot = KnowledgeStore.demoSnapshot()
            selectedDomain = nil
            selectedConceptId = nil
            statusMessage = "Demo"
            setupInitialSelection()
            requestFitToView()
        }
    }

    func reload() {
        guard let url = watchedURL ?? PathfinderPaths.resolveDatabasePath(),
              FileManager.default.fileExists(atPath: url.path)
        else { return }
        reload(from: url)
    }

    func openDatabasePanel() {
        let panel = NSOpenPanel()
        panel.title = "Open Pathfinder Database"
        panel.allowedContentTypes = [.database, .data]
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        if panel.runModal() == .OK, let url = panel.url {
            reload(from: url)
            startWatching(url: url)
        }
    }

    func shutdown() {
        stopWatching()
        let bridge = self.bridge
        Task.detached {
            await bridge.stop()
        }
    }

    private func reload(from url: URL) {
        do {
            let loaded = try store.loadSnapshot(from: url)
            snapshot = loaded
            statusMessage = nil
            if let sel = selectedConceptId, !loaded.concepts.contains(where: { $0.id == sel }) {
                selectedConceptId = nil
            }
        } catch {
            statusMessage = error.localizedDescription
        }
    }

    private func startWatching(url: URL) {
        stopWatching()
        watchedURL = url
        fileWatcher = makeWatcher(path: url.path)
        let walPath = url.path + "-wal"
        if FileManager.default.fileExists(atPath: walPath) {
            walWatcher = makeWatcher(path: walPath)
        }
    }

    private func makeWatcher(path: String) -> DispatchSourceFileSystemObject? {
        let fd = open(path, O_EVTONLY)
        guard fd >= 0 else { return nil }
        let source = DispatchSource.makeFileSystemObjectSource(
            fileDescriptor: fd,
            eventMask: [.write, .extend, .rename],
            queue: .main
        )
        source.setEventHandler { [weak self] in
            Task { @MainActor in
                self?.reload()
            }
        }
        source.setCancelHandler {
            close(fd)
        }
        source.resume()
        return source
    }

    private func stopWatching() {
        fileWatcher?.cancel()
        fileWatcher = nil
        walWatcher?.cancel()
        walWatcher = nil
    }
}
