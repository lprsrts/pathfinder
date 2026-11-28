import Foundation

public enum MarkdownBlock: Equatable, Sendable {
    case heading(level: Int, text: String)
    case paragraph(String)
    case bulletList([String])
    case orderedList([String])
    case blockquote([MarkdownBlock])
    case codeBlock(language: String?, code: String)
    case mathBlock(String)
    case table(headers: [String], rows: [[String]])
    case horizontalRule
}

public struct ParsedReply: Equatable, Sendable {
    public let blocks: [MarkdownBlock]
    public let nextCallout: String?

    public init(blocks: [MarkdownBlock], nextCallout: String? = nil) {
        self.blocks = blocks
        self.nextCallout = nextCallout
    }
}

/// Native Apple `Foundation` CommonMark/GFM Markdown parser built on
/// `AttributedString(markdown:options: .init(interpretedSyntax: .full))`
/// and `PresentationIntent`.
public enum MarkdownParser {
    public static func parse(_ markdown: String) -> [MarkdownBlock] {
        // Split out display math blocks (`$$...$$` and `\[...\]`) outside fenced code blocks
        // so Foundation's CommonMark parser never strips LaTeX backslashes or underscores.
        let segments = splitDisplayMath(closeUnclosedFenceIfNeeded(markdown))
        var result: [MarkdownBlock] = []
        for segment in segments {
            switch segment {
            case .math(let latex):
                let trimmed = latex.trimmingCharacters(in: .whitespacesAndNewlines)
                if !trimmed.isEmpty {
                    result.append(.mathBlock(trimmed))
                }
            case .markdown(let chunk):
                result.append(contentsOf: parseMarkdownChunk(chunk))
            }
        }
        return result
    }

    private enum TopSegment {
        case markdown(String)
        case math(String)
    }

    private static func splitDisplayMath(_ input: String) -> [TopSegment] {
        let lines = input.components(separatedBy: "\n")
        var segments: [TopSegment] = []
        var mdLines: [String] = []
        var inFence = false
        var mathMode: String? // "$$" or "\\["
        var mathLines: [String] = []

        func flushMD() {
            let joined = mdLines.joined(separator: "\n")
            if !joined.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                segments.append(.markdown(joined))
            }
            mdLines.removeAll()
        }

        for line in lines {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if mathMode == nil && trimmed.hasPrefix("```") {
                inFence.toggle()
                mdLines.append(line)
                continue
            }
            if inFence {
                mdLines.append(line)
                continue
            }

            if let mode = mathMode {
                let closer = mode == "$$" ? "$$" : "\\]"
                if trimmed == closer || trimmed.hasSuffix(closer) {
                    let body = trimmed == closer ? "" : String(trimmed.dropLast(closer.count))
                    if !body.isEmpty { mathLines.append(body) }
                    segments.append(.math(mathLines.joined(separator: "\n")))
                    mathLines.removeAll()
                    mathMode = nil
                } else {
                    mathLines.append(line)
                }
                continue
            }

            // Single-line `$$ ... $$`
            if trimmed.hasPrefix("$$") && trimmed.hasSuffix("$$") && trimmed.count > 4 {
                flushMD()
                let inner = String(trimmed.dropFirst(2).dropLast(2))
                segments.append(.math(inner))
                continue
            }
            // Single-line `\[ ... \]`
            if trimmed.hasPrefix("\\[") && trimmed.hasSuffix("\\]") && trimmed.count > 4 {
                flushMD()
                let inner = String(trimmed.dropFirst(2).dropLast(2))
                segments.append(.math(inner))
                continue
            }
            // Multi-line opening `$$` or `\[`
            if trimmed == "$$" || trimmed.hasPrefix("$$") && !trimmed.dropFirst(2).contains("$$") {
                flushMD()
                mathMode = "$$"
                let rest = String(trimmed.dropFirst(2)).trimmingCharacters(in: .whitespaces)
                if !rest.isEmpty { mathLines.append(rest) }
                continue
            }
            if trimmed == "\\[" || trimmed.hasPrefix("\\[") && !trimmed.dropFirst(2).contains("\\]") {
                flushMD()
                mathMode = "\\["
                let rest = String(trimmed.dropFirst(2)).trimmingCharacters(in: .whitespaces)
                if !rest.isEmpty { mathLines.append(rest) }
                continue
            }

            mdLines.append(line)
        }

