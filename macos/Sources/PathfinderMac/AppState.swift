import AppKit
import Foundation
import Observation
import PathfinderCore
import SwiftUI

enum RightTabContent: Hashable {
    case newTab
    case browser(URL?)
    case file(SourceRef?, showTree: Bool = false)
    case graph
    case plan
}

struct RightTabItem: Identifiable, Hashable {
    let id: String
    var content: RightTabContent

    init(id: String = UUID().uuidString, content: RightTabContent) {
        self.id = id
        self.content = content
    }

    var title: String {
        switch content {
        case .newTab:
            return "New Tab"
        case .browser(let url):
            if let host = url?.host, !host.isEmpty {
                return host.replacingOccurrences(of: "www.", with: "")
            }
            return "Browser"
        case .file(let ref, _):
            if let ref {
                return URL(fileURLWithPath: ref.rawPath).lastPathComponent
            }
            return "Files"
        case .graph:
            return "Knowledge Graph"
        case .plan:
            return "Plan"
        }
    }

    var systemImage: String {
        switch content {
        case .newTab: "square.grid.2x2"
        case .browser: "globe"
        case .file(let ref, _):
            if let ref {
                ref.isPDF ? "doc.richtext" : "doc.text"
            } else {
                "folder"
            }
        case .graph: "point.3.connected.trianglepath.dotted"
        case .plan: "list.bullet.rectangle"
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
    var modelSettings = ModelListResponse()
    var isStreaming: Bool = false
    var streamingThreadId: String?
    var pendingUserMessage: String?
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
                refreshModels(for: firstThread.id)
            }
        } else {
            refreshModels(for: nil)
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
        switch tab.content {
        case .newTab:
            return "newtab:\(tab.id)"
        case .browser(let url):
            return "browser:\(tab.id)|\(url?.absoluteString ?? "")"
        case .graph:
            return "graph:\(tab.id)"
        case .plan:
            return "plan:\(tab.id)"
        case .file(let ref, let showTree):
            let treeFlag = showTree ? "1" : "0"
            if let ref {
                let storedPath = ref.fileURL?.path ?? ref.rawPath
                return "file:\(tab.id)|\(treeFlag)|\(storedPath)|\(ref.page.map(String.init) ?? "")|\(ref.startLine.map(String.init) ?? "")|\(ref.endLine.map(String.init) ?? "")"
            }
            return "file:\(tab.id)|\(treeFlag)|"
        }
    }

    private func decodeTab(_ raw: String, cwd: String) -> RightTabItem? {
        if raw == "files" { return RightTabItem(content: .file(nil, showTree: true)) }
        if raw == "graph" { return RightTabItem(content: .graph) }
        if raw == "plan" { return RightTabItem(content: .plan) }
        if raw.hasPrefix("newtab:") {
            let id = String(raw.dropFirst("newtab:".count))
            return RightTabItem(id: id.isEmpty ? UUID().uuidString : id, content: .newTab)
        }
        if raw.hasPrefix("graph:") {
            let id = String(raw.dropFirst("graph:".count))
            return RightTabItem(id: id.isEmpty ? UUID().uuidString : id, content: .graph)
        }
        if raw.hasPrefix("plan:") {
            let id = String(raw.dropFirst("plan:".count))
            return RightTabItem(id: id.isEmpty ? UUID().uuidString : id, content: .plan)
        }
        if raw.hasPrefix("browser:") {
            let rest = String(raw.dropFirst("browser:".count))
            if let bar = rest.firstIndex(of: "|") {
                let id = String(rest[..<bar])
                let urlStr = String(rest[rest.index(after: bar)...])
                return RightTabItem(
                    id: id.isEmpty ? UUID().uuidString : id,
                    content: .browser(urlStr.isEmpty ? nil : URL(string: urlStr))
                )
            }
            return RightTabItem(content: .browser(rest.isEmpty ? nil : URL(string: rest)))
        }
        if raw.hasPrefix("file:") {
            let rest = String(raw.dropFirst("file:".count))
            let parts = rest.split(separator: "|", omittingEmptySubsequences: false).map(String.init)
            let id = parts.first.flatMap { $0.isEmpty ? nil : $0 } ?? UUID().uuidString
            let showTree = parts.count > 1 ? (parts[1] == "1") : false
            let path = parts.count > 2 ? parts[2] : ""
            if path.isEmpty {
                return RightTabItem(id: id, content: .file(nil, showTree: showTree))
            }
            let page = parts.count > 3 ? Int(parts[3]) : nil
            let sLine = parts.count > 4 ? Int(parts[4]) : nil
            let eLine = parts.count > 5 ? Int(parts[5]) : nil
            let ref = resolveSourceRef(path: path, cwd: cwd, page: page, startLine: sLine, endLine: eLine)
            return RightTabItem(id: id, content: .file(ref, showTree: showTree))
        }
        if raw.hasPrefix("source:") {
            let rest = String(raw.dropFirst("source:".count))
            let parts = rest.split(separator: "|", omittingEmptySubsequences: false).map(String.init)
            guard let path = parts.first, !path.isEmpty else { return nil }
            let page = parts.count > 1 ? Int(parts[1]) : nil
            let sLine = parts.count > 2 ? Int(parts[2]) : nil
            let eLine = parts.count > 3 ? Int(parts[3]) : nil
            let ref = resolveSourceRef(path: path, cwd: cwd, page: page, startLine: sLine, endLine: eLine)
            return RightTabItem(content: .file(ref, showTree: false))
        }
        return nil
    }

