import Foundation

/// A single item inside an ordered Markdown list.
public struct OrderedListItem: Equatable, Hashable, Sendable {
    public let number: Int
    public let text: String

    public init(number: Int, text: String) {
        self.number = number
        self.text = text
    }
}

/// Block-level AST node produced by `MarkdownParser`.
public enum MarkdownBlock: Equatable, Hashable, Sendable {
    case heading(level: Int, text: String)
    case paragraph(String)
    case bulletList([String])
    case orderedList([OrderedListItem])
    case blockquote([MarkdownBlock])
    case codeBlock(language: String?, code: String)
    case horizontalRule
}

/// Result of parsing an assistant reply, separating any trailing `Next:` callout.
public struct ParsedReply: Equatable, Hashable, Sendable {
    public let blocks: [MarkdownBlock]
    public let nextCallout: String?

    public init(blocks: [MarkdownBlock], nextCallout: String?) {
        self.blocks = blocks
        self.nextCallout = nextCallout
    }
}

/// Lightweight, pure-Swift block-level Markdown parser tailored for Pathfinder threads.
public enum MarkdownParser {
    /// Parse Markdown text into block-level elements.
    public static func parse(_ markdown: String) -> [MarkdownBlock] {
        let normalized = markdown
            .replacingOccurrences(of: "\r\n", with: "\n")
            .replacingOccurrences(of: "\r", with: "\n")
        let lines = normalized.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        return parseLines(lines)
    }

    /// Parse an assistant reply and extract a trailing `Next:` callout if present.
    public static func parseReply(_ markdown: String) -> ParsedReply {
        var blocks = parse(markdown)
        guard let last = blocks.last, case .paragraph(let paragraphText) = last else {
            return ParsedReply(blocks: blocks, nextCallout: nil)
        }

        // Case 1: Entire final paragraph is a `Next:` callout.
        if let callout = extractNextPrefix(from: paragraphText) {
            blocks.removeLast()
            return ParsedReply(blocks: blocks, nextCallout: callout)
        }

        // Case 2: Final line of the final paragraph starts with `Next:`.
        let lines = paragraphText.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        if lines.count > 1, let lastLine = lines.last, let callout = extractNextPrefix(from: lastLine) {
            let remaining = lines.dropLast().joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
            blocks.removeLast()
            if !remaining.isEmpty {
                blocks.append(.paragraph(remaining))
            }
            return ParsedReply(blocks: blocks, nextCallout: callout)
        }

        return ParsedReply(blocks: blocks, nextCallout: nil)
    }

    // MARK: - Block Parsing

