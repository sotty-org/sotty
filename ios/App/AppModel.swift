import SwiftUI
import UIKit
import KelpClientCore

enum RootTab: Hashable { case tabs, macs, settings }

/// App-wide state: paired Macs, the one live connection, navigation and the phone's pane choices.
@MainActor @Observable final class AppModel {
    let backend: any TerminalBackend
    @ObservationIgnored private let store: PairingStore
    @ObservationIgnored private let defaults: UserDefaults
    private(set) var hosts: [HostRecord] = []
    /// The Mac the backend is connected or connecting to.
    private(set) var currentHostID: String?
    var storeError: String?
    var rootTab: RootTab = .tabs
    var tabsPath: [UInt64] = []
    var showPairing = false
    /// The pane the phone last focused in each tab. Local only; the Mac's focus is not changed.
    private(set) var paneChoice: [UInt64: UInt64] = [:]

    init(backend: any TerminalBackend, store: PairingStore = PairingStore(), defaults: UserDefaults = .standard) {
        self.backend = backend; self.store = store; self.defaults = defaults
        loadHosts()
        if hosts.isEmpty { rootTab = .macs }
    }

    var currentHost: HostRecord? { hosts.first { $0.id == currentHostID } }
    /// The Mac to offer when nothing is connected: the last one used, else the most recently added.
    var preferredHost: HostRecord? {
        let last = defaults.string(forKey: "lastHost")
        return hosts.first { $0.id == last } ?? hosts.last
    }

    func loadHosts() {
        do { hosts = try store.load(); storeError = nil }
        catch { storeError = "Saved Macs could not be loaded from the Keychain." }
    }

    /// Validates and saves pasted pairing information, then connects to that Mac.
    func pair(text: String, name: String) throws {
        let pairing = try Pairing(data: Data(text.trimmingCharacters(in: .whitespacesAndNewlines).utf8))
        let record = try store.save(pairing, name: name.isEmpty ? nil : name)
        loadHosts()
        connect(record)
    }

    func connect(_ host: HostRecord) {
        // One Mac at a time: connecting replaces any current connection.
        tabsPath = []
        currentHostID = host.id
        defaults.set(host.id, forKey: "lastHost")
        backend.connect(host.pairing, device: UIDevice.current.name)
        rootTab = .tabs
    }

    func disconnect() {
        tabsPath = []
        backend.disconnect()
        currentHostID = nil
    }

    func remove(_ host: HostRecord) {
        if host.id == currentHostID { disconnect() }
        store.remove(host.id)
        loadHosts()
    }

    func rename(_ host: HostRecord, to name: String) {
        do { try store.rename(host.id, to: name); loadHosts() }
        catch { storeError = "The name could not be saved." }
    }

    func focusedPane(in tab: TabSummary) -> UInt64? {
        TabLayout.focusedPane(in: tab, preferred: paneChoice[tab.tab])
    }

    func focus(_ pane: UInt64, in tab: TabSummary) {
        guard tab.pane(pane).map({ !$0.exited }) == true else { return }
        paneChoice[tab.tab] = pane
        backend.select(pane)
    }
}
