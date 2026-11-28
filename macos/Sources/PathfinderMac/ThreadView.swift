import AppKit
import PathfinderCore
import PDFKit
import SwiftUI
import UniformTypeIdentifiers

struct ThreadView: View {
    @Bindable var state: AppState
    let thread: ThreadRecord

    @FocusState private var isComposerFocused: Bool
    @State private var isDropTargeted = false
    @State private var hoveredSlashCmd: String?
    @State private var showModelPopover = false
    @State private var isAttachHovered = false
    @State private var isModelButtonHovered = false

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

    private var isStreamingThisThread: Bool {
        state.isStreaming && state.streamingThreadId == thread.id
    }

    var body: some View {
        Group {
            if thread.history.isEmpty && !isStreamingThisThread {
                emptyStateView
            } else {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 20) {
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

                            if isStreamingThisThread {
                                if let pending = state.pendingUserMessage, !pending.isEmpty {
                                    TurnRowView(
                                        turn: TurnItem(id: "pending-user", role: "user", content: pending, steps: []),
                                        cwd: thread.cwd,
                                        onOpenSource: { ref in
                                            state.openSourceRef(ref)
                                        }
                                    )
                                    .id("pending-user")
                                }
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
                        .padding(.horizontal, 22)
                        .padding(.vertical, 18)
                        .frame(maxWidth: .infinity)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .scrollEdgeEffectStyle(.soft, for: .top)
                    .onChange(of: thread.history.count) { _, _ in
                        if let last = thread.history.last {
                            withAnimation(.easeOut(duration: 0.16)) {
                                proxy.scrollTo(last.id, anchor: .bottom)
                            }
                        }
                    }
                    .onChange(of: state.pendingUserMessage) { _, newValue in
                        if newValue != nil && isStreamingThisThread {
                            withAnimation(.easeOut(duration: 0.16)) {
                                proxy.scrollTo("streaming-live", anchor: .bottom)
                            }
                        }
                    }
                    .onChange(of: state.streamingText) { _, _ in
                        if isStreamingThisThread {
                            proxy.scrollTo("streaming-live", anchor: .bottom)
                        }
                    }
                }
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            composerBar
        }
        .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
        .environment(\.openURL, OpenURLAction { url in
            if url.scheme == "http" || url.scheme == "https" {
                state.openURLInBrowser(url)
                return .handled
            }
            return .systemAction
        })
    }

    // MARK: - Empty State (Siri-style calm centered mark)

    private var emptyStateView: some View {
        VStack(spacing: 10) {
            Image(systemName: "safari")
                .font(.system(size: 44, weight: .ultraLight))
                .foregroundStyle(.quaternary)
            Text(KnowledgeSnapshot.workspaceDisplayName(thread.cwd))
                .font(.caption)
                .foregroundStyle(.tertiary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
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
        GroupBox {
            VStack(alignment: .leading, spacing: 10) {
                Text(title)
                    .font(.headline)
                Text(body)
                    .font(.subheadline)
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
            .padding(4)
        }
    }

    private func errorBanner(_ message: String) -> some View {
        GroupBox {
            HStack(spacing: 10) {
                Image(systemName: "exclamationmark.circle.fill")
                    .foregroundStyle(.red)
                Text(message)
                    .font(.callout)
                    .textSelection(.enabled)
                Spacer()
                Button("Dismiss") {
                    state.lastError = nil
                }
                .buttonStyle(.accessoryBarAction)
                .controlSize(.small)
                .foregroundStyle(.secondary)
            }
            .padding(2)
        }
    }

    // MARK: - Bottom Composer

    private var matchingSlashCommands: [(cmd: String, desc: String)] {
        guard state.composerText.hasPrefix("/"),
              !state.composerText.contains("\n"),
              !state.composerText.contains(" ")
        else {
            return []
        }
        let lower = state.composerText.lowercased()
        return slashCommands.filter { $0.cmd.hasPrefix(lower) }
    }

    private var canSend: Bool {
        !state.composerText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || state.isStreaming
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
                                        ? Color(nsColor: .unemphasizedSelectedContentBackgroundColor)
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
                    .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                }

                // Unified Liquid Glass composer card:
                // [ optional mini attachment previews ] / [ text input ] / [ +  Model v   (->) ]
                VStack(alignment: .leading, spacing: 0) {
                    if !state.attachedFiles.isEmpty {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 8) {
                                ForEach(state.attachedFiles, id: \.self) { url in
                                    AttachmentPreviewTile(url: url) {
                                        withAnimation(.easeOut(duration: 0.14)) {
                                            state.attachedFiles.removeAll { $0 == url }
                                        }
                                    }
                                }
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 10)
                        }

                        Divider()
                            .opacity(0.6)
                    }

                    if isDropTargeted {
                        Label("Drop files to attach", systemImage: "arrow.down.doc")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(Color.accentColor)
                            .padding(.horizontal, 14)
                            .padding(.top, 8)
                    }

                    TextField(
                        "Ask Pathfinder…",
                        text: $state.composerText,
                        axis: .vertical
                    )
                    .textFieldStyle(.plain)
                    .font(.body)
                    .lineLimit(1...6)
                    .focused($isComposerFocused)
                    .onSubmit {
                        state.sendMessage()
                    }
                    .padding(.horizontal, 14)
                    .padding(.top, 11)
                    .padding(.bottom, 6)

                    HStack(spacing: 6) {
                        Button {
                            state.pickAttachments()
                        } label: {
                            Image(systemName: "plus")
                                .font(.system(size: 13, weight: .medium))
                                .foregroundStyle(isAttachHovered ? .primary : .secondary)
                                .frame(width: 26, height: 26)
                                .background(
                                    isAttachHovered ? Color(nsColor: .quaternaryLabelColor).opacity(0.6) : Color.clear,
                                    in: Circle()
                                )
                                .contentShape(Circle())
                        }
                        .buttonStyle(.plain)
                        .animation(.easeOut(duration: 0.12), value: isAttachHovered)
                        .onHover { isAttachHovered = $0 }
                        .help("Attach files")

                        Button {
                            state.refreshModels(for: thread.id)
                            showModelPopover.toggle()
                        } label: {
                            HStack(spacing: 4) {
                                Text(state.composerModelSummary)
                                    .font(.system(size: 12.5, weight: .medium))
                                    .lineLimit(1)
                                Image(systemName: "chevron.down")
                                    .font(.system(size: 9.5, weight: .semibold))
                                    .foregroundStyle(.tertiary)
                            }
                            .foregroundStyle(isModelButtonHovered || showModelPopover ? .primary : .secondary)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 4)
                            .background(
                                isModelButtonHovered || showModelPopover
                                    ? Color(nsColor: .quaternaryLabelColor).opacity(0.55)
                                    : Color.clear,
                                in: Capsule()
                            )
                            .contentShape(Capsule())
                        }
                        .buttonStyle(.plain)
                        .animation(.easeOut(duration: 0.12), value: isModelButtonHovered)
                        .onHover { isModelButtonHovered = $0 }
                        .popover(isPresented: $showModelPopover, arrowEdge: .top) {
                            ModelPickerPopover(state: state)
                        }
                        .help("Configure System 2, System 1, and Decision models")

                        Spacer(minLength: 8)

                        if state.isStreaming {
                            Button {
                                state.cancelStreaming()
                            } label: {
                                Label("Stop", systemImage: "stop.fill")
                                    .labelStyle(.iconOnly)
                            }
                            .buttonStyle(.glassProminent)
                            .buttonBorderShape(.circle)
                            .controlSize(.regular)
                            .help("Stop response")
                        } else if canSend {
                            Button {
                                state.sendMessage()
                            } label: {
                                Label("Send", systemImage: "arrow.up")
                                    .labelStyle(.iconOnly)
                            }
                            .buttonStyle(.glassProminent)
                            .buttonBorderShape(.circle)
                            .controlSize(.regular)
                            .help("Send message")
                        } else {
                            Button {
                                state.sendMessage()
                            } label: {
                                Label("Send", systemImage: "arrow.up")
                                    .labelStyle(.iconOnly)
                            }
                            .buttonStyle(.glass)
                            .buttonBorderShape(.circle)
                            .controlSize(.regular)
                            .disabled(true)
                            .help("Send message")
                        }
                    }
                    .padding(.horizontal, 10)
                    .padding(.bottom, 8)
                }
                .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
                .onDrop(of: [.fileURL], isTargeted: $isDropTargeted) { providers in
                    handleFileDrop(providers)
                }
            }
            .frame(maxWidth: composerMaxWidth)
            .padding(.horizontal, 14)
            .padding(.top, 6)
            .padding(.bottom, 12)
        }
        .frame(maxWidth: .infinity)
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

