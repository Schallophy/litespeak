import Foundation
import Security

/// Storage for the secrets the connect form collects.
///
/// A server password, a channel password and a privilege key are credentials.
/// `UserDefaults` is a plist in the user's home directory, readable by anything
/// running as that user — fine for a nickname, not for a password. So these go
/// to the Keychain, with the same fallback the identity uses.
///
/// The store is keyed by *address*, not by one global slot: a user with three
/// servers has three passwords, and a global slot would overwrite the previous
/// one. The key is the address because that is what identifies a server to
/// somebody.
enum SecretStore {
    private static let service = "io.github.schallophy.litespeak.desktop"

    /// The kinds of secret the connect form collects.
    enum Kind: String, CaseIterable {
        case serverPassword
        case channelPassword
        case privilegeKey

        var label: String {
            switch self {
            case .serverPassword: return "Server password"
            case .channelPassword: return "Channel password"
            case .privilegeKey: return "Privilege key"
            }
        }
    }

    /// Reads every secret for one address, off the main thread.
    ///
    /// The Keychain can block — a locked login keychain makes
    /// `SecItemCopyMatching` wait for somebody to type a password — so this is
    /// never called from the main thread, and it has a deadline. A connect form
    /// that hangs on a locked keychain is worse than one that forgot a password:
    /// the user cannot tell the difference and cannot fix it.
    static func load(
        for address: String,
        timeout: Duration = .seconds(2)
    ) async -> [Kind: String] {
        await withCheckedContinuation { continuation in
            let once = ResumeOnce(continuation)
            DispatchQueue.global(qos: .userInitiated).async {
                var found: [Kind: String] = [:]
                for kind in Kind.allCases {
                    if let value = readKeychain(kind: kind, address: address) {
                        found[kind] = value
                    }
                }
                once.resume(found)
            }
            DispatchQueue.global(qos: .utility).asyncAfter(
                deadline: .now() + .seconds(Int(timeout.components.seconds))
            ) {
                once.resume([:])
            }
        }
    }

    /// Stores one secret. Off the main thread, for the same reason.
    static func save(_ value: String, kind: Kind, address: String) {
        let data = Data(value.utf8)
        DispatchQueue.global(qos: .utility).async {
            _ = writeKeychain(data, kind: kind, address: address)
        }
    }

    /// Forgets one secret.
    static func delete(kind: Kind, address: String) {
        DispatchQueue.global(qos: .utility).async {
            SecItemDelete(keychainQuery(kind: kind, address: address) as CFDictionary)
        }
    }

    // MARK: - Keychain

    private static func keychainQuery(kind: Kind, address: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            // The account holds the kind and the address, so one item per
            // server per kind. A single global slot would lose the previous
            // server's password.
            kSecAttrAccount as String: "\(kind.rawValue)\u{1}\(address)",
            // A login keychain item is enough; the data protection keychain
            // needs a signed app and would fail for `swift run`.
            kSecUseDataProtectionKeychain as String: false,
        ]
    }

    private static func readKeychain(kind: Kind, address: String) -> String? {
        var query = keychainQuery(kind: kind, address: address)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne

        var result: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
              let data = result as? Data,
              let value = String(data: data, encoding: .utf8),
              !value.isEmpty
        else { return nil }
        return value
    }

    private static func writeKeychain(_ data: Data, kind: Kind, address: String) -> Bool {
        SecItemDelete(keychainQuery(kind: kind, address: address) as CFDictionary)

        var query = keychainQuery(kind: kind, address: address)
        query[kSecValueData as String] = data
        query[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlocked

        return SecItemAdd(query as CFDictionary, nil) == errSecSuccess
    }

    /// Resumes a continuation exactly once. The Keychain call that never returns
    /// still tries to resume when (if) it eventually finishes; without this guard
    /// that would trap the process.
    private final class ResumeOnce: @unchecked Sendable {
        private let lock = NSLock()
        private var continuation: CheckedContinuation<[Kind: String], Never>?

        init(_ continuation: CheckedContinuation<[Kind: String], Never>) {
            self.continuation = continuation
        }

        func resume(_ value: [Kind: String]) {
            lock.lock()
            let pending = continuation
            continuation = nil
            lock.unlock()
            pending?.resume(returning: value)
        }
    }
}
