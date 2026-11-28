import Foundation

public struct Concept: Identifiable, Hashable, Sendable {
    public let id: String
    public let label: String
    public let domain: String
    public let aliases: [String]
    public let createdBy: String
    public let workspaces: Set<String>

    public init(
        id: String,
        label: String,
        domain: String = "",
        aliases: [String] = [],
        createdBy: String = "map",
        workspaces: Set<String> = []
    ) {
        self.id = id
        self.label = label
        self.domain = domain
        self.aliases = aliases
        self.createdBy = createdBy
        self.workspaces = workspaces
    }
}

public struct Prerequisite: Hashable, Sendable {
    /// The dependent concept (`concept` needs `needs`).
    public let concept: String
    /// The prerequisite concept (`needs` feeds into `concept`).
    public let needs: String
    public let source: String

    public init(concept: String, needs: String, source: String = "map") {
        self.concept = concept
        self.needs = needs
        self.source = source
    }
}

public enum EventKind: String, Hashable, Sendable, CaseIterable {
    case claim = "claim"
    case touched = "touched"
    case misconceptionShown = "misconception_shown"
    case pass = "pass"
    case fail = "fail"
    case misconceptionResolved = "misconception_resolved"
    case delegated = "delegated"
    case reviewOk = "review_ok"
    case reviewMissed = "review_missed"
    case user = "user"
    case told = "told"
    case read = "read"
    case searched = "searched"
    case retracted = "retracted"
    case step = "step"
    case revisit = "revisit"

    public var displayName: String {
        switch self {
        case .claim: "Claimed"
        case .touched: "Note logged"
        case .misconceptionShown: "Misconception"
        case .pass: "Check passed"
        case .fail: "Check failed"
        case .misconceptionResolved: "Misconception resolved"
        case .delegated: "Delegated"
        case .reviewOk: "Review passed"
        case .reviewMissed: "Review missed"
        case .user: "User"
        case .told: "Told"
        case .read: "Read source"
        case .searched: "Searched"
        case .retracted: "Claim retracted"
        case .step: "Next step"
        case .revisit: "Revisit"
        }
    }
}

public struct KnowledgeEvent: Identifiable, Hashable, Sendable {
    public let id: Int64
    public let workspace: String
    public let sessionId: String
    public let concept: String
    public let kind: EventKind
    public let reference: String?
    public let detailJSON: String
    public let at: Int64

    public init(
        id: Int64,
        workspace: String,
        sessionId: String = "",
        concept: String,
        kind: EventKind,
        reference: String? = nil,
        detailJSON: String = "null",
        at: Int64
    ) {
        self.id = id
        self.workspace = workspace
        self.sessionId = sessionId
        self.concept = concept
        self.kind = kind
        self.reference = reference
        self.detailJSON = detailJSON
        self.at = at
    }

    public var isFlawedPass: Bool {
        guard let data = detailJSON.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let flawed = obj["flawed"] as? Bool
        else {
            return false
        }
        return flawed
    }

    public var noteSnippet: String? {
        guard let data = detailJSON.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else {
            return nil
        }
        if let note = obj["note"] as? String, !note.isEmpty {
            return note
        }
        if let kind = obj["kind"] as? String, !kind.isEmpty {
            return kind
        }
        return nil
    }
}

public enum ConceptState: Int, Comparable, Hashable, Sendable, CaseIterable {
    case unknown = 0
    case claimed = 1
    case delegated = 2
    case shaky = 3
    case shown = 4
    case solid = 5

    public static func < (lhs: ConceptState, rhs: ConceptState) -> Bool {
        lhs.rawValue < rhs.rawValue
    }

    public var label: String {
        switch self {
        case .unknown: "unknown"
        case .claimed: "claimed"
        case .delegated: "delegated"
        case .shaky: "shaky"
        case .shown: "shown"
        case .solid: "solid"
        }
    }

    public var hasEvidence: Bool {
        self == .shown || self == .solid
    }
}

public enum PriorState: Hashable, Sendable {
    case shownElsewhere(workspace: String)
    case solidElsewhere(workspace: String)