// MARK: - Native Popover for System 2 (Main), System 1 (Fast), and Decision Models

private struct ModelPickerPopover: View {
    @Bindable var state: AppState

    enum Tier: String, CaseIterable, Identifiable {
        case system2 = "System 2"
        case system1 = "System 1"
        case decision = "Decision"
        var id: String { rawValue }

        var subtitle: String {
            switch self {
            case .system2: "Deep reasoning, explanations, and synthesis"
            case .system1: "Fast framing, quick turns, and lookups"
            case .decision: "Independent gate and verification model"
            }
        }
    }

    @State private var selectedTier: Tier = .system2
    @State private var filterText: String = ""

    private let effortLevels = ["default", "low", "medium", "high"]

    private var filteredModels: [ModelChoice] {
        let q = filterText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return state.modelSettings.models }
        return state.modelSettings.models.filter {
            $0.label.lowercased().contains(q) || $0.id.lowercased().contains(q)
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Picker("Tier", selection: $selectedTier) {
                ForEach(Tier.allCases) { tier in
                    Text(tier.rawValue).tag(tier)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(maxWidth: .infinity)

            Text(selectedTier.subtitle)
                .font(.caption)
                .foregroundStyle(.secondary)
                .padding(.horizontal, 2)

            Group {
                if selectedTier == .decision {
                    decisionSection
                } else {
                    modelListSection(isSystem2: selectedTier == .system2)
                }
            }
            .frame(height: 256, alignment: .top)
        }
        .padding(14)
        .frame(width: 320)
        .onChange(of: selectedTier) { _, _ in
            filterText = ""
        }
    }

    @ViewBuilder
    private func modelListSection(isSystem2: Bool) -> some View {
        let activeId = isSystem2 ? state.modelSettings.system2 : state.modelSettings.system1
        let optionKey = isSystem2 ? "system2" : "system1"
        let effortKey = isSystem2 ? "effort" : "fast_effort"
        let currentEffort = isSystem2 ? state.modelSettings.effort : state.modelSettings.fastEffort

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .font(.caption)
                    .foregroundStyle(.tertiary)
                TextField("Filter models…", text: $filterText)
                    .textFieldStyle(.plain)
                    .font(.callout)
                if !filterText.isEmpty {
                    Button {
                        filterText = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.caption)
                            .foregroundStyle(.tertiary)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 7, style: .continuous)
                    .strokeBorder(Color(nsColor: .separatorColor).opacity(0.6), lineWidth: 0.5)
            )

            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 2) {
                        if filteredModels.isEmpty {
                            Text("No matching models")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .frame(maxWidth: .infinity, alignment: .center)
                                .padding(.vertical, 24)
                        } else {
                            ForEach(filteredModels) { model in
                                ModelOptionRow(
                                    label: model.label,
                                    isSelected: model.id == activeId
                                ) {
                                    state.setModelOption(optionKey, value: model.id)
                                }
                                .id(model.id)
                            }
                        }
                    }
                    .padding(.vertical, 2)
                }
                .frame(maxHeight: .infinity)
                .onAppear {
                    if let activeId {
                        proxy.scrollTo(activeId, anchor: .center)
                    }
                }
                .onChange(of: selectedTier) { _, _ in
                    if let activeId {
                        proxy.scrollTo(activeId, anchor: .center)
                    }
                }
            }

            Divider()

            HStack(spacing: 10) {
                Text("Effort")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                Picker(
                    "Effort",
                    selection: Binding(
                        get: { currentEffort },
                        set: { state.setModelOption(effortKey, value: $0) }
                    )
                ) {
                    ForEach(effortLevels, id: \.self) { level in
                        Text(level.capitalized).tag(level)
                    }
                }
                .pickerStyle(.segmented)
                .controlSize(.small)
                .labelsHidden()
                .frame(maxWidth: .infinity)
            }
        }
    }

    private var decisionSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Enable Decision Model")
                    .font(.callout)
                Spacer()
                Toggle(
                    "Enable Decision Model",
                    isOn: Binding(
                        get: { state.modelSettings.decisionsOn },
                        set: { state.setDecisionsEnabled($0) }
                    )
                )
                .toggleStyle(.switch)
                .controlSize(.small)
                .labelsHidden()
            }
            .padding(.horizontal, 4)

            Divider()

            if state.modelSettings.decisionAvailable.isEmpty {
                ContentUnavailableView(
                    "No Providers",
                    systemImage: "cpu",
                    description: Text("No decision model providers are configured.")
                )
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(state.modelSettings.decisionAvailable, id: \.self) { provider in
                        ModelOptionRow(
                            label: provider.capitalized,
                            isSelected: state.modelSettings.decisionModel == provider
                        ) {
                            state.setModelOption("decision_model", value: provider)
                        }
                        .disabled(!state.modelSettings.decisionsOn)
                        .opacity(state.modelSettings.decisionsOn ? 1 : 0.45)
                    }
                }
                Spacer(minLength: 0)
            }
        }
    }
}

