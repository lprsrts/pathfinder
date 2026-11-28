import AppKit
import PathfinderCore
import SwiftUI

struct DAGCanvasView: View {
    @Bindable var state: AppState
    @Environment(\.colorScheme) private var colorScheme
    @State private var viewportSize: CGSize = .zero

    var body: some View {
        let layout = state.layout
        let focusId = state.hoveredConceptId ?? state.selectedConceptId
        let connected = focusId.map { state.connectedIds(around: $0) }

        GeometryReader { geo in
            ZStack(alignment: .bottomTrailing) {
                Theme.canvasBackground(scheme: colorScheme)
                    .ignoresSafeArea()

                if layout.nodes.isEmpty {
                    ContentUnavailableView(
                        "No Concepts Match",
                        systemImage: "point.3.connected.trianglepath.dotted",
                        description: Text("Adjust the workspace, domain, or state filters in the sidebar.")
                    )
                } else {
                    Canvas { ctx, size in
                        drawDotGrid(ctx: &ctx, size: size)

                        var worldCtx = ctx
                        worldCtx.translateBy(x: state.pan.width, y: state.pan.height)
                        worldCtx.scaleBy(x: state.zoom, y: state.zoom)

                        // 1. Draw curved prerequisite edges
                        for edge in layout.edges {
                            let isHighlighted: Bool
                            let isDimmed: Bool
                            if let focusId {
                                isHighlighted = edge.from == focusId || edge.to == focusId
                                isDimmed = !isHighlighted
                            } else {
                                isHighlighted = false
                                isDimmed = false
                            }
                            drawEdge(
                                ctx: &worldCtx,
                                edge: edge,
                                highlighted: isHighlighted,
                                dimmed: isDimmed
                            )
                        }

                        // 2. Draw concept cards
                        for node in layout.nodes {
                            let isSelected = node.id == state.selectedConceptId
                            let isHovered = node.id == state.hoveredConceptId
                            let isDimmed: Bool
                            if let connected {
                                isDimmed = !connected.contains(node.id)
                            } else {
                                isDimmed = false
                            }
                            drawNode(
                                ctx: &worldCtx,
                                node: node,
                                selected: isSelected,
                                hovered: isHovered,
                                dimmed: isDimmed
                            )
                        }
                    }
                    .overlay(
                        DAGInteractionOverlay(
                            layout: layout,
                            zoom: state.zoom,
                            pan: state.pan,
                            onPan: { delta in
                                state.pan.width += delta.width
                                state.pan.height += delta.height
                            },
                            onMagnify: { factor, anchor in
                                zoomAround(anchor: anchor, factor: factor)
                            },
                            onHoverNode: { id in
                                if state.hoveredConceptId != id {
                                    state.hoveredConceptId = id
                                }
                            },
                            onSelectNode: { id in
                                state.selectedConceptId = id
                            },
                            onDoubleClickNode: { id in
                                if let id {
                                    center(on: id, in: geo.size, layout: layout)
                                } else {
                                    fitToView(in: geo.size, layout: layout)
                                }
                            }
                        )
                    )
                }

                // Floating bottom-right HUD
                hudOverlay(viewport: geo.size, layout: layout)
                    .padding(16)
            }
            .onAppear {
                viewportSize = geo.size
                fitToView(in: geo.size, layout: layout)
            }
            .onChange(of: geo.size) { _, newSize in
                let wasZero = viewportSize == .zero
                viewportSize = newSize
                if wasZero {
                    fitToView(in: newSize, layout: state.layout)
                }
            }
            .onChange(of: state.fitRequestToken) { _, _ in
                fitToView(in: geo.size, layout: state.layout)
            }
            .onChange(of: state.focusNodeRequest?.token) { _, _ in
                if let req = state.focusNodeRequest {
                    center(on: req.id, in: geo.size, layout: state.layout)
                }
            }
        }
    }

    // MARK: - Drawing

    private func drawDotGrid(ctx: inout GraphicsContext, size: CGSize) {
        let step = max(14, 28 * state.zoom)
        let offsetX = state.pan.width.truncatingRemainder(dividingBy: step)
        let offsetY = state.pan.height.truncatingRemainder(dividingBy: step)
        let dotColor = Theme.gridDotColor(scheme: colorScheme)

        var x = offsetX
        while x < size.width {
            var y = offsetY
            while y < size.height {
                let rect = CGRect(x: x - 1, y: y - 1, width: 2, height: 2)
                ctx.fill(Path(ellipseIn: rect), with: .color(dotColor))
                y += step
            }
            x += step
        }
    }

