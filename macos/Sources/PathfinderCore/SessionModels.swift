import Foundation

public struct ProjectGroup: Identifiable, Hashable, Sendable {
    /// Canonical folder path (`cwd`).
    public let id: String
    public let name: String
    public let threads: [ThreadRecord]

    public init(path: String, threads: [ThreadRecord]) {
        self.id = path
        let last = URL(fileURLWithPath: path).lastPathComponent
        self.name = last.isEmpty ? path : last
        self.threads = threads
    }
}

public struct ThreadRecord: Identifiable, Hashable, Sendable {
    public let id: String
    public let cwd: String
    public let goal: String?
    public let updatedAt: String
    public let mode: String
    public let activePartId: String?
    public let parts: [PartItem]
    public let history: [TurnItem]
    public let hasPendingCommitment: Bool
    public let pendingCommitmentPrompt: String?
    public let hasPendingChange: Bool
    public let pendingChangeBrief: String?
    public let hasPendingCandidate: Bool
    public let modelMain: String?
    public let modelFast: String?

    public var displayTitle: String {
        if let g = goal?.trimmingCharacters(in: .whitespacesAndNewlines), !g.isEmpty {
            return g
        }
        if let firstUser = history.first(where: { $0.role == "user" }) {
            let trimmed = firstUser.content.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                return String(trimmed.prefix(64))
            }
        }
        return "New thread"
    }

    public var activePart: PartItem? {
        guard let aid = activePartId else { return nil }
        return parts.first { $0.id == aid }
    }
}

public struct PartItem: Identifiable, Hashable, Sendable {
    public let id: String
    public let title: String
    public let note: String
    public let status: String
    public let dependsOn: [String]
    public let concepts: [String]

    public var statusSymbol: String {
        switch status {
        case "understood", "done": "✓"
        case "in_review": "⧗"
        case "known": "~"
        case "delegated": "⇢"
        default: "○"
        }
    }
}

public struct TurnItem: Identifiable, Hashable, Sendable {
    public let id: String
    public let role: String
    public let content: String
    public let steps: [TurnStep]

    public init(id: String, role: String, content: String, steps: [TurnStep] = []) {
        self.id = id
        self.role = role
        self.content = content
        self.steps = steps
    }
}

public enum TurnStep: Identifiable, Hashable, Sendable {
    case thought(id: String, text: String)
    case tool(id: String, title: String, ok: Bool?, detail: String)

    public var id: String {
        switch self {
        case .thought(let id, _): id
        case .tool(let id, _, _, _): id
        }
    }
}

/// A clickable source citation parsed from a thread message or tool call.
public struct SourceRef: Identifiable, Hashable, Sendable {
    public let id: String
    /// Display label, e.g. `FUB_Folien1.pdf p.19 l.22` or `src/runtime.rs:42`.
    public let display: String
    /// Relative or absolute file path as written in the citation.
    public let rawPath: String
    /// Resolved local file URL on disk (if found).
    public let fileURL: URL?
    /// 1-based PDF page number if specified.
    public let page: Int?
    /// 1-based start line if specified.
    public let startLine: Int?
    /// 1-based end line if specified.
    public let endLine: Int?

    public var isPDF: Bool {
        rawPath.lowercased().hasSuffix(".pdf")
    }

    public init(
        id: String,
        display: String,
        rawPath: String,
        fileURL: URL?,
        page: Int?,
        startLine: Int?,
        endLine: Int?
    ) {
        self.id = id
        self.display = display
        self.rawPath = rawPath
        self.fileURL = fileURL
        self.page = page
        self.startLine = startLine
        self.endLine = endLine
    }
}
