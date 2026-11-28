import AppKit
import SwiftUI
import WebKit

struct BrowserView: View {
    let initialURL: URL?
    @Environment(\.colorScheme) private var colorScheme

    @State private var urlText: String = ""
    @State private var currentURL: URL?
    @State private var canGoBack: Bool = false
    @State private var canGoForward: Bool = false
    @State private var isLoading: Bool = false
    @State private var navAction: BrowserNavAction?

    var body: some View {
        VStack(spacing: 0) {
            // Compact browser toolbar (like Claude's Browser tab)
            HStack(spacing: 6) {
                Button {
                    navAction = .back(UUID())
                } label: {
                    Image(systemName: "arrow.left")
                        .font(.system(size: 11, weight: .medium))
                        .frame(width: 24, height: 24)
                }
                .buttonStyle(.plain)
                .foregroundStyle(canGoBack ? .primary : .tertiary)
                .disabled(!canGoBack)

                Button {
                    navAction = .forward(UUID())
                } label: {
                    Image(systemName: "arrow.right")
                        .font(.system(size: 11, weight: .medium))
                        .frame(width: 24, height: 24)
                }
                .buttonStyle(.plain)
                .foregroundStyle(canGoForward ? .primary : .tertiary)
                .disabled(!canGoForward)

                Button {
                    navAction = .reload(UUID())
                } label: {
                    Image(systemName: isLoading ? "xmark" : "arrow.clockwise")
                        .font(.system(size: 11, weight: .medium))
                        .frame(width: 24, height: 24)
                }
                .buttonStyle(.plain)
                .foregroundStyle(.secondary)

                TextField("Type a URL", text: $urlText)
                    .textFieldStyle(.plain)
                    .font(.system(size: 12))
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(
                        Theme.elevatedSurface(scheme: colorScheme),
                        in: RoundedRectangle(cornerRadius: 7, style: .continuous)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 7, style: .continuous)
                            .strokeBorder(Theme.hairline, lineWidth: 1)
                    )
                    .onSubmit {
                        navigateToTypedURL()
                    }

                if let url = currentURL ?? initialURL {
                    Button {
                        NSWorkspace.shared.open(url)
                    } label: {
                        Image(systemName: "arrow.up.right.square")
                            .font(.system(size: 12, weight: .medium))
                            .frame(width: 24, height: 24)
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(.secondary)
                    .help("Open in Default Browser")
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(Theme.paneBackground(scheme: colorScheme))

            // Subtle loading bar
            if isLoading {
                ProgressView()
                    .progressViewStyle(.linear)
                    .controlSize(.mini)
                    .tint(.accentColor)
            } else {
                Rectangle()
                    .fill(Theme.hairline)
                    .frame(height: 1)
            }

            if currentURL == nil && initialURL == nil {
                VStack(spacing: 8) {
                    Spacer()
                    Image(systemName: "globe")
                        .font(.system(size: 24, weight: .light))
                        .foregroundStyle(.tertiary)
                    Text("Browse the web")
                        .font(.callout.weight(.medium))
                        .foregroundStyle(.secondary)
                    Text("Click any link in a thread or type a URL above.")
                        .font(.caption)
                        .foregroundStyle(.tertiary)
                    Spacer()
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Theme.mainBackground(scheme: colorScheme))
            } else {
                NativeWebView(
                    targetURL: currentURL ?? initialURL,
                    navAction: navAction,
                    onURLChange: { url in
                        currentURL = url
                        urlText = url.absoluteString
                    },
                    onStateChange: { back, forward, loading in
                        canGoBack = back
                        canGoForward = forward
                        isLoading = loading
                    }
                )
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onAppear {
            if let initialURL {
                currentURL = initialURL
                urlText = initialURL.absoluteString
            }
        }
        .onChange(of: initialURL) { _, newURL in
            if let newURL {
                currentURL = newURL
                urlText = newURL.absoluteString
                navAction = .load(newURL, UUID())
            }
        }
    }

    private func navigateToTypedURL() {
        var trimmed = urlText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        if !trimmed.contains("://") {
            trimmed = "https://" + trimmed
        }
        if let url = URL(string: trimmed) {
            currentURL = url
            navAction = .load(url, UUID())
        }
    }
}

private enum BrowserNavAction: Equatable {
    case back(UUID)
    case forward(UUID)
    case reload(UUID)
    case load(URL, UUID)
}

private struct NativeWebView: NSViewRepresentable {
    let targetURL: URL?
    let navAction: BrowserNavAction?
    let onURLChange: (URL) -> Void
    let onStateChange: (Bool, Bool, Bool) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(onURLChange: onURLChange, onStateChange: onStateChange)
    }

    func makeNSView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        let webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = context.coordinator
        webView.allowsBackForwardNavigationGestures = true
        if let targetURL {
            context.coordinator.lastLoadedURL = targetURL
            webView.load(URLRequest(url: targetURL))
        }
        return webView
    }

    func updateNSView(_ webView: WKWebView, context: Context) {
        if let action = navAction, action != context.coordinator.lastAction {
            context.coordinator.lastAction = action
            switch action {
            case .back:
                if webView.canGoBack { webView.goBack() }
            case .forward:
                if webView.canGoForward { webView.goForward() }
            case .reload:
                if webView.isLoading { webView.stopLoading() } else { webView.reload() }
            case .load(let url, _):
                context.coordinator.lastLoadedURL = url
                webView.load(URLRequest(url: url))
            }
        } else if let targetURL, context.coordinator.lastLoadedURL != targetURL {
            context.coordinator.lastLoadedURL = targetURL
            webView.load(URLRequest(url: targetURL))
        }
    }

    @MainActor
    final class Coordinator: NSObject, WKNavigationDelegate {
        let onURLChange: (URL) -> Void
        let onStateChange: (Bool, Bool, Bool) -> Void
        var lastLoadedURL: URL?
        var lastAction: BrowserNavAction?

        init(
            onURLChange: @escaping (URL) -> Void,
            onStateChange: @escaping (Bool, Bool, Bool) -> Void
        ) {
            self.onURLChange = onURLChange
            self.onStateChange = onStateChange
        }

        func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
            onStateChange(webView.canGoBack, webView.canGoForward, true)
            if let url = webView.url {
                lastLoadedURL = url
                onURLChange(url)
            }
        }

        func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) {
            onStateChange(webView.canGoBack, webView.canGoForward, webView.isLoading)
            if let url = webView.url {
                lastLoadedURL = url
                onURLChange(url)
            }
        }

        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
            onStateChange(webView.canGoBack, webView.canGoForward, false)
            if let url = webView.url {
                lastLoadedURL = url
                onURLChange(url)
            }
        }

        func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
            onStateChange(webView.canGoBack, webView.canGoForward, false)
        }

        func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
            onStateChange(webView.canGoBack, webView.canGoForward, false)
        }
    }
}
