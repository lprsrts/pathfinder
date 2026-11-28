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
            // Safari-style macOS 27 Liquid Glass navigation & URL pill bar
            GlassEffectContainer(spacing: 8) {
                HStack(spacing: 8) {
                    // Grouped Back / Forward glass capsule
                    HStack(spacing: 2) {
                        Button {
                            if let prev = page.backForwardList.backList.last {
                                _ = page.load(prev)
                            }
                        } label: {
                            Image(systemName: "chevron.left")
                                .font(.system(size: 11.5, weight: .medium))
                                .frame(width: 22, height: 22)
                        }
                        .buttonStyle(.accessoryBarAction)
                        .disabled(!canGoBack)
                        .opacity(canGoBack ? 1 : 0.35)
                        .help("Back")

                        Button {
                            if let next = page.backForwardList.forwardList.first {
                                _ = page.load(next)
                            }
                        } label: {
                            Image(systemName: "chevron.right")
                                .font(.system(size: 11.5, weight: .medium))
                                .frame(width: 22, height: 22)
                        }
                        .buttonStyle(.accessoryBarAction)
                        .disabled(!canGoForward)
                        .opacity(canGoForward ? 1 : 0.35)
                        .help("Forward")
                    }
                    .padding(.horizontal, 4)
                    .frame(height: 28)
                    .glassEffect(.regular.interactive(), in: .capsule)

                    // Centered Safari-style Liquid Glass URL capsule with inline reload
                    HStack(spacing: 6) {
                        TextField("Search or enter website name", text: $urlText)
                            .textFieldStyle(.plain)
                            .font(.system(size: 12.5))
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
                                Image(systemName: page.isLoading ? "xmark" : "arrow.clockwise")
                                    .font(.system(size: 11, weight: .medium))
                                    .foregroundStyle(.secondary)
                                    .frame(width: 20, height: 20)
                            }
                            .buttonStyle(.accessoryBarAction)
                            .help(page.isLoading ? "Stop Loading" : "Reload")
                        }
                    }
                    .padding(.horizontal, 12)
                    .frame(height: 28)
                    .glassEffect(.regular.interactive(), in: .capsule)

                    if let url = activeURL {
                        Button {
                            NSWorkspace.shared.open(url)
                        } label: {
                            Image(systemName: "arrow.up.right.square")
                                .font(.system(size: 12, weight: .medium))
                                .frame(width: 20, height: 20)
                        }
                        .buttonStyle(.glass)
                        .buttonBorderShape(.circle)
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
