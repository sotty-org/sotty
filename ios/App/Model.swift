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
    /// The menu on the pane's screen the agent waits on.
    var prompt: Prompt?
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
    /// When each pane's session had last been written as its chat was last on screen; kept per Mac
    /// across launches, so reopening the app doesn't mark every finished agent unread.
    private(set) var seen: [UInt64: Date] = [:] {
        didSet { UserDefaults.standard.set(seen.reduce(into: [String: Date]()) { $0[String($1.key)] = $1.value }, forKey: seenKey) }
    }
    private var seenKey: String { "seen." + (current?.id ?? "") }

    init() { seen = loadSeen() }

    private func loadSeen() -> [UInt64: Date] {
        let stored = UserDefaults.standard.dictionary(forKey: seenKey) as? [String: Date] ?? [:]
        return stored.reduce(into: [:]) { if let id = UInt64($1.key) { $0[id] = $1.value } }
    }

    @ObservationIgnored private var link: Link?
    /// Which Mac `link` goes to.
    @ObservationIgnored private var linkMac: String?
    /// Bumped for every connection, and when one is dropped on purpose: callbacks from an older
    /// connection are ignored.
    @ObservationIgnored private var generation = 0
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

    /// Connects now, starting the retry count over (pull to refresh, Try Again).
    func reconnect() {
        attempts = 0
        connect()
    }

    private func connect() {
        retry?.cancel()
        guard active, let mac = current, link == nil else { return }
        if attempts <= 3 { phase = .connecting }
        generation += 1
        let generation = generation
        let link = Link(pairing: mac.pairing, onReady: { [weak self] in
            guard let self, self.generation == generation else { return }
            greeted = true
            send(.hello(token: mac.pairing.token, device: UIDevice.current.name))
        }, onFrame: { [weak self] frame in
            guard let self, self.generation == generation,
                  let message = try? JSONDecoder().decode(Incoming.self, from: frame) else { return }
            receive(message)
        }, onClose: { [weak self] reason in
            guard let self, self.generation == generation else { return }
            closed(reason)
        })
        self.link = link
        linkMac = mac.id
        link.start()
    }

    /// Drops the connection on purpose: no retry.
    private func disconnect() {
        retry?.cancel()
        generation += 1
        link?.close()
        dropped()
        phase = .offline
    }

    /// The app came to the front or went away. In the background iOS suspends the app soon anyway.
    func setActive(_ active: Bool) {
        self.active = active
        if active { reconnect() } else { disconnect() }
    }

    /// Clears what belonged to the connection that just ended; requests still waiting get an error.
    private func dropped() {
        link = nil
        linkMac = nil
        greeted = false
        keepAlive?.invalidate()
        keepAlive = nil
        for key in chats.keys { chats[key]?.view = nil; chats[key]?.asking = false; chats[key]?.prompt = nil }
        let waiting = replies
        replies = [:]
        for reply in waiting.values { reply(.error(id: nil, code: "Closed")) }
    }

    private func closed(_ reason: LinkError) {
        // TLS went through but the Mac hung up before its welcome: it refused the token or speaks
        // another protocol version. Retrying cannot help, and the Mac counts every refusal.
        let reason = reason == .closed && phase != .online && greeted ? LinkError.outdated : reason
        dropped()
        guard active, ![.rejected, .outdated, .invalidPairing].contains(reason) else {
            phase = .failed(reason)
            return
        }
        attempts += 1
        // Keep trying in the background; after a few failures say so instead of spinning.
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
            keepAlive?.invalidate()
            keepAlive = Timer.scheduledTimer(withTimeInterval: 15, repeats: true) { [weak self] _ in
                Task { @MainActor in self?.send(.catalog) }
            }
            resubscribe()
        case let .catalog(terminals, tabs):
            self.terminals = terminals
            self.tabs = tabs
            // Claude Code writes its log only after the first message: ask again as the pane changes.
            resubscribe()
        case let .chat(view, reset, entries):
            guard let terminal = chats.first(where: { $0.value.view == view })?.key else { return }
            if reset { chats[terminal]?.entries = [] }
            chats[terminal]?.entries += entries
            chats[terminal]?.loaded = true
        case let .prompt(view, prompt):
            guard let terminal = chats.first(where: { $0.value.view == view })?.key else { return }
            chats[terminal]?.prompt = prompt
        case let .watching(id, _), let .ack(id), let .error(id?, _), let .screen(id, _):
            replies.removeValue(forKey: id)?(message)
        case .error(nil, _), .other: break
        }
    }

    /// Sends once the Mac has welcomed this connection (the hello goes before). False when it can't.
    @discardableResult
    private func send(_ message: Outgoing, reply: ((Incoming) -> Void)? = nil) -> Bool {
        guard let link else { return false }
        if case .hello = message {} else if phase != .online { return false }
        let id = nextID
        nextID += 1
        guard link.send(message.json(id: id)) else { return false }
        if let reply { replies[id] = reply }
        return true
    }

    // MARK: Chats

    func open(_ terminal: Terminal) {
        if chats[terminal.id] == nil { chats[terminal.id] = Chat() }
        if let chat = chats[terminal.id], chat.view == nil, !chat.asking { subscribe(terminal.id) }
    }

    func close(_ terminal: Terminal) {
        if let view = chats.removeValue(forKey: terminal.id)?.view { send(.unwatch(view: view)) }
        markSeen(terminal.id)
    }

    /// The pane's chat is on screen: what it has said so far counts as read.
    func markSeen(_ terminal: UInt64) {
        if let at = terminals.first(where: { $0.id == terminal })?.preview?.at { seen[terminal] = at }
    }

    /// The agent finished or said something since its chat was last open on this phone.
    func isUnread(_ terminal: Terminal) -> Bool {
        guard let at = terminal.preview?.at, terminal.status == .done else { return false }
        return seen[terminal.id].map { at > $0 } ?? true
    }

    private func resubscribe() {
        for (terminal, chat) in chats where chat.view == nil && !chat.asking { subscribe(terminal) }
    }

    private func subscribe(_ terminal: UInt64) {
        guard send(.chat(terminal: terminal), reply: { [weak self] reply in
            guard let self else { return }
            switch (reply, chats[terminal] != nil) {
            case let (.watching(_, view), true): chats[terminal]?.view = view
            // Closed while the request was on its way.
            case let (.watching(_, view), false): send(.unwatch(view: view))
            default: chats[terminal]?.loaded = true
            }
            chats[terminal]?.asking = false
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

    /// Picks `option` in the menu the phone shows. False when the Mac no longer has that menu on screen.
    func answer(_ option: Int, of prompt: Prompt, in terminal: Terminal) async -> Bool {
        await withCheckedContinuation { done in
            let sent = send(.answer(terminal: terminal.id, prompt: prompt.key, option: option)) { reply in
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
        currentID = mac.id
        restart()
    }

    func choose(_ mac: Mac) {
        guard mac.id != linkMac else { return }
        currentID = mac.id
        restart()
    }

    func remove(_ mac: Mac) {
        MacStore.remove(mac)
        macs = MacStore.load()
        if current?.id != linkMac { restart() }
    }

    /// Starts over with the current Mac: new pairing details, another Mac, or none left.
    private func restart() {
        disconnect()
        terminals = []; tabs = []; chats = [:]; seen = loadSeen()
        reconnect()
    }
}
