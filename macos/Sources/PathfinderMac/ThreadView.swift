import AppKit
import PathfinderCore
import SwiftUI
import UniformTypeIdentifiers

struct ThreadView: View {
    @Bindable var state: AppState
    let thread: ThreadRecord

    @FocusState private var isComposerFocused: Bool
    @State private var isDropTargeted = false
    @State private var hoveredSlashCmd: String?
    @Environment(\.colorScheme) private var colorScheme

    private let readingMaxWidth: CGFloat = 740
    private let composerMaxWidth: CGFloat = 760

    private let slashCommands: [(cmd: String, desc: String)] = [
        ("/plan", "map the parts to understand"),
        ("/check", "check your understanding with a candidate"),
        ("/summary", "summarize the current part"),
        ("/why", "show evidence for this part"),
        ("/why --all", "show global knowledge graph"),
        ("/revisit", "don't assume prior knowledge for a concept"),
        ("/open", "open a file or PDF page"),
        ("/find", "search files in this project"),
        ("/handoff", "hand off an understood part to the agent"),
        ("/next", "move to the next open part"),
    ]

    var body: some View {
        VStack(spacing: 0) {
            if thread.history.isEmpty && !state.isStreaming {
                emptyStateView
            } else {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 24) {
                            ForEach(thread.history) { turn in
                                TurnRowView(
                                    turn: turn,
                                    cwd: thread.cwd,
                                    onOpenSource: { ref in
                                        state.openSourceRef(ref)
                                    }
                                )
                                .id(turn.id)
                            }

                            if state.isStreaming {
                                streamingView
                                    .id("streaming-live")
                            }

                            if thread.hasPendingCommitment {
                                pendingActionCard(
                                    title: "Confirm Action",
                                    body: thread.pendingCommitmentPrompt ?? "Confirm the pending commitment to proceed.",
                                    primaryLabel: "Confirm",
                                    primaryCmd: "/confirm",
                                    secondaryLabel: "Cancel",
                                    secondaryCmd: "/cancel"
                                )
                            }

                            if thread.hasPendingChange {
                                pendingActionCard(
                                    title: "Proposed Plan Change",
                                    body: thread.pendingChangeBrief ?? "Accept or reject the proposed map change.",
                                    primaryLabel: "Accept",
                                    primaryCmd: "/accept",
                                    secondaryLabel: "Reject",
                                    secondaryCmd: "/reject"
                                )
                            }

                            if let err = state.lastError {
                                errorBanner(err)
                            }
                        }
                        .frame(maxWidth: readingMaxWidth, alignment: .leading)
                        .padding(.horizontal, 28)
                        .padding(.vertical, 24)
                        .frame(maxWidth: .infinity)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .onChange(of: thread.history.count) { _, _ in
                        if let last = thread.history.last {
                            withAnimation(.easeOut(duration: 0.16)) {
                                proxy.scrollTo(last.id, anchor: .bottom)
                            }
                        }
                    }
                    .onChange(of: state.streamingText) { _, _ in
                        proxy.scrollTo("streaming-live", anchor: .bottom)
                    }
                }
            }