private struct ModelOptionRow: View {
    let label: String
    let isSelected: Bool
    let action: () -> Void

    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                Text(label)
                    .font(.callout)
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                Spacer(minLength: 6)
                if isSelected {
                    Image(systemName: "checkmark")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Color.accentColor)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(
                rowBackground,
                in: RoundedRectangle(cornerRadius: 6, style: .continuous)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
    }

    private var rowBackground: Color {
        if isSelected {
            return Color(nsColor: .unemphasizedSelectedContentBackgroundColor)
        }
        if isHovered {
            return Color(nsColor: .quaternaryLabelColor).opacity(0.45)
        }
        return .clear
    }
}

// MARK: - Mini Preview Thumbnail Tile for Attached Files

private struct AttachmentPreviewTile: View {
    let url: URL
    let onRemove: () -> Void

    @State private var isHovered = false
    @State private var thumbnail: NSImage?

    var body: some View {
        ZStack(alignment: .topTrailing) {
            Group {
                if let thumbnail {
                    Image(nsImage: thumbnail)
                        .resizable()
                        .scaledToFill()
                } else {
                    Image(nsImage: NSWorkspace.shared.icon(forFile: url.path))
                        .resizable()
                        .scaledToFit()
                        .padding(6)
                }
            }
            .frame(width: 44, height: 44)
            .background(Color(nsColor: .controlBackgroundColor))
            .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .strokeBorder(Color(nsColor: .separatorColor).opacity(0.6), lineWidth: 0.5)
            )

            if isHovered {
                Button(action: onRemove) {
                    Image(systemName: "xmark.circle.fill")
                        .font(.system(size: 14))
                        .symbolRenderingMode(.palette)
                        .foregroundStyle(.white, Color(nsColor: .darkGray))
                }
                .buttonStyle(.plain)
                .offset(x: 5, y: -5)
                .help("Remove \(url.lastPathComponent)")
                .transition(.opacity.combined(with: .scale(scale: 0.8)))
            }
        }
        .help(url.lastPathComponent)
        .animation(.easeOut(duration: 0.12), value: isHovered)
        .onHover { isHovered = $0 }
        .onAppear {
            loadThumbnailIfNeeded()
        }
    }

    private func loadThumbnailIfNeeded() {
        guard thumbnail == nil else { return }
        let ext = url.pathExtension.lowercased()
        if ["png", "jpg", "jpeg", "gif", "webp", "heic", "tiff", "bmp"].contains(ext) {
            thumbnail = NSImage(contentsOf: url)
        } else if ext == "pdf",
                  let doc = PDFDocument(url: url),
                  let page = doc.page(at: 0)
        {
            thumbnail = page.thumbnail(of: NSSize(width: 88, height: 88), for: .mediaBox)
        }
    }
}

