import Foundation

/// Swift port of Pathfinder's A5 understanding rules (`app/src/understanding.rs`):
/// pure functions over the append-only event log.
public enum Understanding {
    /// A `solid` concept with no pass or `review_ok` for 30 days cools to `shown` (A5).
    public static let ageSecs: Int64 = 30 * 24 * 3600

    public static func now() -> Int64 {
        Int64(Date().timeIntervalSince1970)
    }

    private static func retractedClaims(_ events: [KnowledgeEvent]) -> Set<Int64> {
        var ids = Set<Int64>()
        for e in events where e.kind == .retracted {
            if let r = e.reference, let id = Int64(r) {
                ids.insert(id)
            }
        }
        return ids
    }

    /// Computes global state (ignoring workspace boundary) for "All Workspaces" view.
    public static func conceptViewGlobal(
        events: [KnowledgeEvent],
        now: Int64 = Understanding.now()
    ) -> ConceptView {
        let sorted = events.sorted { $0.id < $1.id }
        var state: ConceptState = .unknown
        var open: [String] = []
        var passes = 0
        var fails = 0
        var flawedPasses = 0
        var lastEvidence: Int64?
        var ids: [Int64] = []
        let withdrawn = retractedClaims(sorted)

        for e in sorted {
            if e.kind == .claim && withdrawn.contains(e.id) {
                continue
            }
            let before = state
            switch e.kind {
            case .claim where state == .unknown:
                state = .claimed
            case .delegated where state == .unknown:
                state = .delegated
            case .misconceptionShown:
                if let m = e.reference, !open.contains(m) {
                    open.append(m)
                }
            case .misconceptionResolved:
                if let m = e.reference {
                    open.removeAll { $0 == m }
                }
            case .pass:
                passes += 1
                if e.isFlawedPass {
                    flawedPasses += 1
                }
                lastEvidence = e.at
                if state == .shaky && !open.isEmpty {
                    // stays shaky until misconception resolves
                } else if passes >= 2 && flawedPasses >= 1 && open.isEmpty && state != .shaky {
                    state = .solid
                } else {
                    state = .shown
                }
            case .fail:
                fails += 1
                state = .shaky
            case .reviewOk:
                passes += 1
                lastEvidence = e.at
                if state != .solid {
                    state = .shown
                }
            case .reviewMissed:
                fails += 1
                state = .shaky
            default:
                break
            }
            if state != before || e.kind == .pass || e.kind == .fail
                || e.kind == .reviewOk || e.kind == .reviewMissed
                || e.kind == .misconceptionShown || e.kind == .misconceptionResolved
            {
                ids.append(e.id)
            }
        }

        if state == .solid, let last = lastEvidence, now - last > ageSecs {
            state = .shown
        }

        return ConceptView(
            state: state,
            prior: nil,
            passes: passes,
            fails: fails,
            lastEvidence: lastEvidence,
            openMisconceptions: open,
            eventIds: ids,
            now: now
        )
    }

