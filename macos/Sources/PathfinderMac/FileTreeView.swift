import AppKit
import Foundation
import PathfinderCore
import SwiftUI

struct FileTreeNode: Identifiable, Hashable, Sendable {
    let id: String
    let name: String
    let url: URL
    let isDirectory: Bool
    let children: [FileTreeNode]?
}

/// Native macOS file tree using stock `List` + `OutlineGroup`.
struct FileTreeView: View {
    let rootPath: String?
    let selectedPath: String?
    let onSelectFile: (URL) -> Void

    @State private var filterText: String = ""
    @State private var rootNodes: [FileTreeNode] = []
    @State private var selectedNodeId: String?

    var body: some View {
        VStack(spacing: 0) {
            TextField("Filter files…", text: $filterText)
                .textFieldStyle(.roundedBorder)
                .controlSize(.small)
                .padding(.horizontal, 10)
                .padding(.vertical, 6)

            Divider()

            let displayed = filteredNodes(rootNodes, query: filterText.trimmingCharacters(in: .whitespacesAndNewlines))
            if displayed.isEmpty {
                ContentUnavailableView(
                    filterText.isEmpty ? "Empty Folder" : "No Matching Files",
                    systemImage: "folder"
                )
            } else {
                List(selection: $selectedNodeId) {
                    OutlineGroup(displayed, children: \.children) { node in
                        Label(node.name, systemImage: iconName(for: node))
                            .lineLimit(1)
                            .tag(node.id)
                            .contextMenu {
                                if !node.isDirectory {
                                    Button("Open in Default App") {
                                        NSWorkspace.shared.open(node.url)
                                    }
                                }
                                Button("Reveal in Finder") {
                                    NSWorkspace.shared.activateFileViewerSelecting([node.url])
                                }
                            }
                    }
                }
                .listStyle(.sidebar)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onAppear {
            selectedNodeId = selectedPath
            reloadTree()
        }
        .onChange(of: rootPath) { _, _ in
            reloadTree()
        }
        .onChange(of: selectedPath) { _, newVal in
            selectedNodeId = newVal
        }
        .onChange(of: selectedNodeId) { _, newId in
            guard let newId, let node = findNode(id: newId, in: rootNodes), !node.isDirectory else {
                return
            }
            if node.url.path != selectedPath {
                onSelectFile(node.url)
            }
        }
    }

    private func findNode(id: String, in nodes: [FileTreeNode]) -> FileTreeNode? {
        for node in nodes {
            if node.id == id { return node }
            if let children = node.children, let found = findNode(id: id, in: children) {
                return found
            }
        }
        return nil
    }

    private func reloadTree() {
        guard let path = rootPath, !path.isEmpty else {
            rootNodes = []
            return
        }
        Task.detached(priority: .userInitiated) {
            let nodes = Self.scanDirectory(url: URL(fileURLWithPath: path), depth: 0, maxDepth: 4)
            await MainActor.run {
                rootNodes = nodes
            }
        }
    }

    private func filteredNodes(_ nodes: [FileTreeNode], query: String) -> [FileTreeNode] {
        guard !query.isEmpty else { return nodes }
        let q = query.lowercased()
        var out: [FileTreeNode] = []
        for node in nodes {
            if node.isDirectory {
                let kids = filteredNodes(node.children ?? [], query: query)
                if !kids.isEmpty || node.name.lowercased().contains(q) {
                    out.append(FileTreeNode(id: node.id, name: node.name, url: node.url, isDirectory: true, children: kids))
                }
            } else if node.name.lowercased().contains(q) {
                out.append(node)
            }
        }
        return out
    }

    private func iconName(for node: FileTreeNode) -> String {
        if node.isDirectory { return "folder" }
        switch node.url.pathExtension.lowercased() {
        case "pdf": return "doc.richtext"
        case "swift", "rs", "py", "ts", "tsx", "js", "c", "cpp", "go", "sh": return "chevron.left.forwardslash.chevron.right"
        case "md", "txt", "tex", "typ": return "doc.text"
        case "png", "jpg", "jpeg", "gif", "webp": return "photo"
        case "json", "toml", "yaml", "yml": return "curlybraces"
        default: return "doc"
        }
    }

    nonisolated private static let ignoredNames: Set<String> = [
        ".git", ".build", ".swiftpm", "target", "node_modules", ".DS_Store", "__pycache__", "DerivedData",
    ]

    nonisolated private static func scanDirectory(url: URL, depth: Int, maxDepth: Int) -> [FileTreeNode] {
        guard depth <= maxDepth else { return [] }
        let fm = FileManager.default
        guard let entries = try? fm.contentsOfDirectory(
            at: url,
            includingPropertiesForKeys: [.isDirectoryKey],
            options: [.skipsHiddenFiles]
        ) else {
            return []
        }

        var dirs: [FileTreeNode] = []
        var files: [FileTreeNode] = []

        for item in entries {
            let name = item.lastPathComponent
            if ignoredNames.contains(name) { continue }
            let isDir = (try? item.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) ?? false
            if isDir {
                let kids = depth < maxDepth ? scanDirectory(url: item, depth: depth + 1, maxDepth: maxDepth) : []
                dirs.append(FileTreeNode(id: item.path, name: name, url: item, isDirectory: true, children: kids))
            } else {
                files.append(FileTreeNode(id: item.path, name: name, url: item, isDirectory: false, children: nil))
            }
        }

        dirs.sort { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        files.sort { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        return dirs + files
    }
}