    private func drawEdge(
        ctx: inout GraphicsContext,
        edge: DAGEdge,
        highlighted: Bool,
        dimmed: Bool
    ) {
        var path = Path()
        path.move(to: edge.start)
        path.addCurve(to: edge.end, control1: edge.control1, control2: edge.control2)

        let strokeColor: Color = if highlighted {
            Color.accentColor
        } else if dimmed {
            Color(nsColor: .quaternaryLabelColor)
        } else {
            Color(nsColor: .tertiaryLabelColor)
        }

        ctx.stroke(
            path,
            with: .color(strokeColor),
            style: StrokeStyle(lineWidth: highlighted ? 2.4 : 1.5, lineCap: .round)
        )

        // Arrowhead tangent at `end` (from control2 -> end)
        let dx = edge.end.x - edge.control2.x
        let dy = edge.end.y - edge.control2.y
        let angle = atan2(dy, dx)
        let arrowLen: CGFloat = highlighted ? 9 : 7.5
        let spread: CGFloat = .pi / 6.5

        var arrow = Path()
        arrow.move(to: edge.end)
        arrow.addLine(to: CGPoint(
            x: edge.end.x - arrowLen * cos(angle - spread),
            y: edge.end.y - arrowLen * sin(angle - spread)
        ))
        arrow.addLine(to: CGPoint(
            x: edge.end.x - arrowLen * cos(angle + spread),
            y: edge.end.y - arrowLen * sin(angle + spread)
        ))
        arrow.closeSubpath()
        ctx.fill(arrow, with: .color(strokeColor))
    }

    private func drawNode(
        ctx: inout GraphicsContext,
        node: DAGNode,
        selected: Bool,
        hovered: Bool,
        dimmed: Bool
    ) {
        let bucket = node.view.visualBucket
        let accent = Theme.accentColor(for: bucket)
        let rect = node.frame
        let rounded = Path(roundedRect: rect, cornerRadius: 12)

        ctx.drawLayer { layerCtx in
            layerCtx.opacity = dimmed ? 0.28 : 1.0

            // Card shadow
            layerCtx.addFilter(.shadow(
                color: Color(nsColor: .shadowColor).opacity(0.22),
                radius: selected ? 10 : 5,
                x: 0,
                y: selected ? 4 : 2
            ))
            layerCtx.fill(rounded, with: .color(Theme.cardSurface(scheme: colorScheme)))
        }

        var cardCtx = ctx
        cardCtx.opacity = dimmed ? 0.28 : 1.0

        // Subtle state tint fill
        cardCtx.fill(rounded, with: .color(Theme.fillColor(for: bucket, scheme: colorScheme)))

        // Left status accent stripe
        let stripeRect = CGRect(x: rect.minX, y: rect.minY, width: 5, height: rect.height)
        cardCtx.clip(to: rounded)
        cardCtx.fill(Path(stripeRect), with: .color(accent))

        // Border
        var borderCtx = ctx
        borderCtx.opacity = dimmed ? 0.28 : 1.0
        let borderWidth: CGFloat = selected ? 2.4 : (hovered ? 1.8 : 1.0)
        let borderColor: Color = selected ? Color.accentColor : accent.opacity(hovered ? 0.85 : 0.45)
        borderCtx.stroke(rounded, with: .color(borderColor), lineWidth: borderWidth)

        // Status glyph
        let glyph = Text(bucket.symbol)
            .font(.system(size: 13, weight: .bold, design: .rounded))
            .foregroundStyle(accent)
        borderCtx.draw(
            borderCtx.resolve(glyph),
            at: CGPoint(x: rect.minX + 20, y: rect.minY + 23),
            anchor: .center
        )

        // Title (truncated cleanly)
        let titleText = Text(truncate(node.concept.label, maxChars: 24))
            .font(.system(size: 13, weight: .semibold))
            .foregroundStyle(Color(nsColor: .labelColor))
        borderCtx.draw(
            borderCtx.resolve(titleText),
            at: CGPoint(x: rect.minX + 33, y: rect.minY + 23),
            anchor: .leading
        )

        // Subtitle: state + domain
        var metaParts: [String] = []
        if let prior = node.view.prior, !node.view.state.hasEvidence {
            metaParts.append(prior.label)
        } else {
            metaParts.append(node.view.state.label)
        }
        if !node.concept.domain.isEmpty {
            metaParts.append(node.concept.domain)
        }
        let subtitle = Text(truncate(metaParts.joined(separator: " · "), maxChars: 28))
            .font(.system(size: 11, weight: .medium, design: .monospaced))
            .foregroundStyle(Color.secondary)
        borderCtx.draw(
            borderCtx.resolve(subtitle),
            at: CGPoint(x: rect.minX + 33, y: rect.minY + 48),
            anchor: .leading
        )

        // Open misconception badge
        if !node.view.openMisconceptions.isEmpty {
            let badgeRect = CGRect(x: rect.maxX - 24, y: rect.minY + 8, width: 16, height: 16)
            borderCtx.fill(Path(ellipseIn: badgeRect), with: .color(Theme.accentColor(for: .misconception)))
            let bang = Text("!")
                .font(.system(size: 10, weight: .black))
                .foregroundStyle(.white)
            borderCtx.draw(
                borderCtx.resolve(bang),
                at: CGPoint(x: badgeRect.midX, y: badgeRect.midY),
                anchor: .center
            )
        }
    }

