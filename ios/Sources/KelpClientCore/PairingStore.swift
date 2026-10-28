import Foundation
import Security

/// A paired Mac. The certificate fingerprint identifies it and is its Keychain account.
public struct HostRecord: Codable, Equatable, Identifiable, CustomReflectable {
    public var id: String { pairing.fingerprint }
    public var pairing: Pairing
    public var name: String
    public var addedAt: Date
    /// The pairing's own mirror redacts the token.
    public var customMirror: Mirror {
        Mirror(self, children: ["name": name, "addedAt": addedAt, "pairing": pairing], displayStyle: .struct)
    }
    public init(pairing: Pairing, name: String? = nil, addedAt: Date = Date()) {
        self.pairing = pairing; self.addedAt = addedAt
        let trimmed = name?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        self.name = String((trimmed.isEmpty ? pairing.host : trimmed).prefix(64))
    }
}

/// Secret storage keyed by account. The system implementation is the Keychain; tests use memory.
public protocol SecretItems {
    func read(_ account: String) throws -> Data?
    func write(_ account: String, _ data: Data) throws
    func delete(_ account: String)
    func accounts() throws -> [String]
}

public struct KeychainItems: SecretItems {
    public let service: String
    public init(service: String = "app.kelp.ios.direct-pairing") { self.service = service }
    private func base(_ account: String? = nil) -> [String: Any] {
        var query: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service]
        if let account { query[kSecAttrAccount as String] = account }
        return query
    }
    public func read(_ account: String) throws -> Data? {
        var query = base(account)
        query[kSecReturnData as String] = true; query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let code = SecItemCopyMatching(query as CFDictionary, &result)
        if code == errSecItemNotFound { return nil }
        guard code == errSecSuccess, let data = result as? Data else { throw ClientError.invalidPairing }
        return data
    }
    public func write(_ account: String, _ data: Data) throws {
        let attributes: [String: Any] = [kSecValueData as String: data, kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly]
        let result = SecItemUpdate(base(account) as CFDictionary, attributes as CFDictionary)
        if result == errSecItemNotFound {
            guard SecItemAdd(base(account).merging(attributes) { _, new in new } as CFDictionary, nil) == errSecSuccess else { throw ClientError.invalidPairing }
        } else if result != errSecSuccess { throw ClientError.invalidPairing }
    }
    public func delete(_ account: String) { SecItemDelete(base(account) as CFDictionary) }
    public func accounts() throws -> [String] {
        var query = base()
        query[kSecReturnAttributes as String] = true; query[kSecMatchLimit as String] = kSecMatchLimitAll
        var result: CFTypeRef?
        let code = SecItemCopyMatching(query as CFDictionary, &result)
        if code == errSecItemNotFound { return [] }
        guard code == errSecSuccess, let items = result as? [[String: Any]] else { throw ClientError.invalidPairing }
        return items.compactMap { $0[kSecAttrAccount as String] as? String }
    }
}

public final class MemorySecretItems: SecretItems {
    public var items: [String: Data] = [:]
    public init() {}
    public func read(_ account: String) throws -> Data? { items[account] }
    public func write(_ account: String, _ data: Data) throws { items[account] = data }
    public func delete(_ account: String) { items.removeValue(forKey: account) }
    public func accounts() throws -> [String] { Array(items.keys) }
}

/// One Keychain item per Mac. The single `current-host` item from the first version is migrated on load.
public struct PairingStore {
    static let legacyAccount = "current-host"
    let items: SecretItems
    public init(items: SecretItems = KeychainItems()) { self.items = items }

    public func load() throws -> [HostRecord] {
        try migrateLegacy()
        var records: [HostRecord] = []
        for account in try items.accounts() where account != Self.legacyAccount {
            guard let data = try items.read(account) else { continue }
            // A damaged item is skipped, not fatal: other Macs remain usable and the user can pair again.
            guard let record = try? JSONDecoder().decode(HostRecord.self, from: data), (try? record.pairing.validate()) != nil,
                  record.pairing.fingerprint == account else { continue }
            records.append(record)
        }
        return records.sorted { ($0.addedAt, $0.id) < ($1.addedAt, $1.id) }
    }

    /// Saves a Mac. Pairing again after the Mac restarts sharing produces a new certificate at the
    /// same address; that replaces the old record and keeps its name.
    @discardableResult public func save(_ pairing: Pairing, name: String? = nil) throws -> HostRecord {
        try pairing.validate()
        let existing = try load()
        let replaced = existing.filter { $0.id != pairing.fingerprint && $0.pairing.host == pairing.host && $0.pairing.port == pairing.port }
        let same = existing.first { $0.id == pairing.fingerprint }
        let record = HostRecord(pairing: pairing, name: name ?? same?.name ?? replaced.first?.name, addedAt: same?.addedAt ?? replaced.first?.addedAt ?? Date())
        try items.write(pairing.fingerprint, JSONEncoder().encode(record))
        for old in replaced { items.delete(old.id) }
        return record
    }

    public func rename(_ fingerprint: String, to name: String) throws {
        guard var record = try load().first(where: { $0.id == fingerprint }) else { return }
        record = HostRecord(pairing: record.pairing, name: name, addedAt: record.addedAt)
        try items.write(fingerprint, JSONEncoder().encode(record))
    }

    public func remove(_ fingerprint: String) { items.delete(fingerprint) }

    private func migrateLegacy() throws {
        guard let data = try items.read(Self.legacyAccount) else { return }
        if let pairing = try? Pairing(data: data), try items.read(pairing.fingerprint) == nil {
            try items.write(pairing.fingerprint, JSONEncoder().encode(HostRecord(pairing: pairing)))
        }
        // An unreadable or older-version item cannot connect anyway; drop it rather than keep a secret around.
        items.delete(Self.legacyAccount)
    }
}
