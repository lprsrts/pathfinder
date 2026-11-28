import PathfinderCore
import SwiftUI

struct ConceptInspectorView: View {
    @Bindable var state: AppState

    var body: some View {
        if let concept = state.selectedConcept, let view = state.selectedView {
            let bucket = view.visualBucket
            let accent = Theme.accentColor(for: bucket)
            let prereqs = state.prerequisites(of: concept.id)
            let dependents = state.dependents(of: concept.id)
            let events = state.events(for: concept.id)

            Form {
                Section("Concept") {
                    LabeledContent("Label") {
                        Text(concept.label)
                            .fontWeight(.medium)
                            .multilineTextAlignment(.trailing)
                    }
                    LabeledContent("Status") {
                        Text("\(bucket.symbol) \(bucket.title)")
                            .fontWeight(.medium)
                            .foregroundStyle(accent)
                    }
                    if !concept.domain.isEmpty {
                        LabeledContent("Domain") {
                            Text(concept.domain)
                                .font(.callout.monospaced())
                                .foregroundStyle(.secondary)
                        }
                    }
                    LabeledContent("ID") {
                        Text(concept.id)
                            .font(.caption.monospaced())
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                    }
                }

                Section("Evidence") {
                    LabeledContent("Local State", value: view.state.label)
                    if let prior = view.prior {
                        LabeledContent("Prior") {
                            Text("\(prior.label) (\(prior.workspaceDisplayName))")
                                .foregroundStyle(Theme.accentColor(for: .prior))
                        }
                    }
                    LabeledContent("Passes / Fails") {
                        Text("\(view.passes) / \(view.fails)")
                            .monospacedDigit()
                    }
                    if !concept.workspaces.isEmpty {
                        LabeledContent(
                            "Workspaces",
                            value: concept.workspaces
                                .map(KnowledgeSnapshot.workspaceDisplayName)
                                .sorted()
                                .joined(separator: ", ")
                        )
                    }
                }

                if !view.openMisconceptions.isEmpty {
                    Section("Open Misconceptions") {
                        ForEach(view.openMisconceptions, id: \.self) { id in
                            let text = state.snapshot.misconceptions[id]?.statement ?? id
                            Label {
                                Text(text)
                                    .font(.callout)
                            } icon: {
                                Image(systemName: "exclamationmark.triangle.fill")
                                    .foregroundStyle(Theme.accentColor(for: .misconception))
                            }
                        }
                    }
                }

                if !prereqs.isEmpty {
                    Section("Builds On") {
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
                    Section("Feeds Into") {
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

                if !events.isEmpty {
                    Section("Event Log (\(events.count))") {
                        ForEach(events.prefix(20)) { event in
                            LabeledContent {
                                Text(formatRelative(event.at))
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            } label: {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(event.kind.displayName)
                                        .font(.callout.weight(.medium))
                                    HStack(spacing: 4) {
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
                            }
                        }
                    }
                }
            }
            .formStyle(.grouped)
            .scrollContentBackground(.hidden)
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

    private func formatRelative(_ unixSecs: Int64) -> String {
        let date = Date(timeIntervalSince1970: TimeInterval(unixSecs))
        let fmt = RelativeDateTimeFormatter()
        fmt.unitsStyle = .abbreviated
        return fmt.localizedString(for: date, relativeTo: Date())
    }
}
