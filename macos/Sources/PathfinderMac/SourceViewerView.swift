import AppKit
import PathfinderCore
import PDFKit
import SwiftUI

struct SourceViewerView: View {
    let source: SourceRef?

    var body: some View {
        if let source {
            VStack(spacing: 0) {
                // Header bar
                HStack(spacing: 8) {
                    Image(systemName: source.isPDF ? "doc.richtext" : "doc.text")
                        .foregroundStyle(Color.accentColor)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(URL(fileURLWithPath: source.rawPath).lastPathComponent)
                            .font(.callout.weight(.semibold))
                            .lineLimit(1)
                        Text(subtitle(for: source))
                            .font(.caption2.monospaced())
                            .foregroundStyle(.secondary)
                    }
                    Spacer()
                    if let url = source.fileURL {
                        Button {
                            NSWorkspace.shared.activateFileViewerSelecting([url])
                        } label: {
                            Image(systemName: "folder")
                        }
                        .buttonStyle(.borderless)
                        .help("Reveal in Finder")

                        Button {
                            NSWorkspace.shared.open(url)
                        } label: {
                            Image(systemName: "arrow.up.forward.square")
                        }
                        .buttonStyle(.borderless)
                        .help("Open in Default App")
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)

                Divider()

                if let url = source.fileURL {
                    if source.isPDF {
                        NativePDFView(url: url, targetPage: source.page)
                    } else {
                        CodeSourceView(url: url, startLine: source.startLine, endLine: source.endLine)
                    }
                } else {
                    ContentUnavailableView(
                        "File Not Found Locally",
                        systemImage: "doc.questionmark",
                        description: Text("Could not locate `\(source.rawPath)` inside this project folder.")
                    )
                }
            }
        } else {
            ContentUnavailableView(
                "No Source Open",
                systemImage: "doc.text.magnifyingglass",
                description: Text("Click any citation in a thread (like `FUB_Folien1.pdf p.19` or `src/runtime.rs:42`) to open it here.")
            )
        }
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
}

// MARK: - Native Apple PDFKit Viewer

private struct NativePDFView: NSViewRepresentable {
    let url: URL
    let targetPage: Int?

    func makeNSView(context: Context) -> PDFView {
        let pdfView = PDFView()
        pdfView.autoScales = true
        pdfView.displayMode = .singlePageContinuous
        pdfView.displaysPageBreaks = true
        pdfView.backgroundColor = NSColor.windowBackgroundColor
        load(into: pdfView)
        return pdfView
    }

    func updateNSView(_ pdfView: PDFView, context: Context) {
        if pdfView.document?.documentURL != url {
            load(into: pdfView)
        } else {
            goToPage(in: pdfView)
        }
    }

    private func load(into pdfView: PDFView) {
        pdfView.document = PDFDocument(url: url)
        goToPage(in: pdfView)
    }

    private func goToPage(in pdfView: PDFView) {
        guard let doc = pdfView.document, let targetPage else { return }
        let idx = max(0, min(doc.pageCount - 1, targetPage - 1))
        if let page = doc.page(at: idx) {
            pdfView.go(to: page)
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
                                HStack(alignment: .firstTextBaseline, spacing: 10) {
                                    Text("\(lineNo)")
                                        .font(.system(size: 11, design: .monospaced))
                                        .foregroundStyle(highlighted ? Color.accentColor : Color.secondary.opacity(0.6))
                                        .frame(width: 40, alignment: .trailing)
                                    Text(line.isEmpty ? " " : line)
                                        .font(.system(size: 12, design: .monospaced))
                                        .textSelection(.enabled)
                                    Spacer(minLength: 0)
                                }
                                .padding(.horizontal, 8)
                                .padding(.vertical, 1.5)
                                .background(highlighted ? Color.accentColor.opacity(0.14) : Color.clear)
                                .id(lineNo)
                            }
                        }
                        .padding(.vertical, 8)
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
            let text = try String(contentsOf: url, encoding: .utf8)
            lines = text.components(separatedBy: .newlines)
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
