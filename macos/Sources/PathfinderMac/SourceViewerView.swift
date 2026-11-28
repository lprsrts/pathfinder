import AppKit
import PathfinderCore
import PDFKit
import SwiftUI

struct SourceViewerView: View {
    let source: SourceRef?
    var emptyTitle: String = "No Source Open"
    var emptySubtitle: String = "Click any citation in a thread (like `FUB_Folien1.pdf p.19` or `src/runtime.rs:42`) to open it here."

    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        Group {
            if let source {
                VStack(spacing: 0) {
                    // Compact file header bar
                    HStack(spacing: 8) {
                        Image(systemName: source.isPDF ? "doc.richtext" : "doc.text")
                            .font(.system(size: 12))
                            .foregroundStyle(.secondary)
                        VStack(alignment: .leading, spacing: 1) {
                            Text(URL(fileURLWithPath: source.rawPath).lastPathComponent)
                                .font(.system(size: 12.5, weight: .medium))
                                .lineLimit(1)
                            Text(subtitle(for: source))
                                .font(.system(size: 10.5, design: .monospaced))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                        Spacer()
                        if let url = source.fileURL {
                            Button {
                                NSWorkspace.shared.activateFileViewerSelecting([url])
                            } label: {
                                Image(systemName: "folder")
                                    .font(.system(size: 11.5))
                                    .foregroundStyle(.secondary)
                                    .frame(width: 24, height: 24)
                            }
                            .buttonStyle(.plain)
                            .help("Reveal in Finder")

                            Button {
                                NSWorkspace.shared.open(url)
                            } label: {
                                Image(systemName: "arrow.up.forward.square")
                                    .font(.system(size: 11.5))
                                    .foregroundStyle(.secondary)
                                    .frame(width: 24, height: 24)
                            }
                            .buttonStyle(.plain)
                            .help("Open in Default App")
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 7)
                    .background(Theme.paneBackground(scheme: colorScheme))

                    Rectangle()
                        .fill(Theme.hairline)
                        .frame(height: 1)

                    if let url = source.fileURL {
                        if source.isPDF {
                            NativePDFView(url: url, targetPage: source.page, colorScheme: colorScheme)
                        } else if Self.isImageFile(url) {
                            ImageSourceView(url: url)
                        } else {
                            CodeSourceView(url: url, startLine: source.startLine, endLine: source.endLine)
                        }
                    } else {
                        VStack(spacing: 8) {
                            Image(systemName: "doc.questionmark")
                                .font(.system(size: 24, weight: .light))
                                .foregroundStyle(.tertiary)
                            Text("File Not Found Locally")
                                .font(.callout.weight(.medium))
                            Text("Could not locate `\(source.rawPath)` inside this project folder.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .multilineTextAlignment(.center)
                                .frame(maxWidth: 280)
                        }
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                    }
                }
            } else {
                VStack(spacing: 8) {
                    Image(systemName: "doc.text")
                        .font(.system(size: 24, weight: .light))
                        .foregroundStyle(.tertiary)
                    Text(emptyTitle)
                        .font(.callout.weight(.medium))
                        .foregroundStyle(.primary.opacity(0.85))
                    Text(emptySubtitle)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 260)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .background(Theme.mainBackground(scheme: colorScheme))
    }

    private func subtitle(for source: SourceRef) -> String {
        var parts: [String] = []
        if let p = source.page { parts.append("page \(p)") }
        if let s = source.startLine {
            if let e = source.endLine, e != s {
                parts.append("lines \(s)–\(e)")
            } else {
                parts.append("line \(s)")
            }
        }
        return parts.isEmpty ? source.rawPath : parts.joined(separator: " · ")
    }

    private static func isImageFile(_ url: URL) -> Bool {
        let ext = url.pathExtension.lowercased()
        return ["png", "jpg", "jpeg", "gif", "webp", "heic", "tiff", "bmp"].contains(ext)
    }
}

// MARK: - In-Memory Cache for PDFs and Text Files

@MainActor
private final class SourceContentCache {
    static let shared = SourceContentCache()
    private var pdfs: [URL: PDFDocument] = [:]
    private var textFiles: [URL: (mtime: Date?, lines: [String])] = [:]

    func pdfDocument(for url: URL) -> PDFDocument? {
        if let cached = pdfs[url] {
            return cached
        }
        guard let doc = PDFDocument(url: url) else { return nil }
        if pdfs.count > 24 {
            pdfs.removeAll()
        }
        pdfs[url] = doc
        return doc
    }

    func lines(for url: URL) throws -> [String] {
        let mtime = (try? FileManager.default.attributesOfItem(atPath: url.path)[.modificationDate]) as? Date
        if let cached = textFiles[url], cached.mtime == mtime {
            return cached.lines
        }
        let text: String
        if let utf8 = try? String(contentsOf: url, encoding: .utf8) {
            text = utf8
        } else {
            text = try String(contentsOf: url, encoding: .isoLatin1)
        }
        let split = text.components(separatedBy: .newlines)
        if textFiles.count > 48 {
            textFiles.removeAll()
        }
        textFiles[url] = (mtime: mtime, lines: split)
        return split
    }
}

// MARK: - Native Apple PDFKit Viewer

private struct NativePDFView: NSViewRepresentable {
    let url: URL
    let targetPage: Int?
    let colorScheme: ColorScheme

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeNSView(context: Context) -> PDFView {
        let pdfView = PDFView()
        pdfView.autoScales = true
        pdfView.displayMode = .singlePageContinuous
        pdfView.displaysPageBreaks = true
        pdfView.backgroundColor = Theme.nsMainBackground(scheme: colorScheme)
        load(into: pdfView, coordinator: context.coordinator)
        return pdfView
    }

    func updateNSView(_ pdfView: PDFView, context: Context) {
        pdfView.backgroundColor = Theme.nsMainBackground(scheme: colorScheme)
        if context.coordinator.lastURL != url {
            load(into: pdfView, coordinator: context.coordinator)
        } else if context.coordinator.lastTargetPage != targetPage {
            context.coordinator.lastTargetPage = targetPage
            goToPage(in: pdfView)
        }
    }

    private func load(into pdfView: PDFView, coordinator: Coordinator) {
        coordinator.lastURL = url
        coordinator.lastTargetPage = targetPage
        pdfView.document = SourceContentCache.shared.pdfDocument(for: url)
        DispatchQueue.main.async {
            goToPage(in: pdfView)
        }
    }

    private func goToPage(in pdfView: PDFView) {
        guard let doc = pdfView.document, let targetPage else { return }
        let idx = max(0, min(doc.pageCount - 1, targetPage - 1))
        if let page = doc.page(at: idx) {
            pdfView.go(to: page)
        }
    }

    @MainActor
    final class Coordinator {
        var lastURL: URL?
        var lastTargetPage: Int?
    }
}

// MARK: - Native Image Viewer

private struct ImageSourceView: View {
    let url: URL

    var body: some View {
        if let image = NSImage(contentsOf: url) {
            ScrollView([.vertical, .horizontal]) {
                Image(nsImage: image)
                    .resizable()
                    .scaledToFit()
                    .padding(20)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            ContentUnavailableView(
                "Cannot Preview Image",
                systemImage: "photo",
                description: Text(url.lastPathComponent)
            )
        }
    }
}

// MARK: - Native AppKit NSTextView Code/Text Viewer (with native ⌘F Find Bar & selection)

private struct CodeSourceView: NSViewRepresentable {
    let url: URL
    let startLine: Int?
    let endLine: Int?

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeNSView(context: Context) -> NSScrollView {
        let scrollView = NSScrollView()
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = true
        scrollView.autohidesScrollers = true
        scrollView.borderType = .noBorder
        scrollView.drawsBackground = true
        scrollView.backgroundColor = NSColor.textBackgroundColor

        let textView = NSTextView()
        textView.isEditable = false
        textView.isSelectable = true
        textView.usesFindBar = true
        textView.isIncrementalSearchingEnabled = true
        textView.isHorizontallyResizable = true
        textView.isVerticallyResizable = true
        textView.autoresizingMask = [.width]
        textView.textContainerInset = NSSize(width: 12, height: 12)
        textView.backgroundColor = NSColor.textBackgroundColor
        textView.textContainer?.widthTracksTextView = false
        textView.textContainer?.containerSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)

        scrollView.documentView = textView
        loadContent(into: textView, coordinator: context.coordinator)
        return scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context: Context) {
        guard let textView = scrollView.documentView as? NSTextView else { return }
        if context.coordinator.lastURL != url
            || context.coordinator.lastStartLine != startLine
            || context.coordinator.lastEndLine != endLine
        {
            loadContent(into: textView, coordinator: context.coordinator)
        }
    }

    private func loadContent(into textView: NSTextView, coordinator: Coordinator) {
        coordinator.lastURL = url
        coordinator.lastStartLine = startLine
        coordinator.lastEndLine = endLine

        let font = NSFont.monospacedSystemFont(ofSize: 12, weight: .regular)
        let gutterAttrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedSystemFont(ofSize: 11, weight: .regular),
            .foregroundColor: NSColor.tertiaryLabelColor,
        ]
        let codeAttrs: [NSAttributedString.Key: Any] = [
            .font: font,
            .foregroundColor: NSColor.labelColor,
        ]
        let highlightBg = NSColor.controlAccentColor.withAlphaComponent(0.16)

        let attributed = NSMutableAttributedString()
        var targetRange: NSRange?

        do {
            let lines = try SourceContentCache.shared.lines(for: url)
            let digits = max(3, String(lines.count).count)
            for (idx, line) in lines.enumerated() {
                let lineNo = idx + 1
                let lineStartOffset = attributed.length
                let numStr = String(format: "%\(digits)d  ", lineNo)
                attributed.append(NSAttributedString(string: numStr, attributes: gutterAttrs))
                attributed.append(NSAttributedString(string: line + (idx + 1 < lines.count ? "\n" : ""), attributes: codeAttrs))
                let lineRange = NSRange(location: lineStartOffset, length: attributed.length - lineStartOffset)

                if let s = startLine {
                    let e = endLine ?? s
                    if lineNo >= s && lineNo <= e {
                        attributed.addAttribute(.backgroundColor, value: highlightBg, range: lineRange)
                        if lineNo == s {
                            targetRange = lineRange
                        }
                    }
                }
            }
        } catch {
            attributed.append(NSAttributedString(string: "Cannot read file: \(error.localizedDescription)", attributes: codeAttrs))
        }

        textView.textStorage?.setAttributedString(attributed)
        if let targetRange {
            DispatchQueue.main.async {
                textView.scrollRangeToVisible(targetRange)
            }
        }
    }

    @MainActor
    final class Coordinator {
        var lastURL: URL?
        var lastStartLine: Int?
        var lastEndLine: Int?
    }
}