    private func truncate(_ s: String, maxChars: Int) -> String {
        guard s.count > maxChars else { return s }
        return String(s.prefix(maxChars - 1)) + "…"
    }

    // MARK: - Camera Math

    private func zoomAround(anchor: CGPoint, factor: CGFloat) {
        let oldZoom = state.zoom
        let newZoom = min(2.4, max(0.35, oldZoom * factor))
        guard abs(newZoom - oldZoom) > 0.0001 else { return }

        let worldX = (anchor.x - state.pan.width) / oldZoom
        let worldY = (anchor.y - state.pan.height) / oldZoom
        state.zoom = newZoom
        state.pan = CGSize(
            width: anchor.x - worldX * newZoom,
            height: anchor.y - worldY * newZoom
        )
    }

    private func fitToView(in size: CGSize, layout: DAGLayout) {
        guard size.width > 40, size.height > 40,
              layout.bounds.width > 0, layout.bounds.height > 0
        else { return }
        let scaleX = (size.width - 48) / layout.bounds.width
        let scaleY = (size.height - 48) / layout.bounds.height
        let fittedZoom = min(1.15, max(0.35, min(scaleX, scaleY)))
        state.zoom = fittedZoom
        state.pan = CGSize(
            width: (size.width - layout.bounds.width * fittedZoom) / 2,
            height: (size.height - layout.bounds.height * fittedZoom) / 2
        )
    }

    private func center(on conceptId: String, in size: CGSize, layout: DAGLayout) {
        guard let node = layout.nodesById[conceptId] else { return }
        let targetZoom = max(state.zoom, 0.95)
        withAnimation(.easeOut(duration: 0.2)) {
            state.zoom = targetZoom
            state.pan = CGSize(
                width: size.width / 2 - node.center.x * targetZoom,
                height: size.height / 2 - node.center.y * targetZoom
            )
        }
    }

    // MARK: - Floating HUD

    private func hudOverlay(viewport: CGSize, layout: DAGLayout) -> some View {
        GlassEffectContainer(spacing: 8) {
            HStack(spacing: 4) {
                Button {
                    state.zoomOut()
                } label: {
                    Label("Zoom Out", systemImage: "minus")
                        .labelStyle(.iconOnly)
                }
                .buttonStyle(.accessoryBarAction)
                .controlSize(.small)
                .help("Zoom Out (⌘-)")

                Text("\(Int(round(state.zoom * 100)))%")
                    .font(.system(size: 11, weight: .medium, design: .monospaced))
                    .frame(width: 40)

                Button {
                    state.zoomIn()
                } label: {
                    Label("Zoom In", systemImage: "plus")
                        .labelStyle(.iconOnly)
                }
                .buttonStyle(.accessoryBarAction)
                .controlSize(.small)
                .help("Zoom In (⌘+)")

                Divider().frame(height: 14)

                Button {
                    fitToView(in: viewport, layout: layout)
                } label: {
                    Label("Fit Graph", systemImage: "arrow.up.left.and.arrow.down.right")
                        .labelStyle(.iconOnly)
                }
                .buttonStyle(.accessoryBarAction)
                .controlSize(.small)
                .help("Fit Graph to Window (⌘0)")
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .glassEffect(.regular.interactive(), in: .capsule)
        }
    }
}

// MARK: - AppKit Native Gesture Bridge (Trackpad Pan, Pinch-to-Zoom, Drag, Hover, Click)

private struct DAGInteractionOverlay: NSViewRepresentable {
    let layout: DAGLayout
    let zoom: CGFloat
    let pan: CGSize
    let onPan: (CGSize) -> Void
    let onMagnify: (CGFloat, CGPoint) -> Void
    let onHoverNode: (String?) -> Void
    let onSelectNode: (String?) -> Void
    let onDoubleClickNode: (String?) -> Void

