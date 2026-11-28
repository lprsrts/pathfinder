import AppKit
import SwiftUI
import WebKit

struct BrowserView: View {
    let initialURL: URL?
    var onURLChange: ((URL) -> Void)? = nil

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
            // Native macOS 27 Safari-style navigation & URL bar
            GlassEffectContainer(spacing: 8) {
                HStack(spacing: 8) {
                    ControlGroup {
                        Button {
                            if let prev = page.backForwardList.backList.last {
                                _ = page.load(prev)
                            }
                        } label: {
                            Label("Back", systemImage: "chevron.left")
                                .labelStyle(.iconOnly)
                        }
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
                        .disabled(!canGoForward)
                        .help("Forward")
                    }
                    .controlSize(.small)
                    .fixedSize()

                    HStack(spacing: 6) {
                        TextField("Search or enter website name", text: $urlText)
                            .textFieldStyle(.plain)
                            .font(.callout)
                            .onSubmit {
                                navigateToTypedURL()
                            }

                        if hasRequestedLoad || page.url != nil {
                            Button {
                                if page.isLoading {
                                    page.stopLoading()
                                } else {
                                    _ = page.reload()
                                }
                            } label: {
                                Label(
                                    page.isLoading ? "Stop" : "Reload",
                                    systemImage: page.isLoading ? "xmark" : "arrow.clockwise"
                                )
                                .labelStyle(.iconOnly)
                                .foregroundStyle(.secondary)
                            }
                            .buttonStyle(.borderless)
                            .controlSize(.small)
                            .help(page.isLoading ? "Stop Loading" : "Reload")
                        }
                    }
                    .padding(.horizontal, 12)
                    .frame(height: 26)
                    .glassEffect(.regular.interactive(), in: .capsule)

                    if let url = activeURL {
                        Button {
                            NSWorkspace.shared.open(url)
                        } label: {
                            Label("Open in Default Browser", systemImage: "arrow.up.right.square")
                                .labelStyle(.iconOnly)
                        }
                        .buttonStyle(.glass)
                        .buttonBorderShape(.circle)
                        .controlSize(.small)
                        .help("Open in Default Browser")
                    }
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .overlay(alignment: .bottom) {
                if page.isLoading {
                    ProgressView(value: page.estimatedProgress)
                        .progressViewStyle(.linear)
                        .controlSize(.mini)
                } else {
                    Divider()
                }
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
            if let newURL, newURL != page.url {
                loadURL(newURL)
            }
        }
        .onChange(of: page.url) { _, newURL in
            if let newURL {
                urlText = newURL.absoluteString
                onURLChange?(newURL)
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
