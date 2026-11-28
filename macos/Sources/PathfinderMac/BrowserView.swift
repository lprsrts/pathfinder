import AppKit
import SwiftUI
import WebKit

struct BrowserView: View {
    let initialURL: URL?

    @State private var page = WebPage()
    @State private var urlText: String = ""
    @State private var hasRequestedLoad: Bool = false

    private var canGoBack: Bool {
        !page.backForwardList.backList.isEmpty
    }

    private var canGoForward: Bool {
        !page.backForwardList.forwardList.isEmpty
    }

    private var activeURL: URL? {
        page.url ?? initialURL
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Button {
                    if let prev = page.backForwardList.backList.last {
                        _ = page.load(prev)
                    }
                } label: {
                    Label("Back", systemImage: "chevron.left")
                        .labelStyle(.iconOnly)
                }
                .buttonStyle(.borderless)
                .disabled(!canGoBack)
                .help("Back")

                Button {
                    if let next = page.backForwardList.forwardList.first {
                        _ = page.load(next)
                    }
                } label: {
                    Label("Forward", systemImage: "chevron.right")
                        .labelStyle(.iconOnly)
                }
                .buttonStyle(.borderless)
                .disabled(!canGoForward)
                .help("Forward")

                Button {
                    if page.isLoading {
                        page.stopLoading()
                    } else {
                        _ = page.reload()
                    }
                } label: {
                    Label(page.isLoading ? "Stop" : "Reload", systemImage: page.isLoading ? "xmark" : "arrow.clockwise")
                        .labelStyle(.iconOnly)
                }
                .buttonStyle(.borderless)
                .disabled(!hasRequestedLoad && page.url == nil)
                .help(page.isLoading ? "Stop Loading" : "Reload")

                TextField("Type a URL", text: $urlText)
                    .textFieldStyle(.roundedBorder)
                    .font(.callout)
                    .onSubmit {
                        navigateToTypedURL()
                    }

                if let url = activeURL {
                    Button {
                        NSWorkspace.shared.open(url)
                    } label: {
                        Label("Open in Default Browser", systemImage: "arrow.up.right.square")
                            .labelStyle(.iconOnly)
                    }
                    .buttonStyle(.borderless)
                    .help("Open in Default Browser")
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)

            if page.isLoading {
                ProgressView(value: page.estimatedProgress)
                    .progressViewStyle(.linear)
                    .controlSize(.mini)
            } else {
                Divider()
            }

            if !hasRequestedLoad && initialURL == nil && page.url == nil {
                ContentUnavailableView(
                    "Browse the Web",
                    systemImage: "globe",
                    description: Text("Click any link in a thread or type a URL above.")
                )
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                WebView(page)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onAppear {
            if let initialURL, !hasRequestedLoad {
                loadURL(initialURL)
            }
        }
        .onChange(of: initialURL) { _, newURL in
            if let newURL {
                loadURL(newURL)
            }
        }
        .onChange(of: page.url) { _, newURL in
            if let newURL {
                urlText = newURL.absoluteString
            }
        }
    }

    private func loadURL(_ url: URL) {
        hasRequestedLoad = true
        urlText = url.absoluteString
        _ = page.load(URLRequest(url: url))
    }

    private func navigateToTypedURL() {
        var trimmed = urlText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        if !trimmed.contains("://") {
            trimmed = "https://" + trimmed
        }
        if let url = URL(string: trimmed) {
            loadURL(url)
        }
    }
}