    private static func parseLines(_ lines: [String]) -> [MarkdownBlock] {
        var blocks: [MarkdownBlock] = []
        var i = 0
        let count = lines.count

        while i < count {
            let line = lines[i]

            // Skip blank lines
            if line.trimmingCharacters(in: .whitespaces).isEmpty {
                i += 1
                continue
            }

            // 1. Fenced code block (``` or ~~~)
            if let fence = parseFenceOpen(line) {
                var codeLines: [String] = []
                i += 1
                while i < count {
                    if isFenceClose(lines[i], char: fence.char, minLength: fence.length) {
                        i += 1
                        break
                    }
                    codeLines.append(lines[i])
                    i += 1
                }
                let code = codeLines.joined(separator: "\n")
                blocks.append(.codeBlock(language: fence.language, code: code))
                continue
            }

            // 2. Horizontal rule (---, ***, ___) — check before bullet lists
            if isHorizontalRule(line) {
                blocks.append(.horizontalRule)
                i += 1
                continue
            }

            // 3. ATX Heading (# .. ######)
            if let heading = parseHeading(line) {
                blocks.append(.heading(level: heading.level, text: heading.text))
                i += 1
                continue
            }

            // 4. Blockquote (> ...)
            if isBlockquoteLine(line) {
                var innerLines: [String] = []
                while i < count, isBlockquoteLine(lines[i]) {
                    innerLines.append(stripBlockquotePrefix(lines[i]))
                    i += 1
                }
                let nested = parseLines(innerLines)
                if !nested.isEmpty {
                    blocks.append(.blockquote(nested))
                }
                continue
            }

            // 5. Unordered bullet list (-, *, +)
            if parseBulletItem(line) != nil {
                var items: [String] = []
                while i < count, let itemText = parseBulletItem(lines[i]) {
                    var current = itemText
                    i += 1
                    // Continuation lines indented under the list item
                    while i < count, isListContinuation(lines[i]) {
                        current += "\n" + lines[i].trimmingCharacters(in: .whitespaces)
                        i += 1
                    }
                    items.append(current)
                }
                blocks.append(.bulletList(items))
                continue
            }

            // 6. Ordered list (1. or 1))
            if parseOrderedItem(line) != nil {
                var items: [OrderedListItem] = []
                while i < count, let item = parseOrderedItem(lines[i]) {
                    var current = item.text
                    i += 1
                    while i < count, isListContinuation(lines[i]) {
                        current += "\n" + lines[i].trimmingCharacters(in: .whitespaces)
                        i += 1
                    }
                    items.append(OrderedListItem(number: item.number, text: current))
                }
                blocks.append(.orderedList(items))
                continue
            }

            // 7. Paragraph: collect until blank line or another block starter
            var paraLines: [String] = [line]
            i += 1
            while i < count {
                let next = lines[i]
                if next.trimmingCharacters(in: .whitespaces).isEmpty
                    || startsNewBlock(next)
                {
                    break
                }
                paraLines.append(next)
                i += 1
            }
            let text = paraLines.joined(separator: "\n")
            blocks.append(.paragraph(text))
        }

        return blocks
    }

    // MARK: - Line Recognizers

    private static func startsNewBlock(_ line: String) -> Bool {
        parseFenceOpen(line) != nil
            || isHorizontalRule(line)
            || parseHeading(line) != nil
            || isBlockquoteLine(line)
            || parseBulletItem(line) != nil
            || parseOrderedItem(line) != nil
    }

    private struct FenceInfo {
        let char: Character
        let length: Int
        let language: String?
    }

    private static func parseFenceOpen(_ line: String) -> FenceInfo? {
        let leadingSpaces = line.prefix { $0 == " " }.count
        guard leadingSpaces <= 3 else { return nil }
        let rest = line.dropFirst(leadingSpaces)
        guard let first = rest.first, first == "`" || first == "~" else { return nil }

        let fenceLen = rest.prefix { $0 == first }.count
        guard fenceLen >= 3 else { return nil }

        let afterFence = rest.dropFirst(fenceLen).trimmingCharacters(in: .whitespaces)
        // Backtick info strings cannot contain backticks (CommonMark)
        if first == "`", afterFence.contains("`") {
            return nil
        }
        let lang = afterFence.split(separator: " ").first.map(String.init)
        return FenceInfo(
            char: first,
            length: fenceLen,
            language: (lang?.isEmpty == false) ? lang : nil
        )
    }

    private static func isFenceClose(_ line: String, char: Character, minLength: Int) -> Bool {
        let leadingSpaces = line.prefix { $0 == " " }.count
        guard leadingSpaces <= 3 else { return false }
        let rest = line.dropFirst(leadingSpaces)
        let run = rest.prefix { $0 == char }.count
        guard run >= minLength else { return false }
        return rest.dropFirst(run).trimmingCharacters(in: .whitespaces).isEmpty
    }

    private static func isHorizontalRule(_ line: String) -> Bool {
        let leadingSpaces = line.prefix { $0 == " " }.count
        guard leadingSpaces <= 3 else { return false }
        let compact = line.dropFirst(leadingSpaces).filter { $0 != " " && $0 != "\t" }
        guard compact.count >= 3, let first = compact.first else { return false }
        guard first == "-" || first == "*" || first == "_" else { return false }
        return compact.allSatisfy { $0 == first }
    }