    private func resolveSourceRef(path: String, cwd: String, page: Int?, startLine: Int?, endLine: Int?) -> SourceRef {
        let url: URL? = if FileManager.default.fileExists(atPath: path) {
            URL(fileURLWithPath: path)
        } else if !cwd.isEmpty {
            CitationParser.resolveFile(rawPath: path, cwd: cwd)
        } else {
            nil
        }
        return SourceRef(
            id: path,
            display: URL(fileURLWithPath: path).lastPathComponent,
            rawPath: path,
            fileURL: url,
            page: page,
            startLine: startLine,
            endLine: endLine
        )
    }

    // MARK: - Right Pane Tab Management

    var activeRightTab: RightTabItem? {
        guard let id = activeRightTabId else { return nil }
        return openRightTabs.first { $0.id == id }
    }

    func newRightTab() {
        let tab = RightTabItem(content: .newTab)
        openRightTabs.append(tab)
        activeRightTabId = tab.id
        isRightPaneVisible = true
    }

    func setTabContent(id: String, _ content: RightTabContent) {
        guard let idx = openRightTabs.firstIndex(where: { $0.id == id }) else { return }
        openRightTabs[idx].content = content
        if case .graph = content {
            requestFitToView()
        }
    }

    func toggleFileTree(forTab id: String) {
        guard let idx = openRightTabs.firstIndex(where: { $0.id == id }) else { return }
        if case .file(let ref, let showTree) = openRightTabs[idx].content {
            openRightTabs[idx].content = .file(ref, showTree: !showTree)
        }
    }

