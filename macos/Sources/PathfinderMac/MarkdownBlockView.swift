import AppKit
import PathfinderCore
import SwiftUI

/// Renders block-level Markdown AST nodes with native macOS editorial typography,
/// inline clickable links & file citations, and native LaTeX math formatting.
struct MarkdownBlockView: View {
    let blocks: [MarkdownBlock]
    var cwd: String = ""

    init(blocks: [MarkdownBlock], cwd: String = "") {
        self.blocks = blocks
        self.cwd = cwd
    }

    init(markdown: String, cwd: String = "") {
        self.blocks = MarkdownParser.parse(markdown)
        self.cwd = cwd
    }

    private enum RenderChunk {
        case prose([MarkdownBlock])
        case standalone(MarkdownBlock)
    }

    /// Groups consecutive prose blocks (headings, paragraphs, lists) into a single
    /// unified `AttributedString` `Text` view so users can drag-select continuously
    /// across paragraphs, headings, and list items while keeping clickable links & LaTeX.
    private var renderChunks: [RenderChunk] {
        var chunks: [RenderChunk] = []
        var currentProse: [MarkdownBlock] = []

        func flushProse() {
            if !currentProse.isEmpty {
                chunks.append(.prose(currentProse))
                currentProse.removeAll()
            }
        }

        for block in blocks {
            switch block {
            case .heading, .paragraph, .bulletList, .orderedList:
                currentProse.append(block)
            case .blockquote, .codeBlock, .mathBlock, .table, .horizontalRule:
                flushProse()
                chunks.append(.standalone(block))
            }
        }
        flushProse()
        return chunks
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            ForEach(Array(renderChunks.enumerated()), id: \.offset) { _, chunk in
                switch chunk {
                case .prose(let proseBlocks):
                    UnifiedProseText(blocks: proseBlocks, cwd: cwd)
                case .standalone(let block):
                    standaloneBlockView(block)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func standaloneBlockView(_ block: MarkdownBlock) -> some View {
        switch block {
        case .blockquote(let innerBlocks):
            HStack(alignment: .top, spacing: 12) {
                RoundedRectangle(cornerRadius: 1.5, style: .continuous)
                    .fill(Color.accentColor.opacity(0.75))
                    .frame(width: 3)
                MarkdownBlockView(blocks: innerBlocks, cwd: cwd)
                    .foregroundStyle(.secondary)
            }
            .padding(.vertical, 8)
            .padding(.horizontal, 12)
            .background(
                Color(nsColor: .quaternaryLabelColor).opacity(0.18),
                in: RoundedRectangle(cornerRadius: 8, style: .continuous)
            )

        case .codeBlock(let language, let code):
            CodeBlockView(language: language, code: code)

        case .mathBlock(let latex):
            DisplayMathView(latex: latex)

        case .table(let headers, let rows):
            TableBlockView(headers: headers, rows: rows, cwd: cwd)

        case .horizontalRule:
            Divider()
                .padding(.vertical, 6)

        case .heading, .paragraph, .bulletList, .orderedList:
            EmptyView()
        }
    }
}

/// Renders a contiguous run of headings, paragraphs, and lists inside ONE SwiftUI `Text`
/// so native macOS text selection flows continuously across all of them.
private struct UnifiedProseText: View {
    let blocks: [MarkdownBlock]
    let cwd: String

    var body: some View {
        Text(combinedAttributedString)
            .lineSpacing(5)
            .fixedSize(horizontal: false, vertical: true)
            .textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var combinedAttributedString: AttributedString {
        var result = AttributedString()
        for (idx, block) in blocks.enumerated() {
            if idx > 0 {
                var spacer = AttributedString("\n\n")
                spacer.font = .system(size: 8)
                result.append(spacer)
            }
            switch block {
            case .heading(let level, let text):
                let size: CGFloat = switch level {
                case 1: 20
                case 2: 17
                default: 15
                }
                result.append(
                    InlineMarkdownText.buildAttributedString(
                        from: text,
                        cwd: cwd,
                        fontSize: size,
                        weight: .semibold
                    )
                )

            case .paragraph(let text):
                result.append(
                    InlineMarkdownText.buildAttributedString(
                        from: text,
                        cwd: cwd,
                        fontSize: 14.5,
                        weight: .regular
                    )
                )

            case .bulletList(let items):
                for (i, item) in items.enumerated() {
                    if i > 0 {
                        result.append(AttributedString("\n"))
                    }
                    var bullet = AttributedString("  •  ")
                    bullet.font = .system(size: 14.5, weight: .bold)
                    bullet.foregroundColor = Color.accentColor.opacity(0.85)
                    result.append(bullet)
                    result.append(
                        InlineMarkdownText.buildAttributedString(
                            from: item,
                            cwd: cwd,
                            fontSize: 14.5,
                            weight: .regular
                        )
                    )
                }

            case .orderedList(let items):
                for (i, item) in items.enumerated() {
                    if i > 0 {
                        result.append(AttributedString("\n"))
                    }
                    var num = AttributedString("  \(i + 1).  ")
                    num.font = .system(size: 14, weight: .medium).monospacedDigit()
                    num.foregroundColor = .secondary
                    result.append(num)
                    result.append(
                        InlineMarkdownText.buildAttributedString(
                            from: item,
                            cwd: cwd,
                            fontSize: 14.5,
                            weight: .regular
                        )
                    )
                }

            case .blockquote, .codeBlock, .mathBlock, .table, .horizontalRule:
                break
            }
        }
        return result
    }
}

/// Renders inline Markdown (bold, italic, inline code, links), inline LaTeX math
/// (`$...$` / `\(...\)`), and clickable local file/PDF citations directly in prose.
struct InlineMarkdownText: View {
    let text: String
    var cwd: String = ""
    var fontSize: CGFloat = 14.5
    var weight: Font.Weight = .regular

    var body: some View {
        Text(Self.buildAttributedString(from: text, cwd: cwd, fontSize: fontSize, weight: weight))
    }

    static func buildAttributedString(
        from text: String,
        cwd: String,
        fontSize: CGFloat,
        weight: Font.Weight
    ) -> AttributedString {
        // Split inline LaTeX math spans (`$...$` and `\(...\)`) outside backticks
        // so math renders with native serif-italic & subscript/superscript baseline offsets.
        let segments = splitInlineMath(text)
        var combined = AttributedString()
        for seg in segments {
            switch seg {
            case .markdown(let md):
                combined.append(renderMarkdownSegment(md, cwd: cwd, fontSize: fontSize, weight: weight))
            case .math(let latex):
                combined.append(renderInlineMath(latex, fontSize: fontSize, weight: weight))
            }
        }
        return combined
    }

    private enum InlineSegment {
        case markdown(String)
        case math(String)
    }

    private static func splitInlineMath(_ input: String) -> [InlineSegment] {
        guard let regex = try? NSRegularExpression(
            pattern: #"`[^`\n]+`|\\\((.+?)\\\)|(?<!\\|\$)\$(?!\s|\$)([^$\n]+?)(?<!\s|\$)\$(?!\$)"#,
            options: []
        ) else {
            return [.markdown(input)]
        }
        let ns = input as NSString
        let matches = regex.matches(in: input, range: NSRange(location: 0, length: ns.length))
        guard !matches.isEmpty else { return [.markdown(input)] }

        var out: [InlineSegment] = []
        var cursor = 0
        for m in matches {
            let full = m.range(at: 0)
            if full.location > cursor {
                out.append(.markdown(ns.substring(with: NSRange(location: cursor, length: full.location - cursor))))
            }
            let raw = ns.substring(with: full)
            if raw.hasPrefix("`") {
                out.append(.markdown(raw))
            } else if m.range(at: 1).location != NSNotFound {
                out.append(.math(ns.substring(with: m.range(at: 1))))
            } else if m.range(at: 2).location != NSNotFound {
                out.append(.math(ns.substring(with: m.range(at: 2))))
            } else {
                out.append(.markdown(raw))
            }
            cursor = full.location + full.length
        }
        if cursor < ns.length {
            out.append(.markdown(ns.substring(from: cursor)))
        }
        return out
    }

    private static func renderInlineMath(_ latex: String, fontSize: CGFloat, weight: Font.Weight) -> AttributedString {
        let runs = LatexMath.inlineRuns(latex)
        var out = AttributedString()
        let baseSerif = Font.system(size: fontSize + 0.5, weight: weight, design: .serif)
        let scriptSize = max(9.5, fontSize * 0.72)
        let scriptSerif = Font.system(size: scriptSize, weight: weight, design: .serif)

        for run in runs {
            var part = AttributedString(run.text)
            switch run.role {
            case .variable:
                part.font = baseSerif.italic()
            case .roman:
                part.font = baseSerif
            case .sub:
                part.font = scriptSerif.italic()
                part.baselineOffset = -fontSize * 0.22
            case .sup:
                part.font = scriptSerif
                part.baselineOffset = fontSize * 0.34
            }
            out.append(part)
        }
        return out
    }

    private static func renderMarkdownSegment(
        _ segment: String,
        cwd: String,
        fontSize: CGFloat,
        weight: Font.Weight
    ) -> AttributedString {
        guard var attr = try? AttributedString(
            markdown: segment,
            options: AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        ) else {
            var fallback = AttributedString(segment)
            fallback.font = .system(size: fontSize, weight: weight)
            return fallback
        }

        let baseFont = Font.system(size: fontSize, weight: weight)
        let codeBg = Color(nsColor: .quaternaryLabelColor).opacity(0.32)
        let codeFont = Font.system(size: max(11.5, fontSize - 1.5), design: .monospaced)
        let linkColor = Color(nsColor: .linkColor)

        for run in attr.runs {
            if let intent = run.inlinePresentationIntent, intent.contains(.code) {
                attr[run.range].font = codeFont
                attr[run.range].backgroundColor = codeBg
            } else {
                var runFont = baseFont
                if let intent = run.inlinePresentationIntent {
                    if intent.contains(.stronglyEmphasized) {
                        runFont = Font.system(size: fontSize, weight: .semibold)
                    }
                    if intent.contains(.emphasized) {
                        runFont = runFont.italic()
                    }
                }
                attr[run.range].font = runFont
            }
            if run.link != nil {
                attr[run.range].foregroundColor = linkColor
                attr[run.range].underlineStyle = .single
            }
        }

        // Auto-linkify bare http(s) URLs (including those inside backticks from `/web`,
        // allowing apostrophes like Wikipedia's `Planck's_law` and balanced parens).
        let plain = String(attr.characters)
        let nsPlain = plain as NSString
        if let regex = try? NSRegularExpression(pattern: #"https?://[^\s<>\"`]+"#) {
            let matches = regex.matches(in: plain, range: NSRange(location: 0, length: nsPlain.length))
            for m in matches {
                var raw = nsPlain.substring(with: m.range)
                while let last = raw.last {
                    if ".,;:!?".contains(last) {
                        raw.removeLast()
                    } else if last == ")" && raw.filter({ $0 == "(" }).count < raw.filter({ $0 == ")" }).count {
                        raw.removeLast()
                    } else if last == "]" && raw.filter({ $0 == "[" }).count < raw.filter({ $0 == "]" }).count {
                        raw.removeLast()
                    } else {
                        break
                    }
                }
                guard let url = URL(string: raw),
                      let strRange = Range(NSRange(location: m.range.location, length: (raw as NSString).length), in: plain),
                      let attrStart = AttributedString.Index(strRange.lowerBound, within: attr),
                      let attrEnd = AttributedString.Index(strRange.upperBound, within: attr)
                else { continue }
                let range = attrStart..<attrEnd
                attr[range].link = url
                attr[range].foregroundColor = linkColor
                attr[range].underlineStyle = .single
                attr[range].backgroundColor = nil
            }
        }

        // Auto-linkify local file & PDF citations directly in prose (e.g. `FUB_Folien1.pdf p.18`)
        // so clicking the citation opens it in the side pane with no extra button row underneath.
        if !cwd.isEmpty {
            let citationMatches = CitationParser.matchRanges(in: plain, cwd: cwd)
            for item in citationMatches {
                guard let url = CitationParser.linkURL(for: item.ref),
                      let strRange = Range(item.range, in: plain),
                      let attrStart = AttributedString.Index(strRange.lowerBound, within: attr),
                      let attrEnd = AttributedString.Index(strRange.upperBound, within: attr)
                else { continue }
                let range = attrStart..<attrEnd
                // Don't overwrite an existing http(s) link
                if attr[range].link != nil { continue }
                attr[range].link = url
                attr[range].foregroundColor = linkColor
                attr[range].underlineStyle = .single
            }
        }

        return attr
    }
}

// MARK: - Native Centered Display Math Renderer (`$$...$$` / `\[...\]`)

private struct DisplayMathView: View {
    let latex: String

    var body: some View {
        let nodes = LatexMath.parseNodes(latex)
        ScrollView(.horizontal, showsIndicators: false) {
            MathSequenceView(nodes: nodes, fontSize: 17)
                .padding(.horizontal, 12)
                .padding(.vertical, 14)
                .frame(maxWidth: .infinity, alignment: .center)
        }
        .frame(maxWidth: .infinity)
    }
}

private struct MathSequenceView: View {
    let nodes: [MathNode]
    let fontSize: CGFloat

    var body: some View {
        HStack(alignment: .center, spacing: 1.5) {
            ForEach(Array(nodes.enumerated()), id: \.offset) { _, node in
                MathNodeView(node: node, fontSize: fontSize)
            }
        }
    }
}

private struct MathNodeView: View {
    let node: MathNode
    let fontSize: CGFloat

    var body: some View {
        switch node {
        case .variable(let s):
            Text(s)
                .font(.system(size: fontSize, design: .serif).italic())

        case .number(let s), .text(let s):
            Text(s)
                .font(.system(size: fontSize, design: .serif))

        case .operatorSymbol(let s):
            let padded = ["=", "+", "−", "±", "∓", "≤", "≥", "≠", "≈", "≡", "∝", "→", "←", "↔", "⇒", "⇔", "×"].contains(s)
            Text(s)
                .font(.system(size: fontSize, design: .serif))
                .padding(.horizontal, padded ? 4 : 0.5)

        case .group(let inner):
            MathSequenceView(nodes: inner, fontSize: fontSize)

        case .fraction(let num, let den):
            let childSize = max(11, fontSize * 0.80)
            VStack(spacing: 2) {
                MathSequenceView(nodes: num, fontSize: childSize)
                    .padding(.horizontal, 3)
                Rectangle()
                    .fill(Color.primary.opacity(0.85))
                    .frame(height: 0.9)
                MathSequenceView(nodes: den, fontSize: childSize)
                    .padding(.horizontal, 3)
            }
            .fixedSize()
            .padding(.horizontal, 3)

        case .script(let base, let sub, let sup):
            let scriptSize = max(9.5, fontSize * 0.68)
            HStack(alignment: .center, spacing: 0.5) {
                MathNodeView(node: base, fontSize: fontSize)
                VStack(alignment: .leading, spacing: 0) {
                    if let sup {
                        MathSequenceView(nodes: sup, fontSize: scriptSize)
                            .offset(y: -fontSize * 0.14)
                    }
                    if let sub {
                        MathSequenceView(nodes: sub, fontSize: scriptSize)
                            .offset(y: fontSize * 0.14)
                    }
                }
            }

        case .sqrt(let body):
            HStack(alignment: .center, spacing: 0) {
                Text("√")
                    .font(.system(size: fontSize * 1.1, design: .serif))
                VStack(spacing: 0) {
                    Rectangle()
                        .fill(Color.primary.opacity(0.85))
                        .frame(height: 0.85)
                    MathSequenceView(nodes: body, fontSize: fontSize * 0.92)
                        .padding(.horizontal, 2)
                }
                .fixedSize()
            }

        case .largeOp(let symbol, let sub, let sup):
            let limitSize = max(9.5, fontSize * 0.65)
            VStack(spacing: 0) {
                if let sup {
                    MathSequenceView(nodes: sup, fontSize: limitSize)
                }
                Text(symbol)
                    .font(.system(size: symbol == "lim" ? fontSize : fontSize * 1.45, design: .serif))
                if let sub {
                    MathSequenceView(nodes: sub, fontSize: limitSize)
                }
            }
            .padding(.horizontal, 3)

        case .accent(let mark, let body):
            VStack(spacing: -fontSize * 0.35) {
                Text(mark)
                    .font(.system(size: fontSize * 0.72, design: .serif))
                MathSequenceView(nodes: body, fontSize: fontSize)
            }
        }
    }
}

// MARK: - Fenced Code Block

private struct CodeBlockView: View {
    let language: String?
    let code: String

    @State private var copied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text(language?.isEmpty == false ? language! : "code")
                    .font(.system(size: 11, weight: .medium, design: .monospaced))
                    .foregroundStyle(.secondary)

                Spacer()

                Button {
                    copyToPasteboard(code)
                    withAnimation(.easeOut(duration: 0.15)) {
                        copied = true
                    }
                    Task { @MainActor in
                        try? await Task.sleep(for: .seconds(1.6))
                        withAnimation(.easeOut(duration: 0.15)) {
                            copied = false
                        }
                    }
                } label: {
                    Label(copied ? "Copied" : "Copy", systemImage: copied ? "checkmark" : "doc.on.doc")
                        .foregroundStyle(copied ? Color.green : Color.secondary)
                }
                .buttonStyle(.accessoryBarAction)
                .controlSize(.small)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 6)

            Divider()
                .opacity(0.6)

            ScrollView(.horizontal, showsIndicators: true) {
                Text(code)
                    .font(.system(size: 12.5, design: .monospaced))
                    .lineSpacing(3.5)
                    .textSelection(.enabled)
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .background(
            Color(nsColor: .quaternaryLabelColor).opacity(0.22),
            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
        )
    }

    private func copyToPasteboard(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }
}

// MARK: - GFM Table Block

private struct TableBlockView: View {
    let headers: [String]
    let rows: [[String]]
    var cwd: String = ""

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            Grid(alignment: .leading, horizontalSpacing: 16, verticalSpacing: 8) {
                if !headers.isEmpty {
                    GridRow {
                        ForEach(Array(headers.enumerated()), id: \.offset) { _, h in
                            InlineMarkdownText(text: h, cwd: cwd, fontSize: 13.5, weight: .semibold)
                        }
                    }
                    Divider()
                }
                ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                    GridRow {
                        ForEach(Array(row.enumerated()), id: \.offset) { _, cell in
                            InlineMarkdownText(text: cell, cwd: cwd, fontSize: 13.5)
                        }
                    }
                }
            }
            .padding(12)
        }
        .background(
            Color(nsColor: .quaternaryLabelColor).opacity(0.2),
            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
        )
    }
}

// MARK: - Highlighted `Next:` Callout

struct NextCalloutView: View {
    let text: String
    var cwd: String = ""

    var body: some View {
        HStack(alignment: .top, spacing: 11) {
            RoundedRectangle(cornerRadius: 1.5, style: .continuous)
                .fill(Color.accentColor)
                .frame(width: 3)

            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 5) {
                    Image(systemName: "arrow.right.circle.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(Color.accentColor)
                    Text("NEXT")
                        .font(.system(size: 10.5, weight: .semibold))
                        .tracking(0.6)
                        .foregroundStyle(Color.accentColor)
                }

                InlineMarkdownText(text: text, cwd: cwd, fontSize: 14)
                    .lineSpacing(4)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.vertical, 10)
        .padding(.horizontal, 12)
        .background(
            Color.accentColor.opacity(0.08),
            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
        )
    }
}
