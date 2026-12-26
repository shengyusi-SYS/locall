import Foundation
import Security

// Each share is written in the extension's own keychain group. The app can
// read that group, but the extension never gets access to the node identity.
enum InvitationInbox {
    private static let query: [String: Any] = [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: "fun.eztools.locall.shared-invitation"
    ]

    private static func item(_ id: String) -> [String: Any] {
        var value = query
        value[kSecAttrAccount as String] = id
        return value
    }

    static func save(_ text: String) -> Bool {
        var record = item(UUID().uuidString)
        record[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        record[kSecValueData as String] = Data(text.utf8)
        return SecItemAdd(record as CFDictionary, nil) == errSecSuccess
    }

    static func pending() async -> [[String: String]] {
        var search = query
        search[kSecMatchLimit as String] = kSecMatchLimitAll
        search[kSecReturnAttributes as String] = true
        var result: CFTypeRef?
        guard SecItemCopyMatching(search as CFDictionary, &result) == errSecSuccess,
              let records = result as? [[String: Any]] else { return [] }

        // Password data must be read one item at a time.
        let date = kSecAttrCreationDate as String
        let ordered = records.sorted {
            ($0[date] as? Date ?? .distantPast) < ($1[date] as? Date ?? .distantPast)
        }
        return ordered.compactMap { record in
            guard let id = record[kSecAttrAccount as String] as? String else { return nil }
            var lookup = item(id)
            lookup[kSecReturnData as String] = true
            var data: CFTypeRef?
            guard SecItemCopyMatching(lookup as CFDictionary, &data) == errSecSuccess,
                  let bytes = data as? Data, let text = String(data: bytes, encoding: .utf8) else { return nil }
            return ["id": id, "text": text]
        }
    }

    static func remove(_ id: String) {
        SecItemDelete(item(id) as CFDictionary)
    }
}