    /// Exact port of `concept_view_in_workspace` in `app/src/understanding.rs`.
    public static func conceptView(
        events: [KnowledgeEvent],
        inWorkspace currentWorkspace: String,
        now: Int64 = Understanding.now()
    ) -> ConceptView {
        let sorted = events.sorted { $0.id < $1.id }
        let withdrawn = retractedClaims(sorted)

        // Global open misconceptions & global recency clock.
        var open: [String] = []
        var globalLastEvidence: Int64?

        // Track elsewhere state per workspace to determine PriorState and 1-pass fast promotion.
        var otherWorkspaces: [String: (state: ConceptState, passes: Int, flawedPasses: Int, lastAt: Int64)] = [:]

        // Local state
        var state: ConceptState = .unknown
        var passes = 0
        var fails = 0
        var flawedPasses = 0
        var lastEvidence: Int64?
        var ids: [Int64] = []
        var lastRevisitId: Int64 = -1

        func activeSolidElsewhere(at currentAt: Int64) -> String? {
            if let g = globalLastEvidence, currentAt - g > ageSecs {
                return nil
            }
            // Pick most recently active solid workspace
            return otherWorkspaces
                .filter { $0.value.state == .solid }
                .max { $0.value.lastAt < $1.value.lastAt }?
                .key
        }

        for e in sorted {
            if e.kind == .claim && withdrawn.contains(e.id) {
                continue
            }

            // Global misconceptions
            if e.kind == .misconceptionShown, let m = e.reference, !open.contains(m) {
                open.append(m)
            } else if e.kind == .misconceptionResolved, let m = e.reference {
                open.removeAll { $0 == m }
            }

            let isLocal = e.workspace == currentWorkspace
            if !isLocal {
                var ws = otherWorkspaces[e.workspace] ?? (.unknown, 0, 0, 0)
                switch e.kind {
                case .pass:
                    ws.passes += 1
                    if e.isFlawedPass { ws.flawedPasses += 1 }
                    ws.lastAt = e.at
                    globalLastEvidence = max(globalLastEvidence ?? e.at, e.at)
                    if ws.state == .shaky && !open.isEmpty {
                        // stays shaky
                    } else if ws.passes >= 2 && ws.flawedPasses >= 1 && open.isEmpty && ws.state != .shaky {
                        ws.state = .solid
                    } else {
                        ws.state = .shown
                    }
                    otherWorkspaces[e.workspace] = ws
                case .fail, .reviewMissed:
                    ws.state = .shaky
                    otherWorkspaces[e.workspace] = ws
                case .reviewOk:
                    ws.passes += 1
                    ws.lastAt = e.at
                    globalLastEvidence = max(globalLastEvidence ?? e.at, e.at)
                    if ws.state != .solid {
                        ws.state = .shown
                    }
                    otherWorkspaces[e.workspace] = ws
                default:
                    break
                }
                continue
            }

            // Local event
            let before = state
            switch e.kind {
            case .revisit:
                lastRevisitId = e.id
            case .claim where state == .unknown:
                state = .claimed
            case .delegated where state == .unknown:
                state = .delegated
            case .pass:
                let hadActiveSolidElsewhere =
                    lastRevisitId < 0
                    && activeSolidElsewhere(at: e.at) != nil
                passes += 1
                if e.isFlawedPass { flawedPasses += 1 }
                lastEvidence = e.at
                globalLastEvidence = max(globalLastEvidence ?? e.at, e.at)
                if state == .shaky && !open.isEmpty {
                    // stays shaky
                } else if (hadActiveSolidElsewhere || (passes >= 2 && flawedPasses >= 1))
                    && open.isEmpty && state != .shaky
                {
                    state = .solid
                } else {
                    state = .shown
                }
            case .fail:
                fails += 1
                state = .shaky
            case .reviewOk:
                passes += 1
                lastEvidence = e.at
                globalLastEvidence = max(globalLastEvidence ?? e.at, e.at)
                if state != .solid {
                    state = .shown
                }
            case .reviewMissed:
                fails += 1
                state = .shaky
            default:
                break
            }
            if state != before || e.kind == .pass || e.kind == .fail
                || e.kind == .reviewOk || e.kind == .reviewMissed
                || e.kind == .misconceptionShown || e.kind == .misconceptionResolved
                || e.kind == .revisit
            {
                ids.append(e.id)
            }
        }

        // Global 30-day ageing
        let recency = globalLastEvidence ?? lastEvidence
        if state == .solid, let last = recency, now - last > ageSecs {
            state = .shown
        }

        // Compute PriorState when local has no evidence and not suppressed by a newer local Revisit.
        var prior: PriorState?
        if !state.hasEvidence {
            let newestOtherEvidenceId = sorted
                .filter { $0.workspace != currentWorkspace && ($0.kind == .pass || $0.kind == .reviewOk) }
                .map(\.id)
                .max() ?? -1

            if newestOtherEvidenceId > lastRevisitId {
                let staleEverywhere = recency.map { now - $0 > ageSecs } ?? false
                if let solidWs = otherWorkspaces
                    .filter({ $0.value.state == .solid })
                    .max(by: { $0.value.lastAt < $1.value.lastAt })?.key
                {
                    prior = staleEverywhere
                        ? .shownElsewhere(workspace: solidWs)
                        : .solidElsewhere(workspace: solidWs)
                } else if let shownWs = otherWorkspaces
                    .filter({ $0.value.state == .shown })
                    .max(by: { $0.value.lastAt < $1.value.lastAt })?.key
                {
                    prior = .shownElsewhere(workspace: shownWs)
                }
            }
        }

        return ConceptView(
            state: state,
            prior: prior,
            passes: passes,
            fails: fails,
            lastEvidence: lastEvidence,
            openMisconceptions: open,
            eventIds: ids,
            now: now
        )
    }

    public static func views(
        concepts: [Concept],
        events: [KnowledgeEvent],
        workspace: String?,
        now: Int64 = Understanding.now()
    ) -> [String: ConceptView] {
        let grouped = Dictionary(grouping: events, by: \.concept)
        var out: [String: ConceptView] = [:]
        out.reserveCapacity(concepts.count)
        for c in concepts {
            let evs = grouped[c.id] ?? []
            if let ws = workspace {
                out[c.id] = conceptView(events: evs, inWorkspace: ws, now: now)
            } else {
                out[c.id] = conceptViewGlobal(events: evs, now: now)
            }
        }
        return out
    }
}
