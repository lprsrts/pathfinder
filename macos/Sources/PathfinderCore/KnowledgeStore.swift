import Foundation
import SQLite3

public enum KnowledgeStoreError: Error, LocalizedError {
    case openFailed(path: String, message: String)
    case queryFailed(sql: String, message: String)

    public var errorDescription: String? {
        switch self {
        case .openFailed(let path, let message):
            "Could not open SQLite database at \(path): \(message)"
        case .queryFailed(let sql, let message):
            "SQLite query failed (\(sql)): \(message)"
        }
    }
}

/// Read-only SQLite reader for Pathfinder's central knowledge database (`harness.sqlite`).
public final class KnowledgeStore: Sendable {
    public init() {}

    public func loadSnapshot(from dbURL: URL) throws -> KnowledgeSnapshot {
        var db: OpaquePointer?
        let flags = SQLITE_OPEN_READONLY | SQLITE_OPEN_NOMUTEX
        let rc = sqlite3_open_v2(dbURL.path, &db, flags, nil)
        guard rc == SQLITE_OK, let db else {
            let msg = db.flatMap { String(cString: sqlite3_errmsg($0)) } ?? "unknown error"
            if let db { sqlite3_close(db) }
            throw KnowledgeStoreError.openFailed(path: dbURL.path, message: msg)
        }
        defer { sqlite3_close(db) }
        sqlite3_busy_timeout(db, 1_500)

        let hasGlobalConcepts = tableExists(db, name: "workspace_concepts")
        let hasConceptIdMap = tableExists(db, name: "concept_id_map")

        let workspaceLinks = hasGlobalConcepts ? try loadWorkspaceLinks(db) : [:]
        let concepts = try loadConcepts(
            db,
            hasGlobalSchema: hasGlobalConcepts,
            workspaceLinks: workspaceLinks
        )
        let prerequisites = try loadPrerequisites(db)
        let idMap = hasConceptIdMap ? try loadConceptIdMap(db) : []
        let events = try loadEvents(db, idMap: idMap)
        let misconceptions = try loadMisconceptions(db)
        let projects = try loadProjects(db)

        // Collect all workspaces across concepts, links, events, and sessions.
        var wsSet = Set<String>()
        for c in concepts { wsSet.formUnion(c.workspaces) }
        for e in events where !e.workspace.isEmpty { wsSet.insert(e.workspace) }
        for p in projects where !p.id.isEmpty { wsSet.insert(p.id) }

        var domainSet = Set<String>()
        for c in concepts where !c.domain.isEmpty { domainSet.insert(c.domain) }

        return KnowledgeSnapshot(
            dbPath: dbURL.path,
            isDemo: false,
            concepts: concepts.sorted { $0.label.localizedCaseInsensitiveCompare($1.label) == .orderedAscending },
            prerequisites: prerequisites,
            events: events,
            misconceptions: misconceptions,
            workspaces: wsSet.sorted(),
            domains: domainSet.sorted(),
            projects: projects
        )
    }

    // MARK: - SQLite helpers

    private func tableExists(_ db: OpaquePointer, name: String) -> Bool {
        let sql = "SELECT 1 FROM sqlite_master WHERE type='table' AND name=? LIMIT 1"
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else { return false }
        sqlite3_bind_text(stmt, 1, (name as NSString).utf8String, -1, nil)
        return sqlite3_step(stmt) == SQLITE_ROW
    }

    private func loadWorkspaceLinks(_ db: OpaquePointer) throws -> [String: Set<String>] {
        let sql = "SELECT workspace, concept_id FROM workspace_concepts"
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else {
            return [:]
        }
        var links: [String: Set<String>] = [:]
        while sqlite3_step(stmt) == SQLITE_ROW {
            let ws = columnString(stmt, 0)
            let cid = columnString(stmt, 1)
            links[cid, default: []].insert(ws)
        }
        return links
    }