            composerBar
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Theme.mainBackground(scheme: colorScheme))
    }

    // MARK: - Empty State

    private var emptyStateView: some View {
        VStack(spacing: 14) {
            Spacer()
            ZStack {
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .fill(colorScheme == .dark ? Color.white.opacity(0.05) : Color.black.opacity(0.04))
                    .frame(width: 48, height: 48)
                Image(systemName: "folder")
                    .font(.system(size: 20, weight: .regular))
                    .foregroundStyle(.secondary)
            }
            Text(KnowledgeSnapshot.workspaceDisplayName(thread.cwd))
                .font(.system(size: 18, weight: .semibold))
                .tracking(-0.2)
            Text("Ask a question to get grounded sources, or describe what you want to understand.")
                .font(.system(size: 13.5))
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .lineSpacing(3)
                .frame(maxWidth: 400)
            HStack(spacing: 8) {
                quickPill("/plan", icon: "list.bullet.rectangle", label: "Start a Plan")
                quickPill("/find ", icon: "magnifyingglass", label: "Search Files")
                Button {
                    state.openRightTab(.graph)
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "point.3.connected.trianglepath.dotted")
                            .font(.system(size: 11))
                        Text("Knowledge Graph")
                            .font(.system(size: 12.5, weight: .medium))
                    }
                    .padding(.horizontal, 11)
                    .padding(.vertical, 6)
                    .background(
                        colorScheme == .dark ? Color.white.opacity(0.06) : Color.black.opacity(0.04),
                        in: Capsule()
                    )
                    .overlay(
                        Capsule()
                            .strokeBorder(colorScheme == .dark ? Color.white.opacity(0.10) : Color.black.opacity(0.09), lineWidth: 1)
                    )
                }
                .buttonStyle(.plain)
            }
            .padding(.top, 6)
            Spacer()
        }
        .padding(.horizontal, 28)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func quickPill(_ cmd: String, icon: String, label: String) -> some View {
        Button {
            state.composerText = cmd
            isComposerFocused = true
        } label: {
            HStack(spacing: 5) {
                Image(systemName: icon)
                    .font(.system(size: 11))
                Text(label)
                    .font(.system(size: 12.5, weight: .medium))
            }
            .padding(.horizontal, 11)
            .padding(.vertical, 6)
            .background(
                colorScheme == .dark ? Color.white.opacity(0.06) : Color.black.opacity(0.04),
                in: Capsule()
            )
            .overlay(
                Capsule()
                    .strokeBorder(colorScheme == .dark ? Color.white.opacity(0.10) : Color.black.opacity(0.09), lineWidth: 1)
            )
        }
        .buttonStyle(.plain)
    }

    // MARK: - Live Streaming View

    private var streamingView: some View {
        VStack(alignment: .leading, spacing: 10) {
            if !state.streamingSteps.isEmpty {
                ToolGroupView(steps: state.streamingSteps, defaultExpanded: true, isLive: true)
            }
            if !state.streamingText.isEmpty {
                let parsed = MarkdownParser.parseReply(state.streamingText)
                MarkdownBlockView(blocks: parsed.blocks)
                if let next = parsed.nextCallout {
                    NextCalloutView(text: next)
                }
            } else {
                HStack(spacing: 8) {
                    ProgressView()
                        .controlSize(.small)
                    Text("Thinking…")
                        .font(.system(size: 13))
                        .foregroundStyle(.secondary)
                }
                .padding(.top, 2)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: - Pending Action & Error Cards

    private func pendingActionCard(
        title: String,
        body: String,
        primaryLabel: String,
        primaryCmd: String,
        secondaryLabel: String,
        secondaryCmd: String
    ) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title)
                .font(.system(size: 13.5, weight: .semibold))
            Text(body)
                .font(.system(size: 13.5))
                .foregroundStyle(.secondary)
                .lineSpacing(3)
            HStack(spacing: 8) {
                Spacer()
                Button(secondaryLabel) {
                    state.sendMessage(secondaryCmd)
                }
                .buttonStyle(.bordered)
                .controlSize(.regular)
                Button(primaryLabel) {
                    state.sendMessage(primaryCmd)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.regular)
            }
        }
        .padding(14)
        .background(
            colorScheme == .dark ? Color.white.opacity(0.045) : Color.black.opacity(0.03),
            in: RoundedRectangle(cornerRadius: 12, style: .continuous)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(colorScheme == .dark ? Color.white.opacity(0.10) : Color.black.opacity(0.09), lineWidth: 1)
        )
    }

    private func errorBanner(_ message: String) -> some View {
        HStack(spacing: 10) {
            Image(systemName: "exclamationmark.circle.fill")
                .foregroundStyle(.red)
            Text(message)
                .font(.system(size: 13))
                .textSelection(.enabled)
            Spacer()
            Button("Dismiss") {
                state.lastError = nil
            }
            .buttonStyle(.borderless)
            .font(.system(size: 12, weight: .medium))
            .foregroundStyle(.secondary)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(Color.red.opacity(0.08), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(Color.red.opacity(0.24), lineWidth: 1)
        )
    }

    // MARK: - Bottom Composer

    private var matchingSlashCommands: [(cmd: String, desc: String)] {
        let trimmed = state.composerText.trimmingCharacters(in: .whitespaces)
        guard trimmed.hasPrefix("/"), !trimmed.contains("\n"), !trimmed.contains(" ") else {
            return []
        }
        return slashCommands.filter { $0.cmd.hasPrefix(trimmed.lowercased()) }
    }

    private var canSend: Bool {
        !state.composerText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || state.isStreaming
    }

    private var composerBorderColor: Color {
        if isDropTargeted {
            return Color.accentColor
        }
        if isComposerFocused {
            return Color.accentColor.opacity(colorScheme == .dark ? 0.55 : 0.45)
        }
        return colorScheme == .dark ? Color.white.opacity(0.12) : Color.black.opacity(0.11)
    }

    private var composerSurfaceColor: Color {
        if isDropTargeted {
            return Color.accentColor.opacity(colorScheme == .dark ? 0.12 : 0.06)
        }
        return colorScheme == .dark
            ? Color.white.opacity(0.05)
            : Color(nsColor: .controlBackgroundColor)
    }

    private var composerBar: some View {
        VStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 8) {
                // Slash-command popover
                if !matchingSlashCommands.isEmpty {
                    VStack(alignment: .leading, spacing: 2) {
                        ForEach(matchingSlashCommands, id: \.cmd) { item in
                            Button {
                                state.composerText = item.cmd + " "
                                isComposerFocused = true
                            } label: {
                                HStack(spacing: 10) {
                                    Text(item.cmd)
                                        .font(.system(size: 12.5, weight: .medium, design: .monospaced))
                                        .foregroundStyle(.primary)
                                    Text(item.desc)
                                        .font(.system(size: 12))
                                        .foregroundStyle(.secondary)
                                    Spacer()
                                }
                                .padding(.horizontal, 10)
                                .padding(.vertical, 6)
                                .background(
                                    hoveredSlashCmd == item.cmd
                                        ? (colorScheme == .dark ? Color.white.opacity(0.08) : Color.black.opacity(0.05))
                                        : Color.clear,
                                    in: RoundedRectangle(cornerRadius: 7, style: .continuous)
                                )
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .onHover { hovering in
                                hoveredSlashCmd = hovering ? item.cmd : (hoveredSlashCmd == item.cmd ? nil : hoveredSlashCmd)
                            }
                        }
                    }
                    .padding(6)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 12, style: .continuous)
                            .strokeBorder(colorScheme == .dark ? Color.white.opacity(0.12) : Color.black.opacity(0.10), lineWidth: 1)
                    )
                    .shadow(color: .black.opacity(colorScheme == .dark ? 0.35 : 0.08), radius: 12, y: 4)
                }

                // Rounded composer card (drag-and-drop enabled)
                VStack(alignment: .leading, spacing: 8) {
                    if !state.attachedFiles.isEmpty {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 6) {
                                ForEach(state.attachedFiles, id: \.self) { url in
                                    attachmentChip(for: url)
                                }
                            }
                        }
                    }

                    if isDropTargeted {
                        HStack(spacing: 6) {
                            Image(systemName: "arrow.down.doc")
                                .font(.system(size: 12, weight: .medium))
                            Text("Drop files to attach")
                                .font(.system(size: 12, weight: .medium))
                        }
                        .foregroundStyle(Color.accentColor)
                        .padding(.vertical, 2)
                    }

                    HStack(alignment: .bottom, spacing: 10) {
                        Button {
                            state.pickAttachments()
                        } label: {
                            Image(systemName: "plus")
                                .font(.system(size: 13.5, weight: .medium))
                                .foregroundStyle(.secondary)
                                .frame(width: 26, height: 26)
                                .background(
                                    colorScheme == .dark ? Color.white.opacity(0.06) : Color.black.opacity(0.05),
                                    in: Circle()
                                )
                        }
                        .buttonStyle(.plain)
                        .help("Attach files")

                        TextField(
                            "Ask a question, drop files, or type / for commands…",
                            text: $state.composerText,
                            axis: .vertical
                        )
                        .textFieldStyle(.plain)
                        .font(.system(size: 14))
                        .lineLimit(1...6)
                        .focused($isComposerFocused)
                        .padding(.vertical, 3)
                        .onSubmit {
                            state.sendMessage()
                        }

                        Button {
                            state.sendMessage()
                        } label: {
                            ZStack {
                                Circle()
                                    .fill(canSend ? Color.accentColor : Color.secondary.opacity(0.22))
                                    .frame(width: 28, height: 28)
                                Image(systemName: state.isStreaming ? "stop.fill" : "arrow.up")
                                    .font(.system(size: state.isStreaming ? 10 : 12.5, weight: .semibold))
                                    .foregroundStyle(canSend ? Color.white : Color.secondary.opacity(0.7))
                            }
                        }
                        .buttonStyle(.plain)
                        .disabled(!canSend)
                        .help(state.isStreaming ? "Streaming response" : "Send message")
                    }
                }
                .padding(.horizontal, 13)
                .padding(.vertical, 10)
                .background(composerSurfaceColor, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .strokeBorder(composerBorderColor, lineWidth: isDropTargeted ? 1.5 : 1)
                )
                .shadow(
                    color: isComposerFocused
                        ? Color.accentColor.opacity(colorScheme == .dark ? 0.16 : 0.10)
                        : Color.black.opacity(colorScheme == .dark ? 0.18 : 0.04),
                    radius: isComposerFocused ? 8 : 4,
                    y: isComposerFocused ? 0 : 1
                )
                .animation(.easeOut(duration: 0.15), value: isComposerFocused)
                .animation(.easeOut(duration: 0.15), value: isDropTargeted)
                .onDrop(of: [.fileURL], isTargeted: $isDropTargeted) { providers in
                    handleFileDrop(providers)
                }

                // Whisper-quiet metadata strip
                HStack(spacing: 8) {
                    HStack(spacing: 5) {
                        Image(systemName: "folder")
                            .font(.system(size: 10.5))
                        Text(KnowledgeSnapshot.workspaceDisplayName(thread.cwd))
                            .font(.system(size: 11.5))
                    }
                    .foregroundStyle(.secondary.opacity(0.85))

                    if let part = thread.activePart {
                        Text("·")
                            .font(.system(size: 11.5))
                            .foregroundStyle(.tertiary)
                        Text("\(part.statusSymbol) \(part.title)")
                            .font(.system(size: 11.5))
                            .foregroundStyle(.secondary.opacity(0.85))
                            .lineLimit(1)
                    }

                    Spacer(minLength: 12)

                    if let main = thread.modelMain {
                        Text(main)
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(.secondary.opacity(0.8))
                    }
                    if thread.modelMain != nil {
                        Text("·")
                            .font(.system(size: 11))
                            .foregroundStyle(.tertiary)
                    }
                    Text(thread.mode)
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(.secondary.opacity(0.85))
                }
                .padding(.horizontal, 6)
            }
            .frame(maxWidth: composerMaxWidth)
            .padding(.horizontal, 20)
            .padding(.top, 8)
            .padding(.bottom, 14)
        }
        .frame(maxWidth: .infinity)
    }

    private func attachmentChip(for url: URL) -> some View {
        let isPDF = url.pathExtension.lowercased() == "pdf"
        return HStack(spacing: 5) {
            Image(systemName: isPDF ? "doc.richtext" : "doc.text")
                .font(.system(size: 10.5))
                .foregroundStyle(.secondary)
            Text(url.lastPathComponent)
                .font(.system(size: 11.5, weight: .medium))
                .lineLimit(1)
            Button {
                withAnimation(.easeOut(duration: 0.14)) {
                    state.attachedFiles.removeAll { $0 == url }
                }
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .frame(width: 14, height: 14)
            }
            .buttonStyle(.plain)
            .help("Remove attachment")
        }
        .padding(.horizontal, 9)
        .padding(.vertical, 4.5)
        .background(
            colorScheme == .dark ? Color.white.opacity(0.07) : Color.black.opacity(0.05),
            in: Capsule()
        )
        .overlay(
            Capsule()
                .strokeBorder(colorScheme == .dark ? Color.white.opacity(0.10) : Color.black.opacity(0.08), lineWidth: 1)
        )
    }

    private func handleFileDrop(_ providers: [NSItemProvider]) -> Bool {
        let matching = providers.filter { $0.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) }
        guard !matching.isEmpty else { return false }

        for provider in matching {
            provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { item, _ in
                let resolvedURL: URL? = switch item {
                case let data as Data:
                    URL(dataRepresentation: data, relativeTo: nil)
                case let url as URL:
                    url
                case let str as String:
                    URL(string: str)
                default:
                    nil
                }

                guard let url = resolvedURL, url.isFileURL else { return }
                Task { @MainActor in
                    if !state.attachedFiles.contains(url) {
                        state.attachedFiles.append(url)
                    }
                }
            }
        }
        return true
    }
}

