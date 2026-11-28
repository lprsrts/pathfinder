import PathfinderCore
import SwiftUI

struct ThreadView: View {
    @Bindable var state: AppState
    let thread: ThreadRecord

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
                // Clean centered empty state (never collapses)
                VStack(spacing: 14) {
                    Spacer()
                    Image(systemName: "folder")
                        .font(.system(size: 28, weight: .light))
                        .foregroundStyle(.secondary)
                    Text(KnowledgeSnapshot.workspaceDisplayName(thread.cwd))
                        .font(.title3.weight(.semibold))
                    Text("Ask a question to get grounded sources, or describe what you want to understand.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 380)
                    HStack(spacing: 8) {
                        quickPill("/plan", label: "Start a Plan")
                        quickPill("/find ", label: "Search Files")
                        Button("Knowledge Graph") {
                            state.openRightTab(.graph)
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                    .padding(.top, 4)
                    Spacer()
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 18) {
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
                                streamingBubble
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
                                HStack(spacing: 8) {
                                    Image(systemName: "exclamationmark.circle.fill")
                                        .foregroundStyle(.red)
                                    Text(err)
                                        .font(.callout)
                                    Spacer()
                                    Button("Dismiss") { state.lastError = nil }
                                        .buttonStyle(.borderless)
                                }
                                .padding(12)
                                .background(Color.red.opacity(0.08), in: RoundedRectangle(cornerRadius: 10))
                                .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.red.opacity(0.25)))
                            }
                        }
                        .padding(.horizontal, 24)
                        .padding(.vertical, 20)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .onChange(of: thread.history.count) { _, _ in
                        if let last = thread.history.last {
                            withAnimation(.easeOut(duration: 0.15)) {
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
        .background(Color(nsColor: .textBackgroundColor))
    }

    private func quickPill(_ cmd: String, label: String) -> some View {
        Button(label) {
            state.composerText = cmd
        }
        .buttonStyle(.bordered)
        .controlSize(.small)
    }

    private var streamingBubble: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !state.streamingSteps.isEmpty {
                ToolGroupView(steps: state.streamingSteps, defaultExpanded: true)
            }
            if !state.streamingText.isEmpty {
                Text(state.streamingText)
                    .font(.body)
                    .textSelection(.enabled)
            } else {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Thinking…")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
            }
        }
    }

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
                .font(.callout.weight(.semibold))
            Text(body)
                .font(.callout)
                .foregroundStyle(.secondary)
            HStack {
                Spacer()
                Button(secondaryLabel) {
                    state.sendMessage(secondaryCmd)
                }
                .buttonStyle(.bordered)
                Button(primaryLabel) {
                    state.sendMessage(primaryCmd)
                }
                .buttonStyle(.borderedProminent)
            }
        }
        .padding(14)
        .background(Color.secondary.opacity(0.06), in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.secondary.opacity(0.20)))
    }

    private var matchingSlashCommands: [(cmd: String, desc: String)] {
        let trimmed = state.composerText.trimmingCharacters(in: .whitespaces)
        guard trimmed.hasPrefix("/"), !trimmed.contains("\n"), !trimmed.contains(" ") else {
            return []
        }
        return slashCommands.filter { $0.cmd.hasPrefix(trimmed.lowercased()) }
    }

    private var composerBar: some View {
        VStack(alignment: .leading, spacing: 6) {
            if !matchingSlashCommands.isEmpty {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(matchingSlashCommands, id: \.cmd) { item in
                        Button {
                            state.composerText = item.cmd + " "
                        } label: {
                            HStack {
                                Text(item.cmd)
                                    .font(.callout.monospaced().weight(.medium))
                                Text(item.desc)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                Spacer()
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 5)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(6)
                .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.secondary.opacity(0.18)))
                .padding(.horizontal, 16)
            }

            if !state.attachedFiles.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(state.attachedFiles, id: \.self) { url in
                            HStack(spacing: 4) {
                                Image(systemName: "paperclip")
                                    .font(.caption2)
                                Text(url.lastPathComponent)
                                    .font(.caption)
                                Button {
                                    state.attachedFiles.removeAll { $0 == url }
                                } label: {
                                    Image(systemName: "xmark.circle.fill")
                                        .font(.caption2)
                                }
                                .buttonStyle(.plain)
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 4)
                            .background(Color.secondary.opacity(0.12), in: Capsule())
                        }
                    }
                    .padding(.horizontal, 18)
                }
            }

            VStack(spacing: 6) {
                HStack(alignment: .bottom, spacing: 8) {
                    Button {
                        state.pickAttachments()
                    } label: {
                        Image(systemName: "plus")
                            .font(.system(size: 14, weight: .medium))
                            .foregroundStyle(.secondary)
                            .frame(width: 24, height: 24)
                    }
                    .buttonStyle(.plain)
                    .help("Attach files")

                    TextField("Describe a task, ask a question, or type / for commands…", text: $state.composerText, axis: .vertical)
                        .textFieldStyle(.plain)
                        .lineLimit(1...6)
                        .onSubmit {
                            state.sendMessage()
                        }

                    Button {
                        state.sendMessage()
                    } label: {
                        Image(systemName: state.isStreaming ? "stop.circle.fill" : "arrow.up.circle.fill")
                            .font(.system(size: 20))
                            .foregroundStyle(
                                state.composerText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !state.isStreaming
                                    ? Color.secondary.opacity(0.4)
                                    : Color.accentColor
                            )
                    }
                    .buttonStyle(.plain)
                    .disabled(state.composerText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !state.isStreaming)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 9)
                .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.secondary.opacity(0.22)))

                HStack(spacing: 10) {
                    HStack(spacing: 4) {
                        Image(systemName: "folder")
                            .font(.caption2)
                        Text(KnowledgeSnapshot.workspaceDisplayName(thread.cwd))
                            .font(.caption)
                    }
                    .foregroundStyle(.secondary)

                    if let part = thread.activePart {
                        Text("· \(part.statusSymbol) \(part.title)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    Spacer()
                    if let main = thread.modelMain {
                        Text(main)
                            .font(.caption.monospaced())
                            .foregroundStyle(.secondary)
                    }
                    Text(thread.mode)
                        .font(.caption2.weight(.medium))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Color.secondary.opacity(0.10), in: Capsule())
                }
                .padding(.horizontal, 4)
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 12)
            .padding(.top, 4)
        }
    }
}