    private func loadConcepts(
        _ db: OpaquePointer,
        hasGlobalSchema: Bool,
        workspaceLinks: [String: Set<String>]
    ) throws -> [Concept] {
        guard tableExists(db, name: "concepts") else { return [] }

        if hasGlobalSchema {
            let sql = "SELECT id, label, domain, aliases_json, created_by FROM concepts"
            var stmt: OpaquePointer?
            defer { sqlite3_finalize(stmt) }
            guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else {
                throw KnowledgeStoreError.queryFailed(sql: sql, message: String(cString: sqlite3_errmsg(db)))
            }
            var out: [Concept] = []
            while sqlite3_step(stmt) == SQLITE_ROW {
                let id = columnString(stmt, 0)
                let label = columnString(stmt, 1)
                let domain = columnString(stmt, 2)
                let aliasesJSON = columnString(stmt, 3)
                let createdBy = columnString(stmt, 4)
                out.append(
                    Concept(
                        id: id,
                        label: label,
                        domain: domain,
                        aliases: decodeStringArray(aliasesJSON),
                        createdBy: createdBy,
                        workspaces: workspaceLinks[id] ?? []
                    )
                )
            }
            return out
        } else {
            // Legacy per-workspace schema fallback
            let sql = "SELECT workspace, id, label, aliases_json, created_by FROM concepts"
            var stmt: OpaquePointer?
            defer { sqlite3_finalize(stmt) }
            guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else {
                throw KnowledgeStoreError.queryFailed(sql: sql, message: String(cString: sqlite3_errmsg(db)))
            }
            var byId: [String: Concept] = [:]
            while sqlite3_step(stmt) == SQLITE_ROW {
                let ws = columnString(stmt, 0)
                let id = columnString(stmt, 1)
                let label = columnString(stmt, 2)
                let aliasesJSON = columnString(stmt, 3)
                let createdBy = columnString(stmt, 4)
                if let existing = byId[id] {
                    var wss = existing.workspaces
                    wss.insert(ws)
                    byId[id] = Concept(
                        id: existing.id,
                        label: existing.label,
                        domain: existing.domain,
                        aliases: existing.aliases,
                        createdBy: existing.createdBy,
                        workspaces: wss
                    )
                } else {
                    byId[id] = Concept(
                        id: id,
                        label: label,
                        domain: "",
                        aliases: decodeStringArray(aliasesJSON),
                        createdBy: createdBy,
                        workspaces: [ws]
                    )
                }
            }
            return Array(byId.values)
        }
    }

    private func loadPrerequisites(_ db: OpaquePointer) throws -> [Prerequisite] {
        guard tableExists(db, name: "prerequisites") else { return [] }
        let sql = "SELECT concept, needs, source FROM prerequisites"
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else {
            return []
        }
        var seen = Set<Prerequisite>()
        var out: [Prerequisite] = []
        while sqlite3_step(stmt) == SQLITE_ROW {
            let p = Prerequisite(
                concept: columnString(stmt, 0),
                needs: columnString(stmt, 1),
                source: columnString(stmt, 2)
            )
            if p.concept != p.needs && seen.insert(p).inserted {
                out.append(p)
            }
        }
        return out
    }

    private struct LegacyMapEntry {
        let workspace: String
        let legacyId: String
        let conceptId: String
        let maxEventId: Int64
    }

    private func loadConceptIdMap(_ db: OpaquePointer) throws -> [LegacyMapEntry] {
        let sql = "SELECT workspace, legacy_id, concept_id, max_event_id FROM concept_id_map"
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else {
            return []
        }
        var out: [LegacyMapEntry] = []
        while sqlite3_step(stmt) == SQLITE_ROW {
            out.append(
                LegacyMapEntry(
                    workspace: columnString(stmt, 0),
                    legacyId: columnString(stmt, 1),
                    conceptId: columnString(stmt, 2),
                    maxEventId: sqlite3_column_int64(stmt, 3)
                )
            )
        }
        return out
    }

    private func loadEvents(_ db: OpaquePointer, idMap: [LegacyMapEntry]) throws -> [KnowledgeEvent] {
        guard tableExists(db, name: "events") else { return [] }
        let sql = "SELECT id, workspace, session_id, concept, kind, ref, detail_json, at FROM events ORDER BY id ASC"
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else {
            return []
        }
        var out: [KnowledgeEvent] = []
        while sqlite3_step(stmt) == SQLITE_ROW {
            let id = sqlite3_column_int64(stmt, 0)
            let ws = columnString(stmt, 1)
            let sessionId = columnString(stmt, 2)
            var concept = columnString(stmt, 3)
            let kindStr = columnString(stmt, 4)
            let ref = sqlite3_column_type(stmt, 5) == SQLITE_NULL ? nil : columnString(stmt, 5)
            let detail = columnString(stmt, 6)
            let at = sqlite3_column_int64(stmt, 7)

            guard let kind = EventKind(rawValue: kindStr) else { continue }
            if concept == "sources" { continue }

            // Honor bounded concept_id_map (`e.id <= m.max_event_id`)
            if let mapped = idMap.first(where: {
                $0.workspace == ws && $0.legacyId == concept && id <= $0.maxEventId
            }) {
                concept = mapped.conceptId
            }

            out.append(
                KnowledgeEvent(
                    id: id,
                    workspace: ws,
                    sessionId: sessionId,
                    concept: concept,
                    kind: kind,
                    reference: ref,
                    detailJSON: detail,
                    at: at
                )
            )
        }
        return out
    }

