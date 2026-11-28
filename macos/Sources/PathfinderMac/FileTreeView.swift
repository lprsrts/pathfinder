import AppKit
import SwiftUI

struct FileTreeNode: Identifiable, Hashable, Sendable {
    let id: String
    let name: String
    let url: URL
    let isDirectory: Bool
    let children: [FileTreeNode]
}

struct FileTreeView: View {
    let rootPath: String?
    let selectedPath: String?
    let onSelectFile: (URL) -> Void

    @Environment(\.colorScheme) private var colorScheme
    @State private var nodes: [FileTreeNode] = []
    @State private var filterText: String = ""
    @State private var expandedDirs: Set<String> = []
    @State private var isLoading: Bool = false

    private nonisolated static let ignoredNames: Set<String> = [
        ".git",
        "target",
        ".build",
        "node_modules",
        ".DS_Store",
        ".swiftpm",
        "DerivedData",
        "__pycache__",
        ".venv",
    ]

    var body: some View {
        VStack(spacing: 0) {
            // Search box header
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 11))
                    .foregroundStyle(.tertiary)

                TextField("Filter…", text: $filterText)
                    .textFieldStyle(.plain)
                    .font(.system(size: 12))

                if !filterText.isEmpty {
                    Button {
                        filterText = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(.tertiary)
                    }
                    .buttonStyle(.plain)
                }

                Button {
                    reloadTree()
                } label: {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 10.5, weight: .medium))
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
                .help("Refresh file tree")
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 6)
            .background(Theme.elevatedSurface(scheme: colorScheme), in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Theme.hairline))
            .padding(.horizontal, 10)
            .padding(.vertical, 8)

            Rectangle()
                .fill(Theme.hairline)
                .frame(height: 1)

            if let rootPath {
                let filtered = filteredNodes
                if isLoading && nodes.isEmpty {
                    VStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text("Scanning files…")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else if filtered.isEmpty {
                    VStack(spacing: 6) {
                        Image(systemName: filterText.isEmpty ? "folder" : "magnifyingglass")
                            .font(.system(size: 20, weight: .light))
                            .foregroundStyle(.tertiary)
                        Text(filterText.isEmpty ? "Empty folder" : "No matching files")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 1) {
                            ForEach(filtered) { node in
                                FileTreeRow(
                                    node: node,
                                    depth: 0,
                                    selectedPath: selectedPath,
                                    expandedDirs: $expandedDirs,
                                    forceExpand: !filterText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                                    onSelectFile: onSelectFile
                                )
                            }
                        }
                        .padding(.vertical, 6)
                        .padding(.horizontal, 6)
                    }
                }

                // Subtle root folder footer
                Rectangle()
                    .fill(Theme.hairline)
                    .frame(height: 1)
                HStack(spacing: 5) {
                    Image(systemName: "folder")
                        .font(.system(size: 10))
                        .foregroundStyle(.tertiary)
                    Text(URL(fileURLWithPath: rootPath).lastPathComponent)
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    Spacer()
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
            } else {
                VStack(spacing: 6) {
                    Image(systemName: "folder.badge.questionmark")
                        .font(.system(size: 20, weight: .light))
                        .foregroundStyle(.tertiary)
                    Text("No project folder selected")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .background(Theme.paneBackground(scheme: colorScheme))
        .onAppear {
            reloadTree()
        }
        .onChange(of: rootPath) { _, _ in
            expandedDirs.removeAll()
            reloadTree()
        }
    }

    private var filteredNodes: [FileTreeNode] {
        let q = filterText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return nodes }
        return Self.filter(nodes: nodes, query: q)
    }

    private func reloadTree() {
        guard let rootPath else {
            nodes = []
            return
        }
        isLoading = true
        let rootURL = URL(fileURLWithPath: rootPath)
        Task.detached(priority: .userInitiated) {
            var budget = 2500
            let scanned = Self.scanDirectory(url: rootURL, depth: 0, maxDepth: 7, budget: &budget)
            await MainActor.run {
                self.nodes = scanned
                self.isLoading = false
            }
        }
    }

    private nonisolated static func scanDirectory(
        url: URL,
        depth: Int,
        maxDepth: Int,
        budget: inout Int
    ) -> [FileTreeNode] {
        guard depth <= maxDepth, budget > 0 else { return [] }
        let fm = FileManager.default
        guard let entries = try? fm.contentsOfDirectory(
            at: url,
            includingPropertiesForKeys: [.isDirectoryKey, .isSymbolicLinkKey],
            options: []
        ) else {
            return []
        }

        var result: [FileTreeNode] = []
        for entry in entries {
            guard budget > 0 else { break }
            let name = entry.lastPathComponent
            if ignoredNames.contains(name) { continue }

            let values = try? entry.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey])
            let isSymlink = values?.isSymbolicLink ?? false
            let isDir = (values?.isDirectory ?? false) && !isSymlink

            budget -= 1
            let children: [FileTreeNode] = isDir && depth < maxDepth
                ? scanDirectory(url: entry, depth: depth + 1, maxDepth: maxDepth, budget: &budget)
                : []

            result.append(
                FileTreeNode(
                    id: entry.path,
                    name: name,
                    url: entry,
                    isDirectory: isDir,
                    children: children
                )
            )
        }

        return result.sorted { lhs, rhs in
            if lhs.isDirectory != rhs.isDirectory {
                return lhs.isDirectory && !rhs.isDirectory
            }
            return lhs.name.localizedCaseInsensitiveCompare(rhs.name) == .orderedAscending
        }
    }

    private static func filter(nodes: [FileTreeNode], query: String) -> [FileTreeNode] {
        var out: [FileTreeNode] = []
        for node in nodes {
            if node.isDirectory {
                let matchingChildren = filter(nodes: node.children, query: query)
                if node.name.lowercased().contains(query) || !matchingChildren.isEmpty {
                    out.append(
                        FileTreeNode(
                            id: node.id,
                            name: node.name,
                            url: node.url,
                            isDirectory: true,
                            children: matchingChildren.isEmpty ? node.children : matchingChildren
                        )
                    )
                }
            } else if node.name.lowercased().contains(query) {
                out.append(node)
            }
        }
        return out
    }
}

