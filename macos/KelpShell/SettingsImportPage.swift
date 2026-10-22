// Import 页（docs/design/settings-window.md §4）：来源列表、预览，底部浮着按钮条。

import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct ImportPageView: View {
    @ObservedObject var model: SettingsModel
    var title: String
    var window: () -> NSWindow?

    var body: some View {
        let labels = model.state.import.labels
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Text(title).font(.title2.bold())
                VStack(alignment: .leading, spacing: 4) {
                    Text(labels.title).font(.headline)
                    Text(labels.intro).foregroundStyle(.secondary)
                }
                SourceList(model: model, choose: chooseFile)
                PreviewView(preview: model.state.import.preview, labels: labels)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(20)
        }
        .safeAreaInset(edge: .bottom) {
            ImportFooter(model: model)
        }
    }

    private func chooseFile() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        if let type = UTType(filenameExtension: "itermcolors") {
            panel.allowedContentTypes = [type]
        }
        let done: (NSApplication.ModalResponse) -> Void = { response in
            if response == .OK, let url = panel.url {
                model.chooseFile(url.path)
            }
        }
        if let window = window() {
            panel.beginSheetModal(for: window, completionHandler: done)
        } else {
            done(panel.runModal())
        }
    }
}

/// 浮在内容上的按钮条，整个窗口唯一自己加玻璃的地方（settings-pages.md §3.1）：macOS 26 及以上
/// 用 Liquid Glass，14–15 用 material。"降低透明度"打开时用不透明的背景。
struct ImportFooter: View {
    @ObservedObject var model: SettingsModel
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    var body: some View {
        if #available(macOS 26, *), !reduceTransparency {
            bar(glass: true)
                .glassEffect(.regular, in: .rect(cornerRadius: 16))
                .padding(12)
        } else {
            bar(glass: false)
                .background {
                    if reduceTransparency {
                        Color(nsColor: .windowBackgroundColor)
                    } else {
                        Rectangle().fill(.regularMaterial)
                    }
                }
        }
    }

    private func bar(glass: Bool) -> some View {
        let labels = model.state.import.labels
        return VStack(alignment: .leading, spacing: 10) {
            if let status = model.state.import.status {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(status.text)
                        .foregroundStyle(status.error ? Color.red : Color.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                    Spacer()
                    if status.reveal != nil {
                        Button(labels.reveal, action: model.reveal)
                    }
                }
            }
            HStack(spacing: 12) {
                styled(Button(labels.openSettingsFile, action: model.openSettingsFile), glass: glass, prominent: false)
                Spacer()
                styled(Button(labels.import, action: model.importNow), glass: glass, prominent: true)
                    .keyboardShortcut(.defaultAction)
                    .disabled(!model.state.import.canImport)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
    }

    @ViewBuilder
    private func styled(_ button: some View, glass: Bool, prominent: Bool) -> some View {
        if #available(macOS 26, *), glass {
            if prominent {
                button.buttonStyle(.glassProminent)
            } else {
                button.buttonStyle(.glass)
            }
        } else {
            button
        }
    }
}

struct SourceList: View {
    @ObservedObject var model: SettingsModel
    var choose: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            ForEach(Array(model.state.import.sources.enumerated()), id: \.offset) { index, source in
                if index > 0 { Divider() }
                HStack(spacing: 10) {
                    // 选来源的部分合成一个辅助功能元素；"Choose File…" 放在它外面，VoiceOver 才能
                    // 单独按到。
                    HStack(spacing: 10) {
                        Image(systemName: source.selected ? "largecircle.fill.circle" : "circle")
                            .foregroundStyle(source.enabled ? Color.accentColor : Color.secondary)
                            .accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(source.name)
                            Text(source.detail)
                                .font(.callout)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                        Spacer(minLength: 0)
                    }
                    .contentShape(Rectangle())
                    .onTapGesture {
                        if source.enabled { model.select(index) }
                    }
                    .accessibilityElement(children: .combine)
                    .accessibilityAddTraits(source.selected ? [.isButton, .isSelected] : .isButton)
                    .accessibilityAction { if source.enabled { model.select(index) } }
                    if source.choose {
                        Button(model.state.import.labels.chooseFile, action: choose)
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .opacity(source.enabled || source.choose ? 1 : 0.5)
            }
        }
        .background(RoundedRectangle(cornerRadius: 8).fill(Color(nsColor: .controlBackgroundColor)))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color(nsColor: .separatorColor)))
    }
}

struct PreviewView: View {
    var preview: ImportState.PreviewState?
    var labels: ImportState.Labels

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            if let preview {
                if let error = preview.error {
                    Text(error).foregroundStyle(.red)
                }
                if let notice = preview.notice {
                    Text(notice).foregroundStyle(.red)
                }
                if let summary = preview.summary {
                    Text(summary).foregroundStyle(.secondary)
                }
                ForEach(Array((preview.sections ?? []).enumerated()), id: \.offset) { _, section in
                    if !section.rows.isEmpty {
                        SectionView(section: section)
                    }
                }
                FileList(title: labels.readFrom, files: preview.readFrom ?? [])
                FileList(title: labels.files, files: preview.files ?? [])
            } else {
                Text(labels.noSource).foregroundStyle(.secondary)
            }
        }
    }
}

/// 一组路径，空的不显示。
struct FileList: View {
    var title: String
    var files: [String]

    var body: some View {
        if !files.isEmpty {
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.subheadline.weight(.semibold))
                ForEach(files, id: \.self) { Text($0).font(.callout.monospaced()).textSelection(.enabled) }
            }
        }
    }
}

struct SectionView: View {
    var section: ImportState.Section

    private var color: Color {
        switch section.style {
        case "imported": return .green
        case "approximate": return .orange
        default: return .secondary
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Circle().fill(color).frame(width: 8, height: 8).accessibilityHidden(true)
                Text("\(section.title) (\(section.rows.count))").font(.subheadline.weight(.semibold))
            }
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 16, verticalSpacing: 4) {
                ForEach(Array(section.rows.enumerated()), id: \.offset) { _, row in
                    GridRow {
                        Text(row.label).font(.callout.monospaced())
                        VStack(alignment: .leading, spacing: 2) {
                            if let value = row.value {
                                Text(value).font(.callout.monospaced())
                            }
                            if let note = row.note {
                                Text(note).font(.callout).foregroundStyle(.secondary)
                            }
                        }
                    }
                }
            }
            .textSelection(.enabled)
        }
    }
}