    private func loadMisconceptions(_ db: OpaquePointer) throws -> [String: Misconception] {
        guard tableExists(db, name: "misconceptions") else { return [:] }
        let sql = "SELECT id, concept, statement, source FROM misconceptions"
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else {
            return [:]
        }
        var out: [String: Misconception] = [:]
        while sqlite3_step(stmt) == SQLITE_ROW {
            let m = Misconception(
                id: columnString(stmt, 0),
                concept: columnString(stmt, 1),
                statement: columnString(stmt, 2),
                source: columnString(stmt, 3)
            )
            out[m.id] = m
        }
        return out
    }

    private func loadProjects(_ db: OpaquePointer) throws -> [ProjectGroup] {
        guard tableExists(db, name: "sessions") else { return [] }
        let sql = "SELECT id, cwd, goal, state_json, updated_at FROM sessions ORDER BY updated_at DESC"
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else {
            return []
        }
        var byProject: [String: [ThreadRecord]] = [:]
        while sqlite3_step(stmt) == SQLITE_ROW {
            let id = columnString(stmt, 0)
            let cwd = columnString(stmt, 1)
            let goal = sqlite3_column_type(stmt, 2) == SQLITE_NULL ? nil : columnString(stmt, 2)
            let stateJSON = columnString(stmt, 3)
            let updatedAt = columnString(stmt, 4)

            let parsed = parseSessionJSON(
                id: id,
                cwd: cwd,
                goal: goal,
                updatedAt: updatedAt,
                stateJSON: stateJSON
            )
            byProject[cwd, default: []].append(parsed)
        }

        return byProject.map { ProjectGroup(path: $0.key, threads: $0.value) }
            .sorted { lhs, rhs in
                let lt = lhs.threads.first?.updatedAt ?? ""
                let rt = rhs.threads.first?.updatedAt ?? ""
                if lt != rt { return lt > rt }
                return lhs.name.localizedCaseInsensitiveCompare(rhs.name) == .orderedAscending
            }
    }

    private func parseSessionJSON(
        id: String,
        cwd: String,
        goal: String?,
        updatedAt: String,
        stateJSON: String
    ) -> ThreadRecord {
        guard let data = stateJSON.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else {
            return ThreadRecord(
                id: id, cwd: cwd, goal: goal, updatedAt: updatedAt,
                mode: "onboarding", activePartId: nil, parts: [], history: [],
                hasPendingCommitment: false, pendingCommitmentPrompt: nil,
                hasPendingChange: false, pendingChangeBrief: nil,
                hasPendingCandidate: false, modelMain: nil, modelFast: nil
            )
        }

        let mode = obj["mode"] as? String ?? "onboarding"
        let activePartId = obj["active"] as? String
        let modelMain = obj["system2"] as? String
        let modelFast = obj["system1"] as? String

        var parts: [PartItem] = []
        if let map = obj["map"] as? [String: Any],
           let rawParts = map["parts"] as? [[String: Any]]
        {
            for p in rawParts {
                parts.append(
                    PartItem(
                        id: p["id"] as? String ?? UUID().uuidString,
                        title: p["title"] as? String ?? "",
                        note: p["note"] as? String ?? "",
                        status: p["status"] as? String ?? "open",
                        dependsOn: p["depends_on"] as? [String] ?? [],
                        concepts: p["concepts"] as? [String] ?? []
                    )
                )
            }
        }

        var history: [TurnItem] = []
        if let rawHistory = obj["history"] as? [[String: Any]] {
            for (idx, h) in rawHistory.enumerated() {
                let role = h["role"] as? String ?? "assistant"
                let content = h["content"] as? String ?? ""
                var steps: [TurnStep] = []
                if let rawSteps = h["steps"] as? [[String: Any]] {
                    for (sIdx, s) in rawSteps.enumerated() {
                        let kind = s["kind"] as? String ?? ""
                        if kind == "thought" {
                            let text = s["text"] as? String ?? ""
                            if !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                                steps.append(.thought(id: "\(idx)-th-\(sIdx)", text: text))
                            }
                        } else if kind == "tool" {
                            steps.append(
                                .tool(
                                    id: s["id"] as? String ?? "\(idx)-t-\(sIdx)",
                                    title: s["title"] as? String ?? "Tool",
                                    ok: s["ok"] as? Bool,
                                    detail: s["detail"] as? String ?? ""
                                )
                            )
                        }
                    }
                }
                history.append(
                    TurnItem(
                        id: "\(id)-turn-\(idx)",
                        role: role,
                        content: content,
                        steps: steps
                    )
                )
            }
        }

