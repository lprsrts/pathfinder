import Foundation
import SQLite3
import XCTest
@testable import PathfinderCore

final class PathfinderCoreTests: XCTestCase {
    func testDAGLayoutAssignsTopologicalLayersAndBezierEdges() {
        let demo = KnowledgeStore.demoSnapshot()
        let views = Understanding.views(
            concepts: demo.concepts,
            events: demo.events,
            workspace: "/Users/demo/courses/quantum-mechanics"
        )
        let layout = DAGLayouter.layout(
            concepts: demo.concepts,
            prerequisites: demo.prerequisites,
            views: views
        )

        XCTAssertEqual(layout.nodes.count, demo.concepts.count)
        XCTAssertEqual(layout.edges.count, demo.prerequisites.count)

        // Every prerequisite must sit in a strictly earlier layer than its dependent.
        for edge in layout.edges {
            let fromNode = try! XCTUnwrap(layout.nodesById[edge.from])
            let toNode = try! XCTUnwrap(layout.nodesById[edge.to])
            XCTAssertLessThan(fromNode.layer, toNode.layer)
            XCTAssertLessThan(fromNode.frame.maxY, toNode.frame.minY)
        }
    }

    func testUnderstandingTwoTierPriorOnePassPromotionAndRevisit() {
        let now: Int64 = 1_700_000_000
        let wsA = "/tmp/ws-a"
        let wsB = "/tmp/ws-b"

        // Solid in wsA (2 passes, 1 flawed)
        let baseEvents: [KnowledgeEvent] = [
            KnowledgeEvent(id: 1, workspace: wsA, concept: "maxwell", kind: .pass, detailJSON: #"{"flawed":false}"#, at: now - 1000),
            KnowledgeEvent(id: 2, workspace: wsA, concept: "maxwell", kind: .pass, detailJSON: #"{"flawed":true}"#, at: now - 900),
        ]

        // In wsB, local state is unknown, prior is solidElsewhere(wsA)
        let viewB = Understanding.conceptView(events: baseEvents, inWorkspace: wsB, now: now)
        XCTAssertEqual(viewB.state, .unknown)
        XCTAssertEqual(viewB.prior, .solidElsewhere(workspace: wsA))
        XCTAssertEqual(viewB.visualBucket, .prior)

        // 1 local pass in wsB promotes directly to local Solid
        let promoted = Understanding.conceptView(
            events: baseEvents + [
                KnowledgeEvent(id: 3, workspace: wsB, concept: "maxwell", kind: .pass, detailJSON: #"{"flawed":false}"#, at: now - 100)
            ],
            inWorkspace: wsB,
            now: now
        )
        XCTAssertEqual(promoted.state, .solid)
        XCTAssertNil(promoted.prior)

        // Revisit in wsB suppresses prior
        let revisited = Understanding.conceptView(
            events: baseEvents + [
                KnowledgeEvent(id: 3, workspace: wsB, concept: "maxwell", kind: .revisit, at: now - 50)
            ],
            inWorkspace: wsB,
            now: now
        )
        XCTAssertEqual(revisited.state, .unknown)
        XCTAssertNil(revisited.prior)
    }

    func testKnowledgeStoreReadsGlobalSchemaAndBoundedConceptIdMap() throws {
        let tmp = FileManager.default.temporaryDirectory
            .appendingPathComponent("pathfinder-mac-test-\(UUID().uuidString).sqlite")
        defer { try? FileManager.default.removeItem(at: tmp) }

        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open(tmp.path, &db), SQLITE_OK)
        defer { sqlite3_close(db) }

        let sql = """
        CREATE TABLE concepts (
            id TEXT PRIMARY KEY,
            label TEXT NOT NULL,
            domain TEXT NOT NULL DEFAULT '',
            aliases_json TEXT NOT NULL DEFAULT '[]',
            created_by TEXT NOT NULL
        );
        CREATE TABLE workspace_concepts (
            workspace TEXT NOT NULL,
            concept_id TEXT NOT NULL,
            PRIMARY KEY (workspace, concept_id)
        );
        CREATE TABLE concept_id_map (
            workspace TEXT NOT NULL,
            legacy_id TEXT NOT NULL,
            concept_id TEXT NOT NULL,
            max_event_id INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (workspace, legacy_id)
        );
        CREATE TABLE prerequisites (
            concept TEXT NOT NULL,
            needs TEXT NOT NULL,
            source TEXT NOT NULL,
            PRIMARY KEY (concept, needs)
        );
        CREATE TABLE events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            workspace TEXT NOT NULL,
            session_id TEXT NOT NULL,
            concept TEXT NOT NULL,
            kind TEXT NOT NULL,
            ref TEXT,
            detail_json TEXT NOT NULL DEFAULT 'null',
            at INTEGER NOT NULL
        );
        INSERT INTO concepts VALUES ('kernel', 'Linux Kernel', 'os', '[]', 'map');
        INSERT INTO concepts VALUES ('kernel-2', 'Linear Algebra Kernel', 'math', '[]', 'map');
        INSERT INTO workspace_concepts VALUES ('/w2', 'kernel-2');
        INSERT INTO concept_id_map VALUES ('/w2', 'kernel', 'kernel-2', 1);
        INSERT INTO prerequisites VALUES ('kernel-2', 'kernel', 'map');
        INSERT INTO events (id, workspace, session_id, concept, kind, ref, detail_json, at)
            VALUES (1, '/w2', 's1', 'kernel', 'pass', NULL, '{"flawed":false}', 1000);
        INSERT INTO events (id, workspace, session_id, concept, kind, ref, detail_json, at)
            VALUES (2, '/w2', 's2', 'kernel', 'pass', NULL, '{"flawed":false}', 2000);
        """
        XCTAssertEqual(sqlite3_exec(db, sql, nil, nil, nil), SQLITE_OK)

        let snap = try KnowledgeStore().loadSnapshot(from: tmp)
        XCTAssertEqual(snap.concepts.count, 2)
        XCTAssertEqual(snap.prerequisites.count, 1)
        XCTAssertEqual(snap.events.count, 2)
        // Event 1 (<= max_event_id 1) remaps to kernel-2; Event 2 (> 1) stays on kernel!
        XCTAssertEqual(snap.events[0].concept, "kernel-2")
        XCTAssertEqual(snap.events[1].concept, "kernel")
    }

    func testCitationParserExtractsPDFPageAndCodeLineRanges() {
        let text = "Where to look: FUB_Folien1.pdf p.19 l.1-13 and also src/runtime.rs:42-60 and FUB_Folien1.pdf:24."
        let refs = CitationParser.extract(from: text, cwd: "/tmp")
        XCTAssertEqual(refs.count, 3)

        XCTAssertEqual(refs[0].rawPath, "FUB_Folien1.pdf")
        XCTAssertTrue(refs[0].isPDF)
        XCTAssertEqual(refs[0].page, 19)
        XCTAssertEqual(refs[0].startLine, 1)
        XCTAssertEqual(refs[0].endLine, 13)

        XCTAssertEqual(refs[1].rawPath, "src/runtime.rs")
        XCTAssertFalse(refs[1].isPDF)
        XCTAssertNil(refs[1].page)
        XCTAssertEqual(refs[1].startLine, 42)
        XCTAssertEqual(refs[1].endLine, 60)

        XCTAssertEqual(refs[2].rawPath, "FUB_Folien1.pdf")
        XCTAssertEqual(refs[2].page, 24)
    }
}
