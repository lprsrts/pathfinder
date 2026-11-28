import CoreGraphics
import Foundation

public struct DAGNode: Identifiable, Hashable, Sendable {
    public let id: String
    public let concept: Concept
    public let view: ConceptView
    public let layer: Int
    public let order: Int
    public let frame: CGRect

    public var center: CGPoint {
        CGPoint(x: frame.midX, y: frame.midY)
    }
}

public struct DAGEdge: Identifiable, Hashable, Sendable {
    public let id: String
    /// Prerequisite node id (arrow tail).
    public let from: String
    /// Dependent node id (arrow head).
    public let to: String
    public let start: CGPoint
    public let control1: CGPoint
    public let control2: CGPoint
    public let end: CGPoint
}

public struct DAGLayout: Sendable {
    public let nodes: [DAGNode]
    public let nodesById: [String: DAGNode]
    public let edges: [DAGEdge]
    public let bounds: CGRect

    public static let empty = DAGLayout(nodes: [], nodesById: [:], edges: [], bounds: .zero)
}

/// Deterministic Sugiyama-style layered DAG layout (top-to-bottom prerequisites → dependents).
public enum DAGLayouter {
    public static let nodeWidth: CGFloat = 228
    public static let nodeHeight: CGFloat = 72
    public static let horizontalSpacing: CGFloat = 44
    public static let verticalSpacing: CGFloat = 72
    public static let canvasPadding: CGFloat = 80