        let pendingCommitment = obj["pending_commitment"] as? [String: Any]
        let pendingChange = obj["pending_change"] as? [String: Any]
        let pendingCandidate = obj["pending_candidate"] as? [String: Any]

        return ThreadRecord(
            id: id,
            cwd: cwd,
            goal: goal ?? (obj["goal"] as? String),
            updatedAt: updatedAt,
            mode: mode,
            activePartId: activePartId,
            parts: parts,
            history: history,
            hasPendingCommitment: pendingCommitment != nil,
            pendingCommitmentPrompt: pendingCommitment?["prompt"] as? String
                ?? pendingCommitment?["text"] as? String,
            hasPendingChange: pendingChange != nil,
            pendingChangeBrief: pendingChange?["brief"] as? String,
            hasPendingCandidate: pendingCandidate != nil,
            modelMain: modelMain,
            modelFast: modelFast
        )
    }

    private func columnString(_ stmt: OpaquePointer?, _ index: Int32) -> String {
        guard let cStr = sqlite3_column_text(stmt, index) else { return "" }
        return String(cString: cStr)
    }

    private func decodeStringArray(_ json: String) -> [String] {
        guard let data = json.data(using: .utf8),
              let arr = try? JSONDecoder().decode([String].self, from: data)
        else {
            return []
        }
        return arr
    }

    // MARK: - Demo Fixture

    /// Rich sample knowledge graph for previewing the DAG when no local DB exists yet.
    public static func demoSnapshot() -> KnowledgeSnapshot {
        let now = Understanding.now()
        let wsEM = "/Users/demo/courses/electromagnetism"
        let wsQM = "/Users/demo/courses/quantum-mechanics"

        let concepts: [Concept] = [
            Concept(id: "maxwells-equations", label: "Maxwell's Equations", domain: "electromagnetism", workspaces: [wsEM, wsQM]),
            Concept(id: "plane-waves", label: "Plane & Standing Waves", domain: "electromagnetism", workspaces: [wsEM, wsQM]),
            Concept(id: "cavity-modes", label: "Cavity Modes", domain: "electromagnetism", workspaces: [wsEM, wsQM]),
            Concept(id: "interference", label: "Complex Wave Interference", domain: "electromagnetism", workspaces: [wsQM]),
            Concept(id: "blackbody-spectrum", label: "Blackbody Spectrum", domain: "quantum-mechanics", workspaces: [wsQM]),
            Concept(id: "photoelectric-effect", label: "Photoelectric Effect", domain: "quantum-mechanics", workspaces: [wsQM]),
            Concept(id: "electron-diffraction", label: "Electron Diffraction", domain: "quantum-mechanics", workspaces: [wsQM]),
            Concept(id: "schrodinger-eq", label: "Time-Dependent Schrödinger Eq.", domain: "quantum-mechanics", workspaces: [wsQM]),
            Concept(id: "finite-well", label: "Finite Potential Well", domain: "quantum-mechanics", workspaces: [wsQM]),
            Concept(id: "tunneling", label: "Barrier Tunneling", domain: "quantum-mechanics", workspaces: [wsQM]),
        ]

        let prereqs: [Prerequisite] = [
            Prerequisite(concept: "plane-waves", needs: "maxwells-equations"),
            Prerequisite(concept: "cavity-modes", needs: "plane-waves"),
            Prerequisite(concept: "interference", needs: "plane-waves"),
            Prerequisite(concept: "blackbody-spectrum", needs: "cavity-modes"),
            Prerequisite(concept: "photoelectric-effect", needs: "blackbody-spectrum"),
            Prerequisite(concept: "electron-diffraction", needs: "interference"),
            Prerequisite(concept: "schrodinger-eq", needs: "electron-diffraction"),
            Prerequisite(concept: "schrodinger-eq", needs: "photoelectric-effect"),
            Prerequisite(concept: "finite-well", needs: "schrodinger-eq"),
            Prerequisite(concept: "tunneling", needs: "finite-well"),
        ]

        let events: [KnowledgeEvent] = [
            KnowledgeEvent(id: 1, workspace: wsEM, concept: "maxwells-equations", kind: .pass, detailJSON: #"{"flawed":false}"#, at: now - 86_400 * 5),
            KnowledgeEvent(id: 2, workspace: wsEM, concept: "maxwells-equations", kind: .pass, detailJSON: #"{"flawed":true}"#, at: now - 86_400 * 4),
            KnowledgeEvent(id: 3, workspace: wsQM, concept: "maxwells-equations", kind: .pass, detailJSON: #"{"flawed":false}"#, at: now - 3_600),
            KnowledgeEvent(id: 4, workspace: wsEM, concept: "plane-waves", kind: .pass, detailJSON: #"{"flawed":false}"#, at: now - 86_400 * 3),
            KnowledgeEvent(id: 5, workspace: wsEM, concept: "plane-waves", kind: .pass, detailJSON: #"{"flawed":true}"#, at: now - 86_400 * 2),
            KnowledgeEvent(id: 6, workspace: wsQM, concept: "cavity-modes", kind: .pass, detailJSON: #"{"flawed":false}"#, at: now - 7_200),
            KnowledgeEvent(id: 7, workspace: wsQM, concept: "interference", kind: .claim, at: now - 5_000),
            KnowledgeEvent(id: 8, workspace: wsQM, concept: "blackbody-spectrum", kind: .fail, at: now - 4_000),
            KnowledgeEvent(id: 9, workspace: wsQM, concept: "blackbody-spectrum", kind: .misconceptionShown, reference: "m-rayleigh", at: now - 3_900),
            KnowledgeEvent(id: 10, workspace: wsQM, concept: "electron-diffraction", kind: .touched, detailJSON: #"{"note":"Bragg peak scales with de Broglie wavelength"}"#, at: now - 1_800),
        ]

        let misconceptions: [String: Misconception] = [
            "m-rayleigh": Misconception(
                id: "m-rayleigh",
                concept: "blackbody-spectrum",
                statement: "Assumed mode count diverges instead of mean energy per mode being kT classically.",
                source: "judge"
            )
        ]

        let demoThreadQM = ThreadRecord(
            id: "demo-qm",
            cwd: wsQM,
            goal: "Build a quantitative understanding of quantum mechanics from EM",
            updatedAt: "2026-11-28 15:20:00",
            mode: "working",
            activePartId: "em-modes",
            parts: [
                PartItem(id: "em-modes", title: "Maxwell fields, cavity modes and interference", note: "Start with familiar field modes", status: "open", dependsOn: [], concepts: ["maxwells-equations", "plane-waves", "cavity-modes"]),
                PartItem(id: "blackbody", title: "Blackbody spectrum: classical vs Planck", note: "Mode count vs mean energy per mode", status: "open", dependsOn: ["em-modes"], concepts: ["blackbody-spectrum"]),
                PartItem(id: "schrodinger", title: "Time-dependent Schrödinger equation", note: "Free electron to finite wells", status: "open", dependsOn: ["blackbody"], concepts: ["schrodinger-eq", "finite-well", "tunneling"]),
            ],
            history: [
                TurnItem(
                    id: "demo-qm-0",
                    role: "user",
                    content: "I know electromagnetism and want a quantitative understanding of the experiments leading to quantum mechanics."
                ),
                TurnItem(
                    id: "demo-qm-1",
                    role: "assistant",
                    content: "Start with the field modes you know and connect four historical puzzles to measurable quantities.\n\n**Where to look:**\n- `FUB_Folien1.pdf p.19 l.22` — Maxwell equations govern the time evolution of fields.\n\nNext: `FUB_Folien1.pdf p.19 l.1-13` · What role do Maxwell's equations play in cavity modes?",
                    steps: [
                        .tool(id: "t1", title: "Read FUB_Folien1.pdf (pages 1-5)", ok: true, detail: ""),
                        .tool(id: "t2", title: "Read FUB_Folien1.pdf (page 19)", ok: true, detail: ""),
                        .tool(id: "t3", title: "Grep `Maxwell|Potentialtopf`", ok: true, detail: ""),
                    ]
                ),
            ],
            hasPendingCommitment: false,
            pendingCommitmentPrompt: nil,
            hasPendingChange: false,
            pendingChangeBrief: nil,
            hasPendingCandidate: false,
            modelMain: "GPT-6.2-Astra",
            modelFast: "GPT-6-Luna"
        )

        return KnowledgeSnapshot(
            dbPath: nil,
            isDemo: true,
            concepts: concepts,
            prerequisites: prereqs,
            events: events,
            misconceptions: misconceptions,
            workspaces: [wsEM, wsQM],
            domains: ["electromagnetism", "quantum-mechanics"],
            projects: [
                ProjectGroup(path: wsQM, threads: [demoThreadQM])
            ]
        )
    }
}