// MARK: - Turn Row

private struct TurnRowView: View {
    let turn: TurnItem
    let cwd: String
    let onOpenSource: (SourceRef) -> Void

    @State private var isHovered = false
    @State private var copied = false
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if !turn.steps.isEmpty {
                ToolGroupView(steps: turn.steps, defaultExpanded: false, isLive: false)
            }

            if turn.role == "user" {
                userMessageCard
            } else {
                assistantEditorialBody
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var userMessageCard: some View {
        HStack {
            Spacer(minLength: 56)
            Text(turn.content)
                .font(.system(size: 14))
                .lineSpacing(3.5)
                .textSelection(.enabled)
                .padding(.horizontal, 15)
                .padding(.vertical, 10)
                .background(
                    colorScheme == .dark
                        ? Color.white.opacity(0.065)
                        : Color.black.opacity(0.042),
                    in: RoundedRectangle(cornerRadius: 14, style: .continuous)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .strokeBorder(
                            colorScheme == .dark
                                ? Color.white.opacity(0.10)
                                : Color.black.opacity(0.08),
                            lineWidth: 1
                        )
                )
        }
    }

    private var assistantEditorialBody: some View {
        let parsed = MarkdownParser.parseReply(turn.content)
        let citations = CitationParser.extract(from: turn.content, cwd: cwd)

        return VStack(alignment: .leading, spacing: 12) {
            if !parsed.blocks.isEmpty {
                MarkdownBlockView(blocks: parsed.blocks)
            }

            if let next = parsed.nextCallout {
                NextCalloutView(text: next)
            }

            if !citations.isEmpty {
                FlowLayout(spacing: 6) {
                    ForEach(citations) { ref in
                        SourceCitationChip(ref: ref) {
                            onOpenSource(ref)
                        }
                    }
                }
                .padding(.top, 2)
            }

            // Subtle hover action bar (fixed height so hover never causes layout shift)
            HStack(spacing: 6) {
                Button {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(turn.content, forType: .string)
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
                            .font(.system(size: 11.5, weight: .medium))
                    }
                    .foregroundStyle(copied ? Color.green : Color.secondary)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3.5)
                    .background(
                        colorScheme == .dark ? Color.white.opacity(0.05) : Color.black.opacity(0.04),
                        in: RoundedRectangle(cornerRadius: 6, style: .continuous)
                    )
                }
                .buttonStyle(.plain)
                Spacer()
            }
            .frame(height: 24)
            .opacity(isHovered || copied ? 1 : 0)
            .animation(.easeOut(duration: 0.14), value: isHovered)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
        .onHover { hovering in
            isHovered = hovering
        }
    }
}