    public static func layout(
        concepts: [Concept],
        prerequisites: [Prerequisite],
        views: [String: ConceptView]
    ) -> DAGLayout {
        guard !concepts.isEmpty else { return .empty }

        let byId = Dictionary(uniqueKeysWithValues: concepts.map { ($0.id, $0) })
        let validIds = Set(byId.keys)

        // Edges point from prerequisite (`needs`) -> dependent (`concept`).
        var outgoing: [String: [String]] = [:]
        var incoming: [String: [String]] = [:]
        var inDegree: [String: Int] = Dictionary(uniqueKeysWithValues: concepts.map { ($0.id, 0) })

        var edgePairs: [(from: String, to: String)] = []
        var seenEdges = Set<String>()
        for p in prerequisites where validIds.contains(p.needs) && validIds.contains(p.concept) && p.needs != p.concept {
            let key = "\(p.needs)->\(p.concept)"
            if seenEdges.insert(key).inserted {
                outgoing[p.needs, default: []].append(p.concept)
                incoming[p.concept, default: []].append(p.needs)
                inDegree[p.concept, default: 0] += 1
                edgePairs.append((from: p.needs, to: p.concept))
            }
        }

        // Longest-path Kahn layering (cycle-safe fallback for any remaining nodes).
        var layerOf: [String: Int] = [:]
        var queue = concepts
            .map(\.id)
            .filter { (inDegree[$0] ?? 0) == 0 }
            .sorted { lhs, rhs in
                let a = byId[lhs]!, b = byId[rhs]!
                if a.domain != b.domain { return a.domain < b.domain }
                return a.label.localizedCaseInsensitiveCompare(b.label) == .orderedAscending
            }

        for id in queue {
            layerOf[id] = 0
        }

        var idx = 0
        while idx < queue.count {
            let u = queue[idx]
            idx += 1
            let uLayer = layerOf[u] ?? 0
            for v in (outgoing[u] ?? []).sorted() {
                layerOf[v] = max(layerOf[v] ?? 0, uLayer + 1)
                inDegree[v, default: 0] -= 1
                if inDegree[v] == 0 {
                    queue.append(v)
                }
            }
        }

        // Any cycle members not visited get placed after their max predecessor layer (or 0).
        let maxVisitedLayer = layerOf.values.max() ?? 0
        for c in concepts where layerOf[c.id] == nil {
            let predMax = (incoming[c.id] ?? []).compactMap { layerOf[$0] }.max()
            layerOf[c.id] = predMax.map { $0 + 1 } ?? (maxVisitedLayer + 1)
        }

        let maxLayer = layerOf.values.max() ?? 0
        var layers: [[String]] = Array(repeating: [], count: maxLayer + 1)
        for c in concepts {
            let l = layerOf[c.id] ?? 0
            layers[l].append(c.id)
        }

        // Initial deterministic sort per layer (by domain, then label).
        for l in 0..<layers.count {
            layers[l].sort { lhs, rhs in
                let a = byId[lhs]!, b = byId[rhs]!
                if a.domain != b.domain { return a.domain < b.domain }
                return a.label.localizedCaseInsensitiveCompare(b.label) == .orderedAscending
            }
        }

        // Barycenter crossing reduction (2 top-down + bottom-up sweeps).
        for _ in 0..<2 {
            // Top-down
            for l in 1..<layers.count {
                let prevPos = Dictionary(uniqueKeysWithValues: layers[l - 1].enumerated().map { ($1, Double($0)) })
                layers[l].sort { a, b in
                    let ba = barycenter(of: incoming[a] ?? [], in: prevPos)
                    let bb = barycenter(of: incoming[b] ?? [], in: prevPos)
                    if let ba, let bb, abs(ba - bb) > 0.001 { return ba < bb }
                    if ba != nil && bb == nil { return true }
                    if ba == nil && bb != nil { return false }
                    return byId[a]!.label.localizedCaseInsensitiveCompare(byId[b]!.label) == .orderedAscending
                }
            }
            // Bottom-up
            if layers.count >= 2 {
                for l in stride(from: layers.count - 2, through: 0, by: -1) {
                    let nextPos = Dictionary(uniqueKeysWithValues: layers[l + 1].enumerated().map { ($1, Double($0)) })
                    layers[l].sort { a, b in
                        let ba = barycenter(of: outgoing[a] ?? [], in: nextPos)
                        let bb = barycenter(of: outgoing[b] ?? [], in: nextPos)
                        if let ba, let bb, abs(ba - bb) > 0.001 { return ba < bb }
                        if ba != nil && bb == nil { return true }
                        if ba == nil && bb != nil { return false }
                        return byId[a]!.label.localizedCaseInsensitiveCompare(byId[b]!.label) == .orderedAscending
                    }
                }
            }
        }

        // Compute centered coordinates per layer.
        let maxCountInLayer = layers.map(\.count).max() ?? 1
        let contentWidth = CGFloat(maxCountInLayer) * nodeWidth
            + CGFloat(max(0, maxCountInLayer - 1)) * horizontalSpacing

        var nodes: [DAGNode] = []
        var nodesById: [String: DAGNode] = [:]
        nodes.reserveCapacity(concepts.count)

        for (l, row) in layers.enumerated() where !row.isEmpty {
            let rowWidth = CGFloat(row.count) * nodeWidth
                + CGFloat(max(0, row.count - 1)) * horizontalSpacing
            let startX = canvasPadding + (contentWidth - rowWidth) / 2.0
            let y = canvasPadding + CGFloat(l) * (nodeHeight + verticalSpacing)

            for (order, id) in row.enumerated() {
                let x = startX + CGFloat(order) * (nodeWidth + horizontalSpacing)
                let frame = CGRect(x: x, y: y, width: nodeWidth, height: nodeHeight)
                let concept = byId[id]!
                let view = views[id] ?? ConceptView(state: .unknown)
                let node = DAGNode(
                    id: id,
                    concept: concept,
                    view: view,
                    layer: l,
                    order: order,
                    frame: frame
                )
                nodes.append(node)
                nodesById[id] = node
            }
        }

        // Compute smooth cubic Bezier edges.
        var edges: [DAGEdge] = []
        edges.reserveCapacity(edgePairs.count)
        for pair in edgePairs {
            guard let fromNode = nodesById[pair.from],
                  let toNode = nodesById[pair.to]
            else { continue }

            let start = CGPoint(x: fromNode.frame.midX, y: fromNode.frame.maxY)
            let end = CGPoint(x: toNode.frame.midX, y: toNode.frame.minY)
            let dy = max(36, abs(end.y - start.y) * 0.48)
            let control1 = CGPoint(x: start.x, y: start.y + dy)
            let control2 = CGPoint(x: end.x, y: end.y - dy)

            edges.append(
                DAGEdge(
                    id: "\(pair.from)->\(pair.to)",
                    from: pair.from,
                    to: pair.to,
                    start: start,
                    control1: control1,
                    control2: control2,
                    end: end
                )
            )
        }

        let contentHeight = CGFloat(layers.count) * nodeHeight
            + CGFloat(max(0, layers.count - 1)) * verticalSpacing
        let bounds = CGRect(
            x: 0,
            y: 0,
            width: contentWidth + canvasPadding * 2,
            height: contentHeight + canvasPadding * 2
        )

        return DAGLayout(nodes: nodes, nodesById: nodesById, edges: edges, bounds: bounds)
    }

    private static func barycenter(of neighbors: [String], in positions: [String: Double]) -> Double? {
        let vals = neighbors.compactMap { positions[$0] }
        guard !vals.isEmpty else { return nil }
        return vals.reduce(0, +) / Double(vals.count)
    }
}
