import AppKit
import PathfinderCore
import SwiftUI

/// Renders block-level Markdown AST nodes with native macOS editorial typography.
struct MarkdownBlockView: View {
    let blocks: [MarkdownBlock]
    @Environment(\.colorScheme) private var colorScheme

    init(blocks: [MarkdownBlock]) {
        self.blocks = blocks
    }

    init(markdown: String) {
        self.blocks = MarkdownParser.parse(markdown)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 11) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { index, block in
                blockView(block, isFirst: index == 0)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func blockView(_ block: MarkdownBlock, isFirst: Bool) -> some View {
        switch block {
        case .heading(let level, let text):
            headingView(level: level, text: text, isFirst: isFirst)

        case .paragraph(let text):
            InlineMarkdownText(text: text, fontSize: 14)
                .lineSpacing(4.5)
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)

        case .bulletList(let items):
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                    HStack(alignment: .firstTextBaseline, spacing: 10) {
                        Text("•")
                            .font(.system(size: 14, weight: .semibold))
                            .foregroundStyle(.secondary)
                            .frame(width: 10, alignment: .center)
                        InlineMarkdownText(text: item, fontSize: 14)
                            .lineSpacing(4)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                    }
                }
            }

        case .orderedList(let items):
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(items.enumerated()), id: \.offset) { idx, item in
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text("\(idx + 1).")
                            .font(.system(size: 13.5).monospacedDigit())
                            .foregroundStyle(.secondary)
                            .frame(minWidth: 22, alignment: .trailing)
                        InlineMarkdownText(text: item, fontSize: 14)
                            .lineSpacing(4)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                    }
                }
            }

        case .blockquote(let innerBlocks):
            HStack(alignment: .top, spacing: 12) {
                RoundedRectangle(cornerRadius: 1.5, style: .continuous)
                    .fill(Color.accentColor.opacity(colorScheme == .dark ? 0.78 : 0.68))
                    .frame(width: 3)
                MarkdownBlockView(blocks: innerBlocks)
                    .foregroundStyle(.primary.opacity(0.92))
            }
            .padding(.vertical, 9)
            .padding(.horizontal, 12)
            .background(
                colorScheme == .dark
                    ? Color.white.opacity(0.035)
                    : Color.black.opacity(0.025),
                in: RoundedRectangle(cornerRadius: 8, style: .continuous)
            )

        case .codeBlock(let language, let code):
            CodeBlockView(language: language, code: code)

        case .table(let headers, let rows):
            TableBlockView(headers: headers, rows: rows)

        case .horizontalRule:
            Rectangle()
                .fill(Color.primary.opacity(colorScheme == .dark ? 0.12 : 0.09))
                .frame(height: 1)
                .padding(.vertical, 6)
        }
    }

    @ViewBuilder
    private func headingView(level: Int, text: String, isFirst: Bool) -> some View {
        let fontSize: CGFloat = switch level {
        case 1: 19
        case 2: 16.5
        default: 14.5
        }
        let topPadding: CGFloat = if isFirst {
            0
        } else {
            switch level {
            case 1: 8
            case 2: 6
            default: 4
            }
        }
        InlineMarkdownText(text: text, fontSize: fontSize, weight: .semibold)
            .tracking(level <= 2 ? -0.15 : 0)
            .fixedSize(horizontal: false, vertical: true)
            .textSelection(.enabled)
            .padding(.top, topPadding)
    }
}

