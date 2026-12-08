import Foundation
import Security

/// What the pairing code on the Mac carries (Sotty ▸ Share to iPhone).
struct Pairing: Codable, Equatable {
    let version: Int
    let host: String
    let port: UInt16
    let fingerprint: String
    let token: String
    /// Other addresses of the same Mac, tried after `host`.
    let addresses: [String]?

    init(text: String) throws {
        let data = Data(text.trimmingCharacters(in: .whitespacesAndNewlines).utf8)
        guard data.count <= 4096, let pairing = try? JSONDecoder().decode(Pairing.self, from: data) else { throw LinkError.invalidPairing }
        self = pairing
        guard isValid else { throw LinkError.invalidPairing }
    }

    var isValid: Bool {
        let hex = { (s: String) in s.utf8.count == 64 && s.allSatisfy { $0.isHexDigit && !$0.isUppercase } }
        return version >= 2 && port != 0 && !host.isEmpty && hex(fingerprint) && hex(token)
    }

    /// `host` first, then at most four other addresses: each unreachable one costs a few seconds.
    var dialOrder: [String] { [host] + (addresses ?? []).filter { $0 != host }.prefix(4) }
}

/// A paired Mac. The certificate fingerprint identifies it.
struct Mac: Codable, Identifiable, Equatable {
    var id: String { pairing.fingerprint }
    var pairing: Pairing
    var name: String
    var addedAt: Date
}

/// Paired Macs in the Keychain, one item per Mac, readable only while the phone is unlocked.
enum MacStore {
    private static let service = "app.sotty.ios.direct-pairing"

    static func load() -> [Mac] {
        var query = base()
        query[kSecReturnAttributes as String] = true
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitAll
        var result: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess, let items = result as? [[String: Any]] else { return [] }
        return items.compactMap { item in
            guard let data = item[kSecValueData as String] as? Data, let mac = try? JSONDecoder().decode(Mac.self, from: data),
                  mac.pairing.isValid, mac.id == item[kSecAttrAccount as String] as? String else { return nil }
            return mac
        }.sorted { $0.addedAt < $1.addedAt }
    }

    static func save(_ mac: Mac) {
        guard let data = try? JSONEncoder().encode(mac) else { return }
        let attributes = [kSecValueData as String: data, kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly] as [String: Any]
        if SecItemUpdate(base(mac.id) as CFDictionary, attributes as CFDictionary) == errSecItemNotFound {
            SecItemAdd(base(mac.id).merging(attributes) { $1 } as CFDictionary, nil)
        }
    }

    static func remove(_ mac: Mac) { SecItemDelete(base(mac.id) as CFDictionary) }

    private static func base(_ account: String? = nil) -> [String: Any] {
        var query: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service]
        if let account { query[kSecAttrAccount as String] = account }
        return query
    }
}