    func makeNSView(context: Context) -> DAGNSView {
        let view = DAGNSView()
        updateNSView(view, context: context)
        return view
    }

    func updateNSView(_ nsView: DAGNSView, context: Context) {
        nsView.layout = layout
        nsView.zoom = zoom
        nsView.pan = pan
        nsView.onPan = onPan
        nsView.onMagnify = onMagnify
        nsView.onHoverNode = onHoverNode
        nsView.onSelectNode = onSelectNode
        nsView.onDoubleClickNode = onDoubleClickNode
    }
}

private final class DAGNSView: NSView {
    var layout: DAGLayout = .empty
    var zoom: CGFloat = 1.0
    var pan: CGSize = .zero
    var onPan: ((CGSize) -> Void)?
    var onMagnify: ((CGFloat, CGPoint) -> Void)?
    var onHoverNode: ((String?) -> Void)?
    var onSelectNode: ((String?) -> Void)?
    var onDoubleClickNode: ((String?) -> Void)?

    private var lastDragPoint: CGPoint?
    private var didDrag: Bool = false
    private var trackingArea: NSTrackingArea?

    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let trackingArea { removeTrackingArea(trackingArea) }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.mouseMoved, .mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingArea = area
    }

    private func hitTestNode(at viewPoint: CGPoint) -> String? {
        let worldPoint = CGPoint(
            x: (viewPoint.x - pan.width) / zoom,
            y: (viewPoint.y - pan.height) / zoom
        )
        // Reverse order so visually topmost wins
        for node in layout.nodes.reversed() {
            if node.frame.contains(worldPoint) {
                return node.id
            }
        }
        return nil
    }

    override func mouseMoved(with event: NSEvent) {
        let pt = convert(event.locationInWindow, from: nil)
        onHoverNode?(hitTestNode(at: pt))
    }

    override func mouseExited(with event: NSEvent) {
        onHoverNode?(nil)
    }

    override func mouseDown(with event: NSEvent) {
        let pt = convert(event.locationInWindow, from: nil)
        lastDragPoint = pt
        didDrag = false
        if event.clickCount == 2 {
            onDoubleClickNode?(hitTestNode(at: pt))
        }
    }

    override func mouseDragged(with event: NSEvent) {
        let pt = convert(event.locationInWindow, from: nil)
        if let last = lastDragPoint {
            let dx = pt.x - last.x
            let dy = pt.y - last.y
            if abs(dx) > 2 || abs(dy) > 2 {
                didDrag = true
            }
            onPan?(CGSize(width: dx, height: dy))
        }
        lastDragPoint = pt
    }

    override func mouseUp(with event: NSEvent) {
        let pt = convert(event.locationInWindow, from: nil)
        if !didDrag && event.clickCount == 1 {
            onSelectNode?(hitTestNode(at: pt))
        }
        lastDragPoint = nil
        didDrag = false
    }

    override func scrollWheel(with event: NSEvent) {
        let pt = convert(event.locationInWindow, from: nil)
        if event.modifierFlags.contains(.command) || event.modifierFlags.contains(.option) {
            let factor = 1.0 + (event.scrollingDeltaY * 0.01)
            onMagnify?(max(0.5, min(1.5, factor)), pt)
        } else {
            let mult: CGFloat = event.hasPreciseScrollingDeltas ? 1.0 : 12.0
            onPan?(CGSize(width: event.scrollingDeltaX * mult, height: event.scrollingDeltaY * mult))
        }
    }

    override func magnify(with event: NSEvent) {
        let pt = convert(event.locationInWindow, from: nil)
        let factor = max(0.5, min(1.5, 1.0 + event.magnification))
        onMagnify?(factor, pt)
    }
}
