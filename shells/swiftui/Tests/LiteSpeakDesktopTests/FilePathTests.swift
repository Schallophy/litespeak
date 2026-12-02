import XCTest
@testable import LiteSpeakDesktop

/// The paths the file commands use.
///
/// The server sends the *directory* that was listed and the name of each entry
/// in it, so the path of an entry has to be put together from the two. Getting
/// that wrong means a download of the wrong file, or a delete of nothing.
final class FilePathTests: XCTestCase {
    /// A file at the root of a channel.
    func testAFileIsAddressedByItsPath() {
        var file = FileEntry()
        file.path = "/notes.txt"
        file.name = "notes.txt"
        file.isFile = true
        XCTAssertEqual(file.serverPath, "/notes.txt")
    }

    /// A directory is addressed with its separator: `/docs` and `/docs/` are
    /// the same directory to a person and not to the server.
    func testADirectoryIsAddressedWithItsSeparator() {
        var file = FileEntry()
        file.path = "/docs/"
        file.name = "docs"
        file.isFile = false
        XCTAssertEqual(file.serverPath, "/docs/")
    }

    /// A directory whose path has no separator still needs one.
    func testADirectoryWithoutASeparatorGetsOne() {
        var file = FileEntry()
        file.path = "/docs"
        file.name = "docs"
        file.isFile = false
        XCTAssertEqual(file.directoryPath, "/docs/")
    }
}