    func openRightTab(_ content: RightTabContent) {
        // If the currently active tab is a blank New Tab, convert it in-place
        if let activeId = activeRightTabId,
           let idx = openRightTabs.firstIndex(where: { $0.id == activeId }),
           case .newTab = openRightTabs[idx].content
        {
            openRightTabs[idx].content = content
            isRightPaneVisible = true
            if case .graph = content {
                requestFitToView()
            }
            return
        }

        // Reuse existing tab if it already shows the exact same source file, graph, or plan
        switch content {
        case .file(let ref?, _):
            if let idx = openRightTabs.firstIndex(where: {
                if case .file(let existing?, _) = $0.content {
                    return existing.rawPath == ref.rawPath
                }
                return false
            }) {
                let keepTree: Bool = if case .file(_, let showTree) = openRightTabs[idx].content {
                    showTree
                } else {
                    false
                }
                openRightTabs[idx].content = .file(ref, showTree: keepTree)
                activeRightTabId = openRightTabs[idx].id
                isRightPaneVisible = true
                return
            }
        case .graph:
            if let existing = openRightTabs.first(where: {
                if case .graph = $0.content { return true }
                return false
            }) {
                activeRightTabId = existing.id
                isRightPaneVisible = true
                requestFitToView()
                return
            }
        case .plan:
            if let existing = openRightTabs.first(where: {
                if case .plan = $0.content { return true }
                return false
            }) {
                activeRightTabId = existing.id
                isRightPaneVisible = true
                return
            }
        case .browser(let url?):
            if let existing = openRightTabs.first(where: {
                if case .browser(let existingURL) = $0.content { return existingURL == url }
                return false
            }) {
                activeRightTabId = existing.id
                isRightPaneVisible = true
                return
            }
        case .newTab, .browser(nil), .file(nil, _):
            break
        }

        let tab = RightTabItem(content: content)
        openRightTabs.append(tab)
        activeRightTabId = tab.id
        isRightPaneVisible = true
        if case .graph = content {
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
        openRightTab(.browser(url))
    }

    func updateBrowserTabURL(id: String, url: URL) {
        guard let idx = openRightTabs.firstIndex(where: { $0.id == id }) else { return }
        if case .browser(let current) = openRightTabs[idx].content, current == url {
            return
        }
        openRightTabs[idx].content = .browser(url)
    }

    func openSourceRef(_ ref: SourceRef) {
        activeFileSource = ref
        openRightTab(.file(ref, showTree: false))
    }

    func openFileInTab(_ url: URL, tabId: String) {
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
        if let idx = openRightTabs.firstIndex(where: { $0.id == tabId }) {
            let keepTree: Bool = if case .file(_, let showTree) = openRightTabs[idx].content {
                showTree
            } else {
                true
            }
            openRightTabs[idx].content = .file(ref, showTree: keepTree)
        }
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
        refreshModels(for: thread.id)
        if case .graph = activeRightTab?.content {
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

    func cancelStreaming() {
        guard isStreaming else { return }
        isStreaming = false
        streamingThreadId = nil
        pendingUserMessage = nil
        streamingText = ""
        streamingSteps = []
        Task {
            await bridge.stop()
        }
    }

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
        streamingThreadId = thread.id
        pendingUserMessage = raw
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
                            self.streamingThreadId = nil
                            self.pendingUserMessage = nil
                            self.streamingText = ""
                            self.streamingSteps = []
                            self.reload()
                        case .failed(let err):
                            self.isStreaming = false
                            self.streamingThreadId = nil
                            self.pendingUserMessage = nil
                            self.streamingText = ""
                            self.streamingSteps = []
                            if err != "Cancelled" {
                                self.lastError = err
                            }
                        }
                    }
                }
            } catch {
                self.isStreaming = false
                self.streamingThreadId = nil
                self.pendingUserMessage = nil
                self.lastError = error.localizedDescription
            }
        }
    }

    func labelForModel(_ id: String?) -> String {
        guard let id, !id.isEmpty else { return "Default" }
        return modelSettings.models.first(where: { $0.id == id })?.label ?? id
    }

    var composerModelSummary: String {
        let s2 = labelForModel(modelSettings.system2 ?? activeThread?.modelMain)
        let s1 = labelForModel(modelSettings.system1 ?? activeThread?.modelFast)
        if s1 != "Default" && s1 != s2 {
            return "\(s2) · \(s1)"
        }
        return s2
    }

    func refreshModels(for sessionId: String?) {
        Task { [weak self] in
            guard let self else { return }
            if let res = try? await self.bridge.listModels(sessionId: sessionId) {
                self.modelSettings = res
            }
        }
    }

    func setModelOption(_ option: String, value: String) {
        switch option {
        case "system2": modelSettings.system2 = value
        case "system1": modelSettings.system1 = value
        case "effort": modelSettings.effort = value
        case "fast_effort": modelSettings.fastEffort = value
        case "decision_model":
            modelSettings.decisionModel = value
            modelSettings.decisionsOn = true
        default: break
        }
        guard let sessionId = activeThread?.id else { return }
        Task { [weak self] in
            guard let self else { return }
            do {
                try await self.bridge.setOption(sessionId: sessionId, option: option, value: value)
                self.reload()
            } catch {
                self.lastError = error.localizedDescription
            }
        }
    }

    func setDecisionsEnabled(_ on: Bool) {
        modelSettings.decisionsOn = on
        guard let sessionId = activeThread?.id else { return }
        Task { [weak self] in
            guard let self else { return }
            do {
                try await self.bridge.setBoolOption(sessionId: sessionId, option: "decisions", flag: on)
                self.reload()
            } catch {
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