private struct FileTreeRow: View {
    let node: FileTreeNode
    let depth: Int
    let selectedPath: String?
    @Binding var expandedDirs: Set<String>
    let forceExpand: Bool
    let onSelectFile: (URL) -> Void

    @Environment(\.colorScheme) private var colorScheme
    @State private var isHovered: Bool = false

    private var isExpanded: Bool {
        forceExpand || expandedDirs.contains(node.id)
    }

    private var isSelected: Bool {
        !node.isDirectory && selectedPath == node.id
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 1) {
            Button {
                if node.isDirectory {
                    if expandedDirs.contains(node.id) {
                        expandedDirs.remove(node.id)
                    } else {
                        expandedDirs.insert(node.id)
                    }
                } else {
                    onSelectFile(node.url)
                }
            } label: {
                HStack(spacing: 5) {
                    if node.isDirectory {
                        Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                            .font(.system(size: 8.5, weight: .semibold))
                            .foregroundStyle(.tertiary)
                            .frame(width: 10)
                    } else {
                        Spacer()
                            .frame(width: 10)
                    }

                    Image(systemName: iconName(for: node))
                        .font(.system(size: 11.5))
                        .foregroundStyle(iconColor(for: node))
                        .frame(width: 14)

                    Text(node.name)
                        .font(.system(size: 12, weight: isSelected ? .medium : .regular))
                        .foregroundStyle(isSelected ? Color.primary : Color.primary.opacity(0.88))
                        .lineLimit(1)
                        .truncationMode(.middle)

                    Spacer(minLength: 4)
                }
                .padding(.leading, CGFloat(depth) * 12 + 6)
                .padding(.trailing, 8)
                .padding(.vertical, 4)
                .background(
                    rowBackground,
                    in: RoundedRectangle(cornerRadius: 6)
                )
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .onHover { isHovered = $0 }
            .contextMenu {
                if !node.isDirectory {
                    Button("Open") {
                        onSelectFile(node.url)
                    }
                }
                Button("Reveal in Finder") {
                    NSWorkspace.shared.activateFileViewerSelecting([node.url])
                }
            }

            if node.isDirectory && isExpanded {
                ForEach(node.children) { child in
                    FileTreeRow(
                        node: child,
                        depth: depth + 1,
                        selectedPath: selectedPath,
                        expandedDirs: $expandedDirs,
                        forceExpand: forceExpand,
                        onSelectFile: onSelectFile
                    )
                }
            }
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

    private func iconName(for node: FileTreeNode) -> String {
        if node.isDirectory {
            return isExpanded ? "folder.fill" : "folder"
        }
        switch node.url.pathExtension.lowercased() {
        case "pdf":
            return "doc.richtext"
        case "swift", "rs", "py", "ts", "tsx", "js", "jsx", "c", "cpp", "cc", "h", "hpp", "go", "java", "kt", "rb", "sh", "zsh":
            return "chevron.left.forwardslash.chevron.right"
        case "md", "markdown", "txt", "rst", "tex":
            return "doc.plaintext"
        case "json", "yaml", "yml", "toml", "xml", "plist":
            return "curlybraces"
        case "png", "jpg", "jpeg", "gif", "svg", "webp", "heic":
            return "photo"
        default:
            return "doc"
        }
    }

    private func iconColor(for node: FileTreeNode) -> Color {
        if node.isDirectory {
            return .secondary
        }
        switch node.url.pathExtension.lowercased() {
        case "pdf":
            return Color.red.opacity(0.75)
        case "swift":
            return Color.orange.opacity(0.8)
        case "rs":
            return Color.orange.opacity(0.7)
        case "md", "markdown":
            return Color.accentColor.opacity(0.8)
        default:
            return .secondary
        }
    }
}