    public var workspace: String {
        switch self {
        case .shownElsewhere(let ws), .solidElsewhere(let ws): ws
        }
    }

    public var workspaceDisplayName: String {
        let name = URL(fileURLWithPath: workspace).lastPathComponent
        return name.isEmpty ? workspace : name
    }

    public var label: String {
        switch self {
        case .shownElsewhere: "shown elsewhere"
        case .solidElsewhere: "solid elsewhere"
        }
    }
}

public struct ConceptView: Hashable, Sendable {
    public let state: ConceptState
    public let prior: PriorState?
    public let passes: Int
    public let fails: Int
    public let lastEvidence: Int64?
    public let openMisconceptions: [String]
    public let eventIds: [Int64]
    public let now: Int64

    public init(
        state: ConceptState,
        prior: PriorState? = nil,
        passes: Int = 0,
        fails: Int = 0,
        lastEvidence: Int64? = nil,
        openMisconceptions: [String] = [],
        eventIds: [Int64] = [],
        now: Int64 = 0
    ) {
        self.state = state
        self.prior = prior
        self.passes = passes
        self.fails = fails
        self.lastEvidence = lastEvidence
        self.openMisconceptions = openMisconceptions
        self.eventIds = eventIds
        self.now = now
    }

    /// Effective visual bucket for coloring and filtering.
    public var visualBucket: VisualState {
        if !openMisconceptions.isEmpty {
            return .misconception
        }
        switch state {
        case .solid: return .solid
        case .shown: return .shown
        case .shaky: return .shaky
        case .claimed: return .claimed
        case .delegated: return .delegated
        case .unknown:
            if prior != nil {
                return .prior
            }
            return .unknown
        }
    }
}

public enum VisualState: String, Hashable, Sendable, CaseIterable {
    case solid
    case shown
    case prior
    case shaky
    case misconception
    case claimed
    case delegated
    case unknown

    public var title: String {
        switch self {
        case .solid: "Solid"
        case .shown: "Shown"
        case .prior: "Prior"
        case .shaky: "Shaky"
        case .misconception: "Misconception"
        case .claimed: "Claimed"
        case .delegated: "Delegated"
        case .unknown: "Unknown"
        }
    }

    public var symbol: String {
        switch self {
        case .solid: "✓"
        case .shown: "◐"
        case .prior: "◇"
        case .shaky: "△"
        case .misconception: "!"
        case .claimed: "○"
        case .delegated: "→"
        case .unknown: "·"
        }
    }
}

public struct Misconception: Identifiable, Hashable, Sendable {
    public let id: String
    public let concept: String
    public let statement: String
    public let source: String

    public init(id: String, concept: String, statement: String, source: String) {
        self.id = id
        self.concept = concept
        self.statement = statement
        self.source = source
    }
}

public struct KnowledgeSnapshot: Sendable {
    public let dbPath: String?
    public let isDemo: Bool
    public let concepts: [Concept]
    public let prerequisites: [Prerequisite]
    public let events: [KnowledgeEvent]
    public let misconceptions: [String: Misconception]
    public let workspaces: [String]
    public let domains: [String]
    public let projects: [ProjectGroup]
    public let loadedAt: Date

    public init(
        dbPath: String?,
        isDemo: Bool,
        concepts: [Concept],
        prerequisites: [Prerequisite],
        events: [KnowledgeEvent],
        misconceptions: [String: Misconception],
        workspaces: [String],
        domains: [String],
        projects: [ProjectGroup] = [],
        loadedAt: Date = Date()
    ) {
        self.dbPath = dbPath
        self.isDemo = isDemo
        self.concepts = concepts
        self.prerequisites = prerequisites
        self.events = events
        self.misconceptions = misconceptions
        self.workspaces = workspaces
        self.domains = domains
        self.projects = projects
        self.loadedAt = loadedAt
    }

    public static func workspaceDisplayName(_ path: String) -> String {
        let name = URL(fileURLWithPath: path).lastPathComponent
        return name.isEmpty ? path : name
    }
}