// MARK: - Source Citation Chip

private struct SourceCitationChip: View {
    let ref: SourceRef
    let action: () -> Void

    @State private var isHovered = false
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        Button(action: action) {
            HStack(spacing: 5) {
                Image(systemName: ref.isPDF ? "doc.richtext" : "doc.text")
                    .font(.system(size: 10.5, weight: .medium))
                Text(ref.display)
                    .font(.system(size: 11.5, design: .monospaced))
            }
            .foregroundStyle(Color.accentColor)
            .padding(.horizontal, 9)
            .padding(.vertical, 4.5)
            .background(
                Color.accentColor.opacity(
                    isHovered
                        ? (colorScheme == .dark ? 0.20 : 0.14)
                        : (colorScheme == .dark ? 0.12 : 0.08)
                ),
                in: Capsule()
            )
            .overlay(
                Capsule()
                    .strokeBorder(
                        Color.accentColor.opacity(isHovered ? 0.38 : 0.22),
                        lineWidth: 1
                    )
            )
        }
        .buttonStyle(.plain)
        .help(ref.fileURL?.path ?? "Open \(ref.rawPath)")
        .onHover { isHovered = $0 }
    }
}

// MARK: - Polished Collapsible Tool Group

private struct ToolGroupView: View {
    let steps: [TurnStep]
    let isLive: Bool

