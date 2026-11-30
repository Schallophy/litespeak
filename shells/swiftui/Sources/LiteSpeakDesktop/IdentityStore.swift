import Foundation
import Security

// The core never writes user data: it hands out the identity string and the
// shell decides where it lives. A TS3 identity is a private key, so the
// Keychain is the right home.
//
// Two rules shape this file:
//
// * **Never block the main thread.** A locked Keychain — or a login keychain
//   that is waiting for a password — makes `SecItemCopyMatching` sit there until
//   the user unlocks it. Calling that from `init` freezes the app before the
//   first frame, so the Keychain is only ever touched from a background task.
// * **Always have a fallback.** An unsigned `swift run` cannot always create a
//   Keychain item. Losing the string would silently register the user as a new
//   person on every launch, so a `0600` file under Application Support is kept
//   as the second home.
enum IdentityStore {
    private static let service = "io.github.schallophy.litespeak.desktop"
    private static let account = "ts3-identity"

    /// Reads the identity without touching the Keychain, so it is safe on the
    /// main thread. Returns the file copy if one exists.
    static func loadCached() -> String? {
        guard let value = try? String(contentsOf: fallbackURL, encoding: .utf8),
              !value.isEmpty
        else { return nil }
        return value
    }

    /// Reads the Keychain off the main thread, giving up after `timeout`.
    ///
    /// `nil` means "nothing stored", "the Keychain could not be read", or "it did
    /// not answer in time". All three are safe to treat the same way, and the
    /// deadline is not optional: a login keychain that is locked, or waiting for
    /// its password, makes `SecItemCopyMatching` block until somebody types it.
    /// Awaiting that would leave the app on the connect screen for as long as the
    /// user is away from the machine.
    ///
    /// The deadline is a plain timer rather than a `TaskGroup`, because a task
    /// group cannot return while a child is still running — and the blocked
    /// Keychain call is not cooperative, so cancelling it does nothing. The
    /// continuation is resumed by whichever comes first and the loser is dropped.
    static func loadFromKeychain(timeout: Duration = .seconds(2)) async -> String? {
        await withCheckedContinuation { continuation in
            let once = ResumeOnce(continuation)
            DispatchQueue.global(qos: .userInitiated).async {
                once.resume(readKeychain())
            }
            DispatchQueue.global(qos: .utility).asyncAfter(
                deadline: .now() + .seconds(Int(timeout.components.seconds))
            ) {
                once.resume(nil)
            }
        }
    }

    /// Resumes a continuation exactly once. The Keychain call that never returns
    /// still tries to resume when (if) it eventually finishes; without this guard
    /// that would trap the process.
    private final class ResumeOnce: @unchecked Sendable {
        private let lock = NSLock()
        private var continuation: CheckedContinuation<String?, Never>?

        init(_ continuation: CheckedContinuation<String?, Never>) {
            self.continuation = continuation
        }

        func resume(_ value: String?) {
            lock.lock()
            let pending = continuation
            continuation = nil
            lock.unlock()
            pending?.resume(returning: value)
        }
    }

    /// Stores the identity in both places, off the main thread. The file write
    /// comes first: it is the copy that survives a Keychain that is locked,
    /// unsigned or unavailable.
    static func save(_ identity: String) {
        let data = Data(identity.utf8)
        DispatchQueue.global(qos: .utility).async {
            writeFallback(data)
            _ = writeKeychain(data)
        }
    }

    private static var fallbackURL: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? FileManager.default.homeDirectoryForCurrentUser
        return base
            .appendingPathComponent("LiteSpeak", isDirectory: true)
            .appendingPathComponent("identity.txt")
    }

    private static func writeFallback(_ data: Data) {
        do {
            let directory = fallbackURL.deletingLastPathComponent()
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            try data.write(to: fallbackURL, options: .atomic)
            try FileManager.default.setAttributes(
                [.posixPermissions: 0o600],
                ofItemAtPath: fallbackURL.path
            )
        } catch {
            // The session keeps its in-memory identity; it just will not survive
            // a relaunch. Nothing here should interrupt a connection.
        }
    }

    private static func keychainQuery() -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            // A login keychain item is enough; the data protection keychain
            // needs a signed app and would fail for `swift run`.
            kSecUseDataProtectionKeychain as String: false,
        ]
    }

    private static func readKeychain() -> String? {
        var query = keychainQuery()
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

    private static func writeKeychain(_ data: Data) -> Bool {
        SecItemDelete(keychainQuery() as CFDictionary)

        var query = keychainQuery()
        query[kSecValueData as String] = data
        query[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlocked

        return SecItemAdd(query as CFDictionary, nil) == errSecSuccess
    }
}