// MARK: - Turn Row & Tool Groups

private struct TurnRowView: View {
    let turn: TurnItem
    let cwd: String
    let onOpenSource: (SourceRef) -> Void

    var body: some View {
        let citations = CitationParser.extract(from: turn.content, cwd: cwd)

        VStack(alignment: .leading, spacing: 8) {
            if !turn.steps.isEmpty {
                ToolGroupView(steps: turn.steps, defaultExpanded: false)
            }

            if turn.role == "user" {
                HStack {
                    Spacer(minLength: 48)
                    Text(turn.content)
                        .font(.body)
                        .textSelection(.enabled)
                        .padding(.horizontal, 14)
                        .padding(.vertical, 10)
                        .background(Color.accentColor.opacity(0.12), in: RoundedRectangle(cornerRadius: 12))
                }
            } else {
                VStack(alignment: .leading, spacing: 8) {
                    markdownText(turn.content)
                        .font(.body)
                        .textSelection(.enabled)

                    if !citations.isEmpty {
                        FlowLayout(spacing: 6) {
                            ForEach(citations) { ref in
                                Button {
                                    onOpenSource(ref)
                                } label: {
                                    HStack(spacing: 5) {
                                        Image(systemName: ref.isPDF ? "doc.richtext" : "doc.text")
                                            .font(.caption2)
                                        Text(ref.display)
                                            .font(.caption.monospaced())
                                    }
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 4)
                                    .background(Color.accentColor.opacity(0.10), in: Capsule())
                                    .foregroundStyle(Color.accentColor)
                                }
                                .buttonStyle(.plain)
                                .help(ref.fileURL?.path ?? "Open \(ref.rawPath)")
                            }
                        }
                        .padding(.top, 2)
                    }
                }
            }
        }
    }

    private func markdownText(_ raw: String) -> Text {
        if let attr = try? AttributedString(
            markdown: raw,
            options: AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        ) {
            return Text(attr)
        }
        return Text(raw)
    }
}

private struct ToolGroupView: View {
    let steps: [TurnStep]
    @State private var expanded: Bool

    init(steps: [TurnStep], defaultExpanded: Bool) {
        self.steps = steps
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
            VStack(alignment: .leading, spacing: 4) {
                ForEach(steps) { step in
                    switch step {
                    case .thought(_, let text):
                        Text(text)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .padding(.vertical, 2)
                    case .tool(_, let title, let ok, let detail):
                        HStack(alignment: .firstTextBaseline, spacing: 6) {
                            Image(systemName: ok == false ? "xmark.circle" : (ok == true ? "checkmark.circle" : "clock"))
                                .font(.caption2)
                                .foregroundStyle(ok == false ? .red : (ok == true ? .green : .secondary))
                            VStack(alignment: .leading, spacing: 2) {
                                Text(title)
                                    .font(.caption.monospaced())
                                    .foregroundStyle(.secondary)
                                if !detail.isEmpty {
                                    Text(detail)
                                        .font(.caption2.monospaced())
                                        .foregroundStyle(.tertiary)
                                        .lineLimit(3)
                                }
                            }
                        }
                    }
                }
            }
            .padding(.top, 4)
        } label: {
            Text(summary)
                .font(.caption.monospaced())
                .foregroundStyle(.secondary)
        }
        .tint(.secondary)
    }
}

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
