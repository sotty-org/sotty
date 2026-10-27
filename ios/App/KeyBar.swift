import SwiftUI
import KelpClientCore

/// Keys above the software keyboard, all with the same key cap. Ctrl and Alt are one-shot.
struct KeyBar: View {
    @Binding var modifiers: OneShotModifiers
    let send: (TerminalInput) -> Void
    let paste: (String) -> Void
    let keyboardVisible: Bool
    let toggleKeyboard: () -> Void
    var body: some View {
        HStack(spacing: 0) {
            ScrollView(.horizontal) {
                HStack(spacing: 5) {
                    key("esc", label: "Escape") { send(modifiers.consume(key: "Escape")) }
                    modifier("ctrl", .control, label: "Control")
                    modifier("alt", .alt, label: "Option")
                    key("tab", label: "Tab") { send(modifiers.consume(key: "Tab")) }
                    ArrowPad { send(modifiers.consume(key: $0)) }
                    ForEach(["~", "|", "/"], id: \.self) { character in
                        key(character, label: character == "|" ? "Vertical Bar" : character == "~" ? "Tilde" : "Slash") {
                            send(modifiers.consume(text: character))
                        }
                    }
                    // PasteButton reads the pasteboard without the system "Allow Paste" prompt on every
                    // tap. Its look is limited, so it gets the key cap color and shape.
                    PasteButton(payloadType: String.self) { values in
                        let text = values.joined(separator: "\n")
                        Task { @MainActor in modifiers.clear(); paste(text) }
                    }
                    .labelStyle(.iconOnly).buttonBorderShape(.roundedRectangle(radius: 7)).tint(Theme.keycap)
                    .controlSize(.small).frame(height: KeyCap.height)
                }
                .padding(.horizontal, 6)
            }
            .scrollIndicators(.hidden)
            key(nil, systemImage: keyboardVisible ? "keyboard.chevron.compact.down" : "keyboard",
                label: keyboardVisible ? "Hide Keyboard" : "Show Keyboard", action: toggleKeyboard)
                .padding(.trailing, 6)
        }
        .padding(.vertical, 6)
        .background(Theme.keyBar)
        .overlay(alignment: .top) { Theme.keyBarBorder.frame(height: 1) }
    }
    private func key(_ title: String?, systemImage: String? = nil, label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Group {
                if let systemImage { Image(systemName: systemImage).font(.system(size: 14, weight: .semibold)) }
                else { Text(title ?? "") }
            }
        }
        .buttonStyle(KeyCap(on: false))
        .accessibilityLabel(label)
    }
    private func modifier(_ title: String, _ modifier: KeyModifiers, label: String) -> some View {
        let on = modifiers.armed.contains(modifier)
        return Button(title) { modifiers.toggle(modifier) }
            .buttonStyle(KeyCap(on: on))
            .accessibilityLabel(label)
            .accessibilityValue(on ? "On for the next key" : "Off")
    }
}

struct KeyCap: ButtonStyle {
    static let height: CGFloat = 34
    let on: Bool
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 12, weight: .semibold, design: .monospaced))
            .foregroundStyle(on ? Theme.accentInk : Theme.keycapText)
            .padding(.horizontal, 8)
            .frame(minWidth: 36, minHeight: Self.height, maxHeight: Self.height)
            .background(on ? Theme.accent : Theme.keycap, in: RoundedRectangle(cornerRadius: 7))
            .opacity(configuration.isPressed ? 0.65 : 1)
            .contentShape(RoundedRectangle(cornerRadius: 7))
    }
}

/// Up on top, left/down/right below, in one key cap.
struct ArrowPad: View {
    let press: (String) -> Void
    var body: some View {
        Grid(horizontalSpacing: 1, verticalSpacing: 0) {
            GridRow {
                Color.clear.frame(width: 1, height: 1)
                arrow("chevron.up", "ArrowUp", "Up Arrow")
                Color.clear.frame(width: 1, height: 1)
            }
            GridRow {
                arrow("chevron.left", "ArrowLeft", "Left Arrow")
                arrow("chevron.down", "ArrowDown", "Down Arrow")
                arrow("chevron.right", "ArrowRight", "Right Arrow")
            }
        }
        .padding(.horizontal, 3)
        .frame(height: KeyCap.height)
        .background(Theme.keycap, in: RoundedRectangle(cornerRadius: 7))
    }
    private func arrow(_ symbol: String, _ key: String, _ label: String) -> some View {
        Button { press(key) } label: {
            Image(systemName: symbol).font(.system(size: 9, weight: .bold)).foregroundStyle(Theme.keycapText)
                .frame(width: 26, height: KeyCap.height / 2).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
    }
}