/// Renders inline Markdown (bold, italic, inline code, links) with crisp code-span styling.
struct InlineMarkdownText: View {
    let text: String
    var fontSize: CGFloat = 14
    var weight: Font.Weight = .regular

    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        Text(attributedString)
            .font(.system(size: fontSize, weight: weight))
    }

    private var attributedString: AttributedString {
        guard var attr = try? AttributedString(
            markdown: text,
            options: AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        ) else {
            return AttributedString(text)
        }

        let codeBg = colorScheme == .dark
            ? Color.white.opacity(0.09)
            : Color.black.opacity(0.055)
        let codeFont = Font.system(size: max(11.5, fontSize - 1.5), design: .monospaced)
        let linkColor = colorScheme == .dark
            ? Color(red: 0.42, green: 0.68, blue: 0.98)
            : Color(red: 0.08, green: 0.42, blue: 0.84)

        for run in attr.runs {
            if let intent = run.inlinePresentationIntent, intent.contains(.code) {
                attr[run.range].font = codeFont
                attr[run.range].backgroundColor = codeBg
            }
            if run.link != nil {
                attr[run.range].foregroundColor = linkColor
                attr[run.range].underlineStyle = .single
            }
        }

        // Auto-linkify bare http(s) URLs (including those inside backticks from `/web`,
        // allowing apostrophes like Wikipedia's `Planck's_law` and balanced parens).
        let plain = String(attr.characters)
        if let regex = try? NSRegularExpression(pattern: #"https?://[^\s<>\"`]+"#) {
            let nsPlain = plain as NSString
            let matches = regex.matches(in: plain, range: NSRange(location: 0, length: nsPlain.length))
            for m in matches {
                var raw = nsPlain.substring(with: m.range)
                // Trim trailing sentence punctuation and unbalanced closing parens/brackets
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
        return attr
    }
}

/// Fenced code block card with language label, 1-click copy button, and horizontal scroll.
private struct CodeBlockView: View {
    let language: String?
    let code: String

    @State private var copied = false
    @Environment(\.colorScheme) private var colorScheme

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
                    HStack(spacing: 4) {
                        Image(systemName: copied ? "checkmark" : "doc.on.doc")
                            .font(.system(size: 10.5, weight: .medium))
                        Text(copied ? "Copied" : "Copy")
                            .font(.system(size: 11, weight: .medium))
                    }
                    .foregroundStyle(copied ? Color.green : Color.secondary)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(
                        colorScheme == .dark
                            ? Color.white.opacity(0.06)
                            : Color.black.opacity(0.045),
                        in: RoundedRectangle(cornerRadius: 5, style: .continuous)
                    )
                }
                .buttonStyle(.plain)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 7)

            Rectangle()
                .fill(borderColor)
                .frame(height: 1)

            ScrollView(.horizontal, showsIndicators: true) {
                Text(code)
                    .font(.system(size: 12.5, design: .monospaced))
                    .lineSpacing(3.5)
                    .textSelection(.enabled)
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .background(surfaceColor, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(borderColor, lineWidth: 1)
        )
    }

    private var surfaceColor: Color {
        colorScheme == .dark
            ? Color.white.opacity(0.045)
            : Color.black.opacity(0.03)
    }

    private var borderColor: Color {
        colorScheme == .dark
            ? Color.white.opacity(0.09)
            : Color.black.opacity(0.08)
    }

        private func copyToPasteboard(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }
}

/// Renders a native GFM Markdown table parsed by `Foundation` `PresentationIntent`.
private struct TableBlockView: View {
    let headers: [String]
    let rows: [[String]]

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            Grid(alignment: .leading, horizontalSpacing: 16, verticalSpacing: 8) {
                if !headers.isEmpty {
                    GridRow {
                        ForEach(Array(headers.enumerated()), id: \.offset) { _, h in
                            InlineMarkdownText(text: h, fontSize: 13, weight: .semibold)
                        }
                    }
                    Divider()
                }
                ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                    GridRow {
                        ForEach(Array(row.enumerated()), id: \.offset) { _, cell in
                            InlineMarkdownText(text: cell, fontSize: 13)
                        }
                    }
                }
            }
            .padding(12)
        }
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(Color(nsColor: .separatorColor), lineWidth: 1)
        )
    }
}

/// Highlighted footer callout rendered when an assistant reply ends with a `Next:` line.
struct NextCalloutView: View {
    let text: String
    @Environment(\.colorScheme) private var colorScheme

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

                InlineMarkdownText(text: text, fontSize: 13.5)
                    .lineSpacing(3.5)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.vertical, 10)
        .padding(.horizontal, 12)
        .background(
            Color.accentColor.opacity(colorScheme == .dark ? 0.11 : 0.06),
            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(Color.accentColor.opacity(colorScheme == .dark ? 0.28 : 0.20), lineWidth: 1)
        )
    }
}
