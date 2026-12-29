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
        guard SecItemAdd(record as CFDictionary, nil) == errSecSuccess else { return false }
        // Bound the extension's inbox even when the app hasn't been opened.
        _ = recentRecords()
        return true
    }

    private static func recentRecords() -> [(id: String, created: Date)] {
        var search = query
        search[kSecMatchLimit as String] = kSecMatchLimitAll
        search[kSecReturnAttributes as String] = true
        var result: CFTypeRef?
        guard SecItemCopyMatching(search as CFDictionary, &result) == errSecSuccess,
              let records = result as? [[String: Any]] else { return [] }

        let ordered = records.compactMap { record -> (id: String, created: Date)? in
            guard let id = record[kSecAttrAccount as String] as? String else { return nil }
            return (id, record[kSecAttrCreationDate as String] as? Date ?? .distantPast)
        }.sorted { $0.created < $1.created }
        for record in ordered.dropLast(32) { remove(record.id) }
        return ordered.suffix(32).filter { record in
            if record.created.timeIntervalSinceNow > -7 * 24 * 60 * 60 { return true }
            remove(record.id)
            return false
        }
    }

    static func pending() async -> [[String: String]] {
        // Password data must be read one item at a time.
        recentRecords().compactMap { record in
            let id = record.id
            var lookup = item(id)
            lookup[kSecReturnData as String] = true
            var data: CFTypeRef?
            guard SecItemCopyMatching(lookup as CFDictionary, &data) == errSecSuccess,
                  let bytes = data as? Data, let text = String(data: bytes, encoding: .utf8) else { return nil }
            if text.hasPrefix("locall://invite/v2/") && record.created.timeIntervalSinceNow <= -10 * 60 {
                remove(id)
                return nil
            }
            return ["id": id, "text": text]
        }
    }

    static func remove(_ id: String) {
        SecItemDelete(item(id) as CFDictionary)
    }
}
