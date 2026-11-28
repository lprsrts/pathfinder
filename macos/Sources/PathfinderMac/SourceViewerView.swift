import AppKit
import PathfinderCore
import PDFKit
import SwiftUI

struct SourceViewerView: View {
    let source: SourceRef?
    var emptyTitle: String = "No Source Open"
    var emptySubtitle: String = "Pick a file or click any citation in a thread to open it here."
    var isFileTreeVisible: Bool? = nil
    var onToggleFileTree: (() -> Void)? = nil

    var body: some View {
        if let source {
            VStack(spacing: 0) {
                // Xcode-style compact single-line breadcrumb jump bar
                HStack(spacing: 6) {
                    Image(systemName: source.isPDF ? "doc.richtext" : "doc.text")
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                    Text(URL(fileURLWithPath: source.rawPath).lastPathComponent)
                        .font(.system(size: 12, weight: .medium))
                        .lineLimit(1)
                    if let loc = locationLabel(for: source) {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 9, weight: .semibold))
                            .foregroundStyle(.tertiary)
                        Text(loc)
                            .font(.system(size: 11.5, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    Spacer()
                    if let url = source.fileURL {
                        Button {
                            NSWorkspace.shared.activateFileViewerSelecting([url])
                        } label: {
                            Label("Reveal in Finder", systemImage: "folder")
                                .labelStyle(.iconOnly)
                                .font(.system(size: 11.5))
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.accessoryBarAction)
                        .controlSize(.small)
                        .help("Reveal in Finder")

                        Button {
                            NSWorkspace.shared.open(url)
                        } label: {
                            Label("Open in Default App", systemImage: "arrow.up.forward.square")
                                .labelStyle(.iconOnly)
                                .font(.system(size: 11.5))
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.accessoryBarAction)
                        .controlSize(.small)
                        .help("Open in Default App")
                    }
                    if let onToggleFileTree {
                        Button(action: onToggleFileTree) {
                            Label(
                                isFileTreeVisible == true ? "Hide Project Files" : "Show Project Files",
                                systemImage: "list.bullet.indent"
                            )
                            .labelStyle(.iconOnly)
                            .font(.system(size: 11.5))
                            .foregroundStyle(isFileTreeVisible == true ? Color.accentColor : Color.secondary)
                        }
                        .buttonStyle(.accessoryBarAction)
                        .controlSize(.small)
                        .help(isFileTreeVisible == true ? "Hide Project Files" : "Show Project Files")
                    }
                }
                .padding(.horizontal, 12)
                .frame(height: 30)

                Divider()

                if let url = source.fileURL {
                    if source.isPDF {
                        NativePDFView(url: url, targetPage: source.page)
                    } else if Self.isImageFile(url) {
                        ImageSourceView(url: url)
                    } else {
                        CodeSourceView(url: url, startLine: source.startLine, endLine: source.endLine)
                    }
                } else {
                    ContentUnavailableView(
                        "File Not Found Locally",
                        systemImage: "doc.questionmark",
                        description: Text("Could not locate `\(source.rawPath)` inside this project folder.")
                    )
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        } else {
            ContentUnavailableView(
                emptyTitle,
                systemImage: "doc.text",
                description: Text(emptySubtitle)
            )
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func locationLabel(for source: SourceRef) -> String? {
        var parts: [String] = []
        if let p = source.page { parts.append("page \(p)") }
        if let s = source.startLine {
            if let e = source.endLine, e != s {
                parts.append("lines \(s)–\(e)")
            } else {
                parts.append("line \(s)")
            }
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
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

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeNSView(context: Context) -> PDFView {
        let pdfView = PDFView()
        pdfView.autoScales = true
        pdfView.displayMode = .singlePageContinuous
        pdfView.displaysPageBreaks = true
        load(into: pdfView, coordinator: context.coordinator)
        return pdfView
    }

    func updateNSView(_ pdfView: PDFView, context: Context) {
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
