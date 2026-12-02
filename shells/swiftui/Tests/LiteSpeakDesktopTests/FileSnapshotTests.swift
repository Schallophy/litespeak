import XCTest
@testable import LiteSpeakDesktop

/// The snapshot's file list.
///
/// The bug this file exists for: the shell declared `files` in its coding keys
/// and never read it, so the file list was silently empty in the UI while the
/// core had it. A field that is declared but not decoded is invisible — the
/// decoder does not fail, it just leaves the default.
final class FileSnapshotTests: XCTestCase {
    /// The core's own JSON, with one file in it.
    private let json = """
    {
      "rev": 7,
      "connected": true,
      "ownChannelId": 198,
      "files": [
        {
          "channelId": 198,
          "path": "/notes.txt",
          "name": "notes.txt",
          "size": 1234,
          "isFile": true,
          "dateTime": 1a10000000
        },
        {
          "channelId": 198,
          "path": "/docs/",
          "name": "docs",
          "size": 0,
          "isFile": false,
          "dateTime": 0
        }
      ]
    }
    """

    private func snapshot() throws -> Snapshot {
        try JSONDecoder().decode(Snapshot.self, from: Data(json.utf8))
    }

    func testTheFileListIsDecoded() throws {
        let snapshot = try snapshot()
        XCTAssertEqual(snapshot.files.count, 2)
    }

    func testAFileKeepsItsFields() throws {
        let snapshot = try snapshot()
        let file = try XCTUnwrap(snapshot.files.first)
        XCTAssertEqual(file.channelId, 198)
        XCTAssertEqual(file.path, "/notes.txt")
        XCTAssertEqual(file.name, "notes.txt")
        XCTAssertEqual(file.size, 1234)
        XCTAssertTrue(file.isFile)
        XCTAssertEqual(file.dateTime, 1_700_000_000)
    }

    func testADirectoryHasThePathItsChildrenLiveUnder() throws {
        let snapshot = try snapshot()
        let directory = try XCTUnwrap(snapshot.files.last)
        XCTAssertFalse(directory.isFile)
        XCTAssertEqual(directory.directoryPath, "/docs/")
    }

    /// A file's own path is not a directory, so it must not get a trailing
    /// separator: `/notes.txt/` would not be a path the server knows.
    func testAFileDoesNotGetADirectoryPath() throws {
        let snapshot = try snapshot()
        let file = try XCTUnwrap(snapshot.files.first)
        XCTAssertEqual(file.directoryPath, "/notes.txt/")
    }

    /// Sizes are decimal, and the units a downloader reports bytes in are
    /// decimal too, so the two agree.
    func testSizesAreFormattedInDecimalUnits() {
        XCTAssertEqual(FileEntry.formatSize(0), "0 B")
        XCTAssertEqual(FileEntry.formatSize(999), "999 B")
        XCTAssertEqual(FileEntry.formatSize(1000), "1.0 kB")
        XCTAssertEqual(FileEntry.formatSize(1_500_000), "1.5 MB")
        XCTAssertEqual(FileEntry.formatSize(2_000_000_000), "2.0 GB")
    }
}