    @State private var expanded: Bool
    @State private var isPillHovered = false
    @Environment(\.colorScheme) private var colorScheme

    init(steps: [TurnStep], defaultExpanded: Bool, isLive: Bool = false) {
        self.steps = steps
        self.isLive = isLive
        self._expanded = State(initialValue: defaultExpanded)
    }

    private var hasRunning: Bool {
        steps.contains {
            if case .tool(_, _, let ok, _) = $0 { return ok == nil }
            return false
        }
    }

    private var hasFailure: Bool {
        steps.contains {
            if case .tool(_, _, let ok, _) = $0 { return ok == false }
            return false
        }
    }

    private var summary: String {
        var reads = 0
        var readFiles = Set<String>()
        var searches = 0
        var other = 0
        var failed = 0

        for step in steps {
            guard case .tool(_, let title, let ok, _) = step else { continue }
            if ok == false { failed += 1 }
            let lower = title.lowercased()
            if lower.hasPrefix("read ") || lower.hasPrefix("view ") {
                reads += 1
                let rest = title.dropFirst(5)
                let file = rest.split(separator: " ").first.map(String.init) ?? String(rest)
                readFiles.insert(file)
            } else if lower.hasPrefix("grep") || lower.hasPrefix("glob") || lower.hasPrefix("find") || lower.hasPrefix("list") {
                searches += 1
            } else {
                other += 1
            }
        }

        var parts: [String] = []
        if reads > 0 {
            let f = readFiles.count
            if reads > f {
                parts.append("Read \(f) \(f == 1 ? "file" : "files") (\(reads)×)")
            } else {
                parts.append("Read \(f) \(f == 1 ? "file" : "files")")
            }
        }
        if searches > 0 {
            parts.append("\(searches) \(searches == 1 ? "search" : "searches")")
        }
        if other > 0 {
            parts.append("\(other) \(other == 1 ? "tool" : "tools")")
        }
        if failed > 0 {
            parts.append("\(failed) failed")
        }
        return parts.isEmpty ? "Thinking" : parts.joined(separator: ", ")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button {
                withAnimation(.easeInOut(duration: 0.18)) {
                    expanded.toggle()
                }
            } label: {
                HStack(spacing: 6) {
                    statusLeadingIcon
                    Text(summary)
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(.secondary)
                    Image(systemName: "chevron.right")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(.tertiary)
                        .rotationEffect(.degrees(expanded ? 90 : 0))
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(
                    isPillHovered
                        ? (colorScheme == .dark ? Color.white.opacity(0.08) : Color.black.opacity(0.06))
                        : (colorScheme == .dark ? Color.white.opacity(0.045) : Color.black.opacity(0.035)),
                    in: Capsule()
                )
                .overlay(
                    Capsule()
                        .strokeBorder(
                            colorScheme == .dark ? Color.white.opacity(0.09) : Color.black.opacity(0.08),
                            lineWidth: 1
                        )
                )
            }
            .buttonStyle(.plain)
            .onHover { isPillHovered = $0 }

            if expanded {
                HStack(alignment: .top, spacing: 10) {
                    Rectangle()
                        .fill(colorScheme == .dark ? Color.white.opacity(0.10) : Color.black.opacity(0.09))
                        .frame(width: 1.5)
                        .padding(.leading, 11)

                    VStack(alignment: .leading, spacing: 7) {
                        ForEach(steps) { step in
                            stepRow(step)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .transition(.opacity.combined(with: .move(edge: .top)))
            }
        }
    }

    @ViewBuilder
    private var statusLeadingIcon: some View {
        if hasRunning || (isLive && steps.isEmpty) {
            ProgressView()
                .controlSize(.mini)
                .scaleEffect(0.75)
                .frame(width: 12, height: 12)
        } else if hasFailure {
            Image(systemName: "exclamationmark.triangle.fill")
                .font(.system(size: 10.5))
                .foregroundStyle(.orange)
        } else {
            Image(systemName: "checkmark")
                .font(.system(size: 10, weight: .semibold))
                .foregroundStyle(Color.green.opacity(0.85))
        }
    }

    @ViewBuilder
    private func stepRow(_ step: TurnStep) -> some View {
        switch step {
        case .thought(_, let text):
            Text(text)
                .font(.system(size: 12))
                .foregroundStyle(.secondary)
                .lineSpacing(3)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.vertical, 1)

        case .tool(_, let title, let ok, let detail):
            HStack(alignment: .firstTextBaseline, spacing: 7) {
                if ok == nil {
                    ProgressView()
                        .controlSize(.mini)
                        .scaleEffect(0.7)
                        .frame(width: 12, height: 12)
                } else {
                    Image(systemName: ok == true ? "checkmark.circle.fill" : "xmark.circle.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(ok == true ? Color.green.opacity(0.8) : Color.red.opacity(0.85))
                }

                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(.system(size: 11.5, design: .monospaced))
                        .foregroundStyle(.primary.opacity(0.82))
                        .lineLimit(2)
                    if !detail.isEmpty {
                        Text(detail)
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .lineLimit(3)
                    }
                }
            }
        }
    }
}

// MARK: - Flow Layout

private struct FlowLayout: Layout {
    var spacing: CGFloat = 6

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let maxW = proposal.width ?? 600
        var x: CGFloat = 0
        var y: CGFloat = 0
        var rowH: CGFloat = 0
        for view in subviews {
            let sz = view.sizeThatFits(.unspecified)
            if x + sz.width > maxW && x > 0 {
                x = 0
                y += rowH + spacing
                rowH = 0
            }
            x += sz.width + spacing
            rowH = max(rowH, sz.height)
        }
        return CGSize(width: maxW, height: y + rowH)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX
        var y = bounds.minY
        var rowH: CGFloat = 0
        for view in subviews {
            let sz = view.sizeThatFits(.unspecified)
            if x + sz.width > bounds.maxX && x > bounds.minX {
                x = bounds.minX
                y += rowH + spacing
                rowH = 0
            }
            view.place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(sz))
            x += sz.width + spacing
            rowH = max(rowH, sz.height)
        }
    }
}
