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

// MARK: - Line-Numbered Native Code/Text Viewer

private struct CodeSourceView: View {
    let url: URL
    let startLine: Int?
    let endLine: Int?

    @State private var lines: [String] = []
    @State private var loadError: String?

    var body: some View {
        Group {
            if let loadError {
                ContentUnavailableView("Cannot Read File", systemImage: "exclamationmark.triangle", description: Text(loadError))
            } else {
                ScrollViewReader { proxy in
                    ScrollView([.vertical, .horizontal]) {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            ForEach(Array(lines.enumerated()), id: \.offset) { idx, line in
                                let lineNo = idx + 1
                                let highlighted = isHighlighted(lineNo)
                                HStack(alignment: .firstTextBaseline, spacing: 12) {
                                    Text("\(lineNo)")
                                        .font(.system(size: 11, design: .monospaced))
                                        .foregroundStyle(highlighted ? Color.accentColor : Color.secondary.opacity(0.45))
                                        .frame(width: 40, alignment: .trailing)
                                    Text(line.isEmpty ? " " : line)
                                        .font(.system(size: 12, design: .monospaced))
                                        .textSelection(.enabled)
                                    Spacer(minLength: 0)
                                }
                                .padding(.horizontal, 10)
                                .padding(.vertical, 1.5)
                                .background(highlighted ? Color.accentColor.opacity(0.14) : Color.clear)
                                .id(lineNo)
                            }
                        }
                        .padding(.vertical, 10)
                    }
                    .onAppear {
                        loadFile()
                        scrollToTarget(proxy)
                    }
                    .onChange(of: url) { _, _ in
                        loadFile()
                        scrollToTarget(proxy)
                    }
                    .onChange(of: startLine) { _, _ in
                        scrollToTarget(proxy)
                    }
                }
            }
        }
    }

    private func isHighlighted(_ lineNo: Int) -> Bool {
        guard let s = startLine else { return false }
        let e = endLine ?? s
        return lineNo >= s && lineNo <= e
    }

    private func loadFile() {
        do {
            lines = try SourceContentCache.shared.lines(for: url)
            loadError = nil
        } catch {
            lines = []
            loadError = error.localizedDescription
        }
    }

    private func scrollToTarget(_ proxy: ScrollViewProxy) {
        guard let s = startLine else { return }
        DispatchQueue.main.async {
            withAnimation(.easeOut(duration: 0.2)) {
                proxy.scrollTo(max(1, s), anchor: .center)
            }
        }
    }
}