    private static func parseHeading(_ line: String) -> (level: Int, text: String)? {
        let leadingSpaces = line.prefix { $0 == " " }.count
        guard leadingSpaces <= 3 else { return nil }
        let rest = line.dropFirst(leadingSpaces)
        let hashes = rest.prefix { $0 == "#" }.count
        guard (1...6).contains(hashes) else { return nil }
        let afterHashes = rest.dropFirst(hashes)
        guard let firstAfter = afterHashes.first, firstAfter == " " || firstAfter == "\t" else {
            return nil
        }
        var content = afterHashes.trimmingCharacters(in: .whitespaces)
        // Strip optional closing ` ###`
        if content.hasSuffix("#") {
            let withoutTrailingHashes = content.reversed().drop { $0 == "#" }
            if withoutTrailingHashes.isEmpty {
                content = ""
            } else if withoutTrailingHashes.first == " " || withoutTrailingHashes.first == "\t" {
                content = String(withoutTrailingHashes.reversed()).trimmingCharacters(in: .whitespaces)
            }
        }
        return (hashes, content)
    }

    private static func isBlockquoteLine(_ line: String) -> Bool {
        let leadingSpaces = line.prefix { $0 == " " }.count
        guard leadingSpaces <= 3 else { return false }
        return line.dropFirst(leadingSpaces).first == ">"
    }

    private static func stripBlockquotePrefix(_ line: String) -> String {
        let leadingSpaces = line.prefix { $0 == " " }.count
        var rest = line.dropFirst(leadingSpaces + 1) // drop `>`
        if rest.first == " " {
            rest = rest.dropFirst()
        }
        return String(rest)
    }

    private static func parseBulletItem(_ line: String) -> String? {
        let leadingSpaces = line.prefix { $0 == " " }.count
        guard leadingSpaces <= 3 else { return nil }
        let rest = line.dropFirst(leadingSpaces)
        guard let marker = rest.first, marker == "-" || marker == "*" || marker == "+" else {
            return nil
        }
        let afterMarker = rest.dropFirst()
        guard let space = afterMarker.first, space == " " || space == "\t" else {
            return nil
        }
        return afterMarker.dropFirst().trimmingCharacters(in: .whitespaces)
    }

    private static func parseOrderedItem(_ line: String) -> OrderedListItem? {
        let leadingSpaces = line.prefix { $0 == " " }.count
        guard leadingSpaces <= 3 else { return nil }
        let rest = line.dropFirst(leadingSpaces)
        let digits = rest.prefix { $0.isASCII && $0.isNumber }
        guard !digits.isEmpty, digits.count <= 9, let num = Int(digits) else { return nil }
        let afterDigits = rest.dropFirst(digits.count)
        guard let punct = afterDigits.first, punct == "." || punct == ")" else { return nil }
        let afterPunct = afterDigits.dropFirst()
        guard let space = afterPunct.first, space == " " || space == "\t" else { return nil }
        let text = afterPunct.dropFirst().trimmingCharacters(in: .whitespaces)
        return OrderedListItem(number: num, text: text)
    }

    private static func isListContinuation(_ line: String) -> Bool {
        guard !line.trimmingCharacters(in: .whitespaces).isEmpty else { return false }
        let leadingSpaces = line.prefix { $0 == " " }.count
        guard leadingSpaces >= 2 || line.first == "\t" else { return false }
        return !startsNewBlock(line)
    }

    /// Extracts the body of a `Next:` callout line (supports `Next:`, `**Next:**`, `**Next**:`).
    private static func extractNextPrefix(from text: String) -> String? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let prefixes = ["**Next:**", "**Next**:", "Next:"]
        for prefix in prefixes {
            if trimmed.hasPrefix(prefix) {
                let body = trimmed.dropFirst(prefix.count).trimmingCharacters(in: .whitespaces)
                return body.isEmpty ? nil : body
            }
        }
        return nil
    }
}
