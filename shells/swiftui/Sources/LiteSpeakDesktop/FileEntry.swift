import Foundation

/// One entry in a channel's file list.
///
/// The core sorts the list — directories first, then case-insensitive name —
/// so every shell shows the same order. A shell that sorted it itself would
/// disagree with the others about which file is first.
struct FileEntry: Decodable, Identifiable, Hashable {
    var channelId: Int64 = 0
    /// The full path on the server. A directory's path is the directory; a
    /// file's path is the file itself.
    var path = ""
    var name = ""
    var size: UInt64 = 0
    var isFile = true
    /// Unix seconds. Zero when the server did not say.
    var dateTime: Int64 = 0

    /// The path a directory's *children* live under.
    ///
    /// The core normalises paths, so a directory's own path is already the
    /// prefix. Appending the separator is what makes the child request say
    /// `/docs/` rather than `/docs`, which the server treats as the directory
    /// itself.
    var directoryPath: String {
        path.hasSuffix("/") ? path : path + "/"
    }

    /// The path the server wants for this entry.
    ///
    /// The listing carries the path of the entry itself, so this is just the
    /// path — but a directory is addressed with its separator, because
    /// `/docs` and `/docs/` are the same directory to a person and not to the
    /// server.
    var serverPath: String {
        isFile ? path : directoryPath
    }

    init() {}

    private enum CodingKeys: String, CodingKey {
        case channelId, path, name, size, isFile, dateTime
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        channelId = (try? c.decodeIfPresent(Int64.self, forKey: .channelId)) ?? 0
        path = (try? c.decodeIfPresent(String.self, forKey: .path)) ?? ""
        name = (try? c.decodeIfPresent(String.self, forKey: .name)) ?? ""
        size = (try? c.decodeIfPresent(UInt64.self, forKey: .size)) ?? 0
        isFile = (try? c.decodeIfPresent(Bool.self, forKey: .isFile)) ?? true
        dateTime = (try? c.decodeIfPresent(Int64.self, forKey: .dateTime)) ?? 0
    }

    /// The identity of a file is where it is, not what it is called: two
    /// channels can hold files of the same name.
    var id: String { "\(channelId)\u{1}\(path)" }

    /// A stable identity for the sheet, which needs the entry itself.
    var sheetID: String { id }

    /// A byte count in the units a person reads.
    ///
    /// Decimal, not binary: a file browser that says "1 MB" and a downloader
    /// that reports 1048576 bytes should agree, and the units the server
    /// reports bytes in are decimal.
    var sizeText: String {
        FileEntry.formatSize(size)
    }

    static func formatSize(_ bytes: UInt64) -> String {
        let units = ["B", "kB", "MB", "GB", "TB"]
        var value = Double(bytes)
        var index = 0
        while value >= 1000, index < units.count - 1 {
            value /= 1000
            index += 1
        }
        if index == 0 {
            return "\(bytes) B"
        }
        return String(format: "%.1f %@", value, units[index])
    }
}

/// A file transfer in flight.
///
/// The core reports progress as events rather than in the snapshot, so the
/// shell keeps its own list. It is deliberately short-lived: a transfer that
/// finished is not worth a row.
struct Transfer: Identifiable, Equatable {
    enum Direction: String {
        case upload
        case download
    }

    let id = UUID()
    var name: String
    var direction: Direction
    var done: Int64 = 0
    var total: Int64 = 0
    /// Set when the transfer failed; the row then says why instead of how far.
    var error: String?

    /// The progress as a fraction, or `nil` when the size is unknown.
    var fraction: Double? {
        guard total > 0 else { return nil }
        return min(1, Double(done) / Double(total))
    }
}