// MARK: - Turn Row

private struct TurnRowView: View {
    let turn: TurnItem
    let cwd: String
    let onOpenSource: (SourceRef) -> Void

    @State private var isHovered = false
    @State private var copied = false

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
            Spacer(minLength: 64)
            Text(turn.content)
                .font(.system(size: 13.5))
                .lineSpacing(3)
                .textSelection(.enabled)
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .background(
                    Color(nsColor: .controlBackgroundColor),
                    in: RoundedRectangle(cornerRadius: 16, style: .continuous)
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
                    Label(copied ? "Copied" : "Copy", systemImage: copied ? "checkmark" : "doc.on.doc")
                        .foregroundStyle(copied ? Color.green : Color.secondary)
                }
                .buttonStyle(.accessoryBarAction)
                .controlSize(.small)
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

    var body: some View {
        Button(action: action) {
            Label(ref.display, systemImage: ref.isPDF ? "doc.richtext" : "doc.text")
                .font(.system(size: 11.5, design: .monospaced))
        }
        .buttonStyle(.glass)
        .controlSize(.small)
        .help(ref.fileURL?.path ?? "Open \(ref.rawPath)")
    }
}

// MARK: - Native Collapsible Tool Group

private struct ToolGroupView: View {
    let steps: [TurnStep]
    let isLive: Bool

    @State private var expanded: Bool

    init(steps: [TurnStep], defaultExpanded: Bool, isLive: Bool = false) {
        self.steps = steps
        self.isLive = isLive
        self._expanded = State(initialValue: defaultExpanded)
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
        DisclosureGroup(isExpanded: $expanded) {
            VStack(alignment: .leading, spacing: 7) {
                ForEach(steps) { step in
                    stepRow(step)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.top, 6)
        } label: {
            HStack(spacing: 6) {
                if isLive {
                    ProgressView()
                        .controlSize(.mini)
                }
                Text(summary)
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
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
                        .frame(width: 12, height: 12)
                } else {
                    Image(systemName: ok == true ? "checkmark.circle.fill" : "xmark.circle.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(ok == true ? Color.green : Color.red)
                }

                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(.system(size: 11.5, design: .monospaced))
                        .foregroundStyle(.primary)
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