        if mathMode != nil && !mathLines.isEmpty {
            segments.append(.math(mathLines.joined(separator: "\n")))
        }
        flushMD()
        return segments
    }

    private static func parseMarkdownChunk(_ chunk: String) -> [MarkdownBlock] {
        // Protect inline LaTeX spans (`$...$` and `\(...\)`) from Foundation's CommonMark
        // parser so underscores (`v_n(t)`) and backslashes (`\frac`) survive intact.
        let (protected, placeholders) = protectInlineMath(chunk)

        let options = AttributedString.MarkdownParsingOptions(
            allowsExtendedAttributes: false,
            interpretedSyntax: .full,
            failurePolicy: .returnPartiallyParsedIfPossible
        )
        guard let attributed = try? AttributedString(markdown: protected, options: options) else {
            let trimmed = chunk.trimmingCharacters(in: .whitespacesAndNewlines)
            return trimmed.isEmpty ? [] : [.paragraph(trimmed)]
        }

        let blocks = extractBlocks(from: attributed)
        guard !placeholders.isEmpty else { return blocks }
        return blocks.map { restoreInlineMath($0, placeholders: placeholders) }
    }

    private static func protectInlineMath(_ input: String) -> (String, [String: String]) {
        // Match `$...$` (not `$$`, non-empty, no newlines, not starting/ending with space)
        // or `\(...\)` outside inline backtick code spans.
        guard let regex = try? NSRegularExpression(
            pattern: #"`[^`\n]+`|\\\((.+?)\\\)|(?<!\\|\$)\$(?!\s|\$)([^$\n]+?)(?<!\s|\$)\$(?!\$)"#,
            options: []
        ) else {
            return (input, [:])
        }
        let ns = input as NSString
        let matches = regex.matches(in: input, range: NSRange(location: 0, length: ns.length))
        guard !matches.isEmpty else { return (input, [:]) }

        var out = ""
        var cursor = 0
        var map: [String: String] = [:]
        var idx = 0

        for m in matches {
            let full = m.range(at: 0)
            out += ns.substring(with: NSRange(location: cursor, length: full.location - cursor))
            let raw = ns.substring(with: full)
            if raw.hasPrefix("`") {
                out += raw
            } else {
                let token = "PFMATHTOKEN\(idx)END"
                idx += 1
                map[token] = raw
                out += token
            }
            cursor = full.location + full.length
        }
        out += ns.substring(from: cursor)
        return (out, map)
    }

    private static func restoreInlineMath(_ block: MarkdownBlock, placeholders: [String: String]) -> MarkdownBlock {
        func restore(_ s: String) -> String {
            var res = s
            for (k, v) in placeholders {
                res = res.replacingOccurrences(of: k, with: v)
            }
            return res
        }
        switch block {
        case .heading(let level, let text): return .heading(level: level, text: restore(text))
        case .paragraph(let text): return .paragraph(restore(text))
        case .bulletList(let items): return .bulletList(items.map(restore))
        case .orderedList(let items): return .orderedList(items.map(restore))
        case .blockquote(let inner): return .blockquote(inner.map { restoreInlineMath($0, placeholders: placeholders) })
        case .codeBlock: return block
        case .mathBlock: return block
        case .table(let h, let r): return .table(headers: h.map(restore), rows: r.map { $0.map(restore) })
        case .horizontalRule: return .horizontalRule
        }
    }

    /// Parses a Pathfinder assistant reply and extracts a trailing `Next: ...`
    /// line or paragraph (outside fenced code blocks) so the UI can highlight it distinctly.
    public static func parseReply(_ markdown: String) -> ParsedReply {
        let lines = markdown.components(separatedBy: "\n")
        // Track whether the final non-empty line is inside a fenced code block.
        var inFence = false
        var lastNonEmptyIdx: Int?
        var lastLineInFence = false
        for (idx, line) in lines.enumerated() {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("```") {
                inFence.toggle()
            }
            if !trimmed.isEmpty {
                lastNonEmptyIdx = idx
                lastLineInFence = inFence
            }
        }

        if let idx = lastNonEmptyIdx, !lastLineInFence {
            let trimmed = lines[idx].trimmingCharacters(in: .whitespaces)
            if let extracted = extractNextPrefix(from: trimmed) {
                let body = lines[..<idx].joined(separator: "\n")
                return ParsedReply(blocks: parse(body), nextCallout: extracted)
            }
        }

        return ParsedReply(blocks: parse(markdown), nextCallout: nil)
    }

    // MARK: - PresentationIntent Extraction

    private struct RawLeaf {
        let intent: PresentationIntent?
        let markdownText: String
    }

    private static func extractBlocks(from attributed: AttributedString) -> [MarkdownBlock] {
        // Group consecutive runs by their full `PresentationIntent` identity chain.
        var leaves: [RawLeaf] = []
        var currentIntent: PresentationIntent?
        var currentText = ""

        func flushLeaf() {
            guard !currentText.isEmpty || currentIntent != nil else { return }
            leaves.append(RawLeaf(intent: currentIntent, markdownText: currentText))
            currentText = ""
            currentIntent = nil
        }

        for run in attributed.runs {
            let intent = run.presentationIntent
            let piece = reconstructInlineMarkdown(attributed[run.range], run: run)
            if leaves.isEmpty && currentText.isEmpty && currentIntent == nil {
                currentIntent = intent
                currentText = piece
            } else if intent == currentIntent {
                currentText += piece
            } else {
                flushLeaf()
                currentIntent = intent
                currentText = piece
            }
        }
        flushLeaf()

        return buildBlocks(from: leaves)
    }

    private static func buildBlocks(from leaves: [RawLeaf]) -> [MarkdownBlock] {
        var blocks: [MarkdownBlock] = []
        var i = 0

        while i < leaves.count {
            let leaf = leaves[i]
            guard let intent = leaf.intent, !intent.components.isEmpty else {
                let t = leaf.markdownText.trimmingCharacters(in: .whitespacesAndNewlines)
                if !t.isEmpty { blocks.append(.paragraph(t)) }
                i += 1
                continue
            }

            // Outermost block component is the LAST element in `intent.components`
            // (Foundation orders components innermost -> outermost).
            let outermost = intent.components.last!

            switch outermost.kind {
            case .header(let level):
                let t = leaf.markdownText.trimmingCharacters(in: .whitespacesAndNewlines)
                if !t.isEmpty {
                    blocks.append(.heading(level: min(3, max(1, level)), text: t))
                }
                i += 1

            case .thematicBreak:
                blocks.append(.horizontalRule)
                i += 1

            case .codeBlock(let lang):
                // Collect any adjacent leaves with the same codeBlock identity
                var code = leaf.markdownText
                let targetId = outermost.identity
                i += 1
                while i < leaves.count,
                      leaves[i].intent?.components.last?.identity == targetId
                {
                    code += leaves[i].markdownText
                    i += 1
                }
                if code.hasSuffix("\n") { code.removeLast() }
                let cleanLang = lang?.trimmingCharacters(in: .whitespacesAndNewlines)
                blocks.append(.codeBlock(language: cleanLang?.isEmpty == false ? cleanLang : nil, code: code))

            case .blockQuote:
                let quoteId = outermost.identity
                var innerLeaves: [RawLeaf] = []
                while i < leaves.count,
                      let comps = leaves[i].intent?.components,
                      comps.last?.identity == quoteId
                {
                    let stripped = Array(comps.dropLast())
                    let innerIntent = stripped.isEmpty ? nil : PresentationIntent(types: stripped)
                    innerLeaves.append(RawLeaf(intent: innerIntent, markdownText: leaves[i].markdownText))
                    i += 1
                }
                let innerBlocks = buildBlocks(from: innerLeaves)
                if !innerBlocks.isEmpty {
                    blocks.append(.blockquote(innerBlocks))
                }

            case .unorderedList, .orderedList:
                let isOrdered: Bool = if case .orderedList = outermost.kind { true } else { false }
                let listId = outermost.identity
                var items: [String] = []
                while i < leaves.count,
                      let comps = leaves[i].intent?.components,
                      comps.last?.identity == listId
                {
                    // Find the listItem component right inside this list
                    let listItemId = comps.dropLast().last?.identity
                    var itemParts: [String] = []
                    while i < leaves.count,
                          let c2 = leaves[i].intent?.components,
                          c2.last?.identity == listId,
                          c2.dropLast().last?.identity == listItemId
                    {
                        let txt = leaves[i].markdownText.trimmingCharacters(in: .whitespacesAndNewlines)
                        if !txt.isEmpty { itemParts.append(txt) }
                        i += 1
                    }
                    let joined = itemParts.joined(separator: "\n")
                    if !joined.isEmpty { items.append(joined) }
                }
                if !items.isEmpty {
                    blocks.append(isOrdered ? .orderedList(items) : .bulletList(items))
                }

            case .table:
                let tableId = outermost.identity
                var headers: [String] = []
                var rows: [[String]] = []
                while i < leaves.count,
                      let comps = leaves[i].intent?.components,
                      comps.last?.identity == tableId
                {
                    let isHeader = comps.contains {
                        if case .tableHeaderRow = $0.kind { return true }
                        return false
                    }
                    let rowId = comps.first {
                        switch $0.kind {
                        case .tableHeaderRow, .tableRow: return true
                        default: return false
                        }
                    }?.identity
                    var cells: [String] = []
                    while i < leaves.count,
                          let c2 = leaves[i].intent?.components,
                          c2.last?.identity == tableId,
                          c2.first(where: {
                              switch $0.kind {
                              case .tableHeaderRow, .tableRow: return true
                              default: return false
                              }
                          })?.identity == rowId
                    {
                        cells.append(leaves[i].markdownText.trimmingCharacters(in: .whitespacesAndNewlines))
                        i += 1
                    }
                    if isHeader {
                        headers = cells
                    } else if !cells.isEmpty {
                        rows.append(cells)
                    }
                }
                if !headers.isEmpty || !rows.isEmpty {
                    blocks.append(.table(headers: headers, rows: rows))
                }

            default:
                let t = leaf.markdownText.trimmingCharacters(in: .whitespacesAndNewlines)
                if !t.isEmpty {
                    blocks.append(.paragraph(t))
                }
                i += 1
            }
        }

        return blocks
    }

    private static func reconstructInlineMarkdown(
        _ slice: AttributedSubstring,
        run: AttributedString.Runs.Run
    ) -> String {
        let raw = String(slice.characters)
        // Inside code blocks, preserve raw verbatim text without inline markdown wrapping.
        if let intent = run.presentationIntent,
           intent.components.contains(where: { if case .codeBlock = $0.kind { return true }; return false })
        {
            return raw
        }

        var out = raw
        if let inline = run.inlinePresentationIntent {
            if inline.contains(.code) {
                out = "`\(out)`"
            } else {
                if inline.contains(.stronglyEmphasized) {
                    out = "**\(out)**"
                }
                if inline.contains(.emphasized) {
                    out = "*\(out)*"
                }
                if inline.contains(.strikethrough) {
                    out = "~~\(out)~~"
                }
            }
        }
        if let link = run.link {
            out = "[\(out)](\(link.absoluteString))"
        }
        return out
    }

    private static func closeUnclosedFenceIfNeeded(_ text: String) -> String {
        var openFenceCount = 0
        for line in text.components(separatedBy: "\n") {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("```") {
                openFenceCount += 1
            }
        }
        if openFenceCount % 2 == 1 {
            return text + "\n```"
        }
        return text
    }

    private static func extractNextPrefix(from text: String) -> String? {
        for prefix in ["**Next:**", "**Next**:", "Next:"] {
            if text.hasPrefix(prefix) {
                let rest = text.dropFirst(prefix.count).trimmingCharacters(in: .whitespacesAndNewlines)
                if !rest.isEmpty { return rest }
            }
        }
        return nil
    }
}
