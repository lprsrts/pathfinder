import PathfinderCore
import SwiftUI

struct ConceptInspectorView: View {
    @Bindable var state: AppState

    var body: some View {
        if let concept = state.selectedConcept, let view = state.selectedView {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    header(concept: concept, view: view)
                    Divider()
                    stateDetails(concept: concept, view: view)

                    if !view.openMisconceptions.isEmpty {
                        Divider()
                        misconceptionsSection(ids: view.openMisconceptions)
                    }

                    let prereqs = state.prerequisites(of: concept.id)
                    let dependents = state.dependents(of: concept.id)
                    if !prereqs.isEmpty || !dependents.isEmpty {
                        Divider()
                        relationsSection(prereqs: prereqs, dependents: dependents)
                    }

                    let events = state.events(for: concept.id)
                    if !events.isEmpty {
                        Divider()
                        timelineSection(events: events)
                    }
                }
                .padding(16)
            }
            .frame(minWidth: 260)
        } else {
            ContentUnavailableView(
                "Select a Concept",
                systemImage: "cursorarrow.click",
                description: Text("Click any node in the DAG to inspect its evidence, prerequisites, and event history.")
            )
            .frame(minWidth: 260)
        }
    }

    private func header(concept: Concept, view: ConceptView) -> some View {
        let bucket = view.visualBucket
        let accent = Theme.accentColor(for: bucket)

        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Text("\(bucket.symbol) \(bucket.title)")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(accent)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(accent.opacity(0.14), in: Capsule())

                if !concept.domain.isEmpty {
                    Text(concept.domain)
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(Color.secondary.opacity(0.12), in: Capsule())
                }
            }

            Text(concept.label)
                .font(.title3.weight(.semibold))

            Text(concept.id)
                .font(.caption.monospaced())
                .foregroundStyle(.secondary)
                .textSelection(.enabled)
        }
    }

    private func stateDetails(concept: Concept, view: ConceptView) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Evidence")
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)

            Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 6) {
                GridRow {
                    Text("Local state").foregroundStyle(.secondary)
                    Text(view.state.label).fontWeight(.medium)
                }
                if let prior = view.prior {
                    GridRow {
                        Text("Prior").foregroundStyle(.secondary)
                        Text("\(prior.label) (\(prior.workspaceDisplayName))")
                            .foregroundStyle(Theme.accentColor(for: .prior))
                    }
                }
                GridRow {
                    Text("Passes / Fails").foregroundStyle(.secondary)
                    Text("\(view.passes) / \(view.fails)").monospacedDigit()
                }
                if !concept.workspaces.isEmpty {
                    GridRow {
                        Text("Workspaces").foregroundStyle(.secondary)
                        Text(concept.workspaces.map(KnowledgeSnapshot.workspaceDisplayName).sorted().joined(separator: ", "))
                    }
                }
            }
            .font(.callout)
        }
    }

    private func misconceptionsSection(ids: [String]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Label("Open Misconceptions", systemImage: "exclamationmark.triangle.fill")
                .font(.caption.weight(.semibold))
                .foregroundStyle(Theme.accentColor(for: .misconception))

            ForEach(ids, id: \.self) { id in
                let text = state.snapshot.misconceptions[id]?.statement ?? id
                Text(text)
                    .font(.callout)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Theme.accentColor(for: .misconception).opacity(0.10), in: RoundedRectangle(cornerRadius: 8))
            }
        }
    }

    private func relationsSection(prereqs: [Concept], dependents: [Concept]) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            if !prereqs.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Builds on")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                    ForEach(prereqs) { c in
                        Button {
                            state.selectAndFocus(c.id)
                        } label: {
                            Label(c.label, systemImage: "arrow.up.left")
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .buttonStyle(.link)
                    }
                }
            }

            if !dependents.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Feeds into")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                    ForEach(dependents) { c in
                        Button {
                            state.selectAndFocus(c.id)
                        } label: {
                            Label(c.label, systemImage: "arrow.down.right")
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .buttonStyle(.link)
                    }
                }
            }
        }
    }

    private func timelineSection(events: [KnowledgeEvent]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Event Log (\(events.count))")
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)

            ForEach(events.prefix(20)) { event in
                VStack(alignment: .leading, spacing: 2) {
                    HStack {
                        Text(event.kind.displayName)
                            .font(.callout.weight(.medium))
                        Spacer()
                        Text(formatRelative(event.at))
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                    HStack(spacing: 6) {
                        Text(KnowledgeSnapshot.workspaceDisplayName(event.workspace))
                            .font(.caption2.monospaced())
                            .foregroundStyle(.secondary)
                        if let note = event.noteSnippet {
                            Text("· \(note)")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                    }
                }
                .padding(.vertical, 3)
            }
        }
    }

    private func formatRelative(_ unixSecs: Int64) -> String {
        let date = Date(timeIntervalSince1970: TimeInterval(unixSecs))
        let fmt = RelativeDateTimeFormatter()
        fmt.unitsStyle = .abbreviated
        return fmt.localizedString(for: date, relativeTo: Date())
    }
}
