import Foundation
import Security

public enum PairingStore {
    private static let service = "app.kelp.ios.direct-pairing"
    public static func save(_ pairing: Pairing) throws {
        try pairing.validate()
        let data = try JSONEncoder().encode(pairing)
        let query: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service, kSecAttrAccount as String: "current-host"]
        let attributes: [String: Any] = [kSecValueData as String: data, kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly]
        let result = SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
        if result == errSecItemNotFound {
            let add = query.merging(attributes) { _, right in right }
            guard SecItemAdd(add as CFDictionary, nil) == errSecSuccess else { throw ClientError.invalidPairing }
        } else if result != errSecSuccess { throw ClientError.invalidPairing }
    }
    public static func load() throws -> Pairing? {
        let query: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service, kSecAttrAccount as String: "current-host", kSecReturnData as String: true, kSecMatchLimit as String: kSecMatchLimitOne]
        var result: CFTypeRef?
        let code = SecItemCopyMatching(query as CFDictionary, &result)
        if code == errSecItemNotFound { return nil }
        guard code == errSecSuccess, let data = result as? Data else { throw ClientError.invalidPairing }
        return try Pairing(data: data)
    }
    public static func remove() {
        let query: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service]
        SecItemDelete(query as CFDictionary)
    }
}
