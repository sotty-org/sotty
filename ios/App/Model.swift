import Foundation
import Observation
import UIKit

/// One agent conversation as the phone shows it.
struct Chat {
    var entries: [ChatEntry] = []
    var view: UInt64?
    /// A `chat` request is on its way.
    var asking = false
    /// The first batch has arrived, or the Mac said there is no log yet.
    var loaded = false
}

@MainActor @Observable
final class Model {
    enum Phase: Equatable { case offline, connecting, online, failed(LinkError) }

    private(set) var macs = MacStore.load()
    private(set) var phase = Phase.offline
    private(set) var terminals: [Terminal] = []
    private(set) var tabs: [Tab] = []
    private(set) var chats: [UInt64: Chat] = [:]
    var currentID: String? = UserDefaults.standard.string(forKey: "currentMac") {
        didSet { UserDefaults.standard.set(currentID, forKey: "currentMac") }
    }
    var current: Mac? { macs.first { $0.id == currentID } ?? macs.first }

    @ObservationIgnored private var link: Link?
    @ObservationIgnored private var nextID: UInt64 = 1
    @ObservationIgnored private var replies: [UInt64: (Incoming) -> Void] = [:]
    @ObservationIgnored private var retry: Task<Void, Never>?
    @ObservationIgnored private var attempts = 0
    /// The hello went out on this connection.
    @ObservationIgnored private var greeted = false
    @ObservationIgnored private var active = true
    /// The Mac closes a connection that sends nothing for 30 s.
    @ObservationIgnored private var keepAlive: Timer?

    // MARK: Connection

    func connect() {
        retry?.cancel()
        guard let mac = current, link == nil else { return }
        phase = .connecting
        let link = Link(pairing: mac.pairing, onReady: { [weak self] in
            self?.greeted = true
            self?.send(.hello(token: mac.pairing.token, device: UIDevice.current.name))
        }, onFrame: { [weak self] frame in
            guard let message = try? JSONDecoder().decode(Incoming.self, from: frame) else { return }
            self?.receive(message)
        }, onClose: { [weak self] reason in
            self?.closed(reason)
        })
        self.link = link
        link.start()
    }

    func disconnect() {
        retry?.cancel()
        link?.close()
    }

    /// The app came to the front or went away. In the background iOS suspends the app soon anyway.
    func setActive(_ active: Bool) {
        self.active = active
        if active { attempts = 0; connect() } else { disconnect() }
    }

    private func closed(_ reason: LinkError) {
        link = nil
        keepAlive?.invalidate()
        replies.removeAll()
        for key in chats.keys { chats[key]?.view = nil; chats[key]?.asking = false }
        // TLS went through but the Mac hung up before its welcome: it refused the token or speaks
        // another protocol version. Retrying cannot help, and the Mac counts every refusal.
        let reason = reason == .closed && phase == .connecting && greeted ? LinkError.outdated : reason
        greeted = false
        guard active, ![.rejected, .outdated, .invalidPairing].contains(reason) else {
            phase = reason == .closed ? .offline : .failed(reason)
            return
        }
        attempts += 1
        phase = attempts > 3 ? .failed(reason) : .connecting
        let delay = min(15, 0.5 * pow(2, Double(min(attempts, 6)))) * Double.random(in: 0.5...1)
        retry = Task { [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard !Task.isCancelled else { return }
            self?.connect()
        }
    }

    private func receive(_ message: Incoming) {
        switch message {
        case .welcome:
            greeted = false
            phase = .online
            attempts = 0
            send(.catalog)
            keepAlive = Timer.scheduledTimer(withTimeInterval: 15, repeats: true) { [weak self] _ in
                Task { @MainActor in self?.send(.catalog) }
            }
            // Chats the user had open come back after a reconnect.
            for terminal in chats.keys { subscribe(terminal) }
        case let .catalog(terminals, tabs):
            self.terminals = terminals
            self.tabs = tabs
            // Claude Code writes its log only after the first message: ask again as the pane changes.
            for (terminal, chat) in chats where chat.view == nil && !chat.asking { subscribe(terminal) }
        case let .chat(view, reset, entries):
            guard let terminal = chats.first(where: { $0.value.view == view })?.key else { return }
            if reset { chats[terminal]?.entries = [] }
            chats[terminal]?.entries += entries
            chats[terminal]?.loaded = true
        case let .watching(id, _), let .ack(id), let .error(id?, _), let .screen(id, _):
            replies.removeValue(forKey: id)?(message)
        case .error(nil, _), .other: break
        }
    }

    @discardableResult
    private func send(_ message: Outgoing, reply: ((Incoming) -> Void)? = nil) -> Bool {
        guard let link else { return false }
        let id = nextID
        nextID += 1
        if let reply { replies[id] = reply }
        link.send(message.json(id: id))
        return true
    }

    // MARK: Chats

    func open(_ terminal: Terminal) {
        if chats[terminal.id] == nil { chats[terminal.id] = Chat() }
        if let chat = chats[terminal.id], chat.view == nil, !chat.asking { subscribe(terminal.id) }
    }

    func close(_ terminal: Terminal) {
        if let view = chats.removeValue(forKey: terminal.id)?.view { send(.unwatch(view: view)) }
    }

    private func subscribe(_ terminal: UInt64) {
        guard send(.chat(terminal: terminal), reply: { [weak self] reply in
            self?.chats[terminal]?.asking = false
            switch reply {
            case let .watching(_, view): self?.chats[terminal]?.view = view
            default: self?.chats[terminal]?.loaded = true
            }
        }) else { return }
        chats[terminal]?.asking = true
    }

    /// Sends a message to the agent; true once the Mac has typed it in.
    func say(_ text: String, to terminal: Terminal) async -> Bool {
        await withCheckedContinuation { done in
            let sent = send(.say(terminal: terminal.id, text: text)) { reply in
                if case .ack = reply { done.resume(returning: true) } else { done.resume(returning: false) }
            }
            if !sent { done.resume(returning: false) }
        }
    }

    func press(_ key: String, in terminal: Terminal) { send(.key(terminal: terminal.id, name: key)) }

    func type(_ text: String, in terminal: Terminal) { send(.text(terminal: terminal.id, text: text)) }

    func screen(of terminal: Terminal) async -> String? {
        await withCheckedContinuation { done in
            let sent = send(.screen(terminal: terminal.id)) { reply in
                if case let .screen(_, text) = reply { done.resume(returning: text) } else { done.resume(returning: nil) }
            }
            if !sent { done.resume(returning: nil) }
        }
    }

    // MARK: Macs

    func pair(_ text: String) throws {
        let pairing = try Pairing(text: text)
        let previous = macs.first { $0.id == pairing.fingerprint }
        let mac = Mac(pairing: pairing, name: previous?.name ?? pairing.host.replacingOccurrences(of: ".local", with: ""),
                      addedAt: previous?.addedAt ?? Date())
        MacStore.save(mac)
        macs = MacStore.load()
        choose(mac)
    }

    func choose(_ mac: Mac) {
        guard mac.id != current?.id || link == nil else { return }
        currentID = mac.id
        terminals = []; tabs = []; chats = [:]
        disconnect()
        attempts = 0
        Task { @MainActor in self.connect() }
    }

    func remove(_ mac: Mac) {
        MacStore.remove(mac)
        macs = MacStore.load()
        if mac.id == currentID || current == nil {
            disconnect()
            terminals = []; tabs = []; chats = [:]
            currentID = macs.first?.id
            if current != nil { connect() }
        }
    }
}
