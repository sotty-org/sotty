import SwiftUI
import KelpClientCore

/// Opens a tab on the Mac in one of the folders it lists, in a chosen window when it has several.
struct NewTabSheet: View {
    let model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var folderKey: String?
    @State private var window: UInt64?
    private var backend: any TerminalBackend { model.backend }
    private var actions: TabActions { model.tabActions }
    private var folder: HostFolder? {
        actions.folders.first { $0.key == folderKey } ?? actions.defaultFolder(lastTab: model.lastViewedTab)
    }
    private var busy: Bool { backend.tabRequest.isBusy }

    var body: some View {
        NavigationStack {
            List {
                Text("Opens a shell on your Mac.").font(.subheadline).foregroundStyle(Theme.text2)
                    .listRowBackground(Color.clear).listRowInsets(EdgeInsets(top: 0, leading: 4, bottom: 0, trailing: 4))
                Section {
                    ForEach(actions.folders) { item in
                        let selected = item.key == folder?.key
                        Button { folderKey = item.key } label: {
                            HStack(spacing: 10) {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(item.title.isEmpty ? "Folder" : item.title).font(.system(size: 15)).foregroundStyle(Theme.text).lineLimit(1)
                                    Text(TabLayout.displayPath(item.path, home: actions.homePath) ?? "")
                                        .font(.system(size: 11).monospaced()).foregroundStyle(Theme.text2)
                                        .lineLimit(1).truncationMode(.middle)
                                }
                                Spacer(minLength: 0)
                                if selected { Image(systemName: "checkmark").font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.accent) }
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityAddTraits(selected ? .isSelected : [])
                    }
                } header: {
                    Text("Folder")
                }
                if !actions.windowChoices.isEmpty {
                    Section("Window") {
                        Picker("Window", selection: $window) {
                            ForEach(actions.windowChoices, id: \.window) { choice in Text(choice.label).tag(Optional(choice.window)) }
                        }
                        .pickerStyle(.segmented)
                        .labelsHidden()
                    }
                }
            }
            .scrollContentBackground(.hidden)
            .navigationTitle("New Tab")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } } }
            .safeAreaInset(edge: .bottom) {
                VStack(spacing: 6) {
                    ErrorBanner(backend: backend)
                    Button { open() } label: {
                        Group {
                            if busy { ProgressView() } else { Text(actions.openTitle) }
                        }
                        .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.large)
                    .disabled(busy || folder == nil || !backend.isConnected)
                    .padding(.horizontal, 16).padding(.bottom, 8)
                }
            }
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        .presentationBackground(Theme.sheet)
        .onAppear {
            backend.clearError()
            folderKey = actions.defaultFolder(lastTab: model.lastViewedTab)?.key
            window = actions.windowChoices.first?.window
        }
    }

    /// With one window there is no choice and the Mac uses its frontmost window.
    private func open() {
        guard let folder else { return }
        let choices = actions.windowChoices
        let target = choices.contains { $0.window == window } ? window : nil
        actions.open(folder, window: target)
    }
}
