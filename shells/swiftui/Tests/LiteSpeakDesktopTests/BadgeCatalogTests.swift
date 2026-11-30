import XCTest
@testable import LiteSpeakDesktop

/// The badge artwork and its names are copied in by `scripts/import-badges.sh`
/// and `scripts/fetch-badge-names.py`. A missing file draws nothing, which is
/// right at runtime and invisible in a test, so this is what makes it loud.
final class BadgeCatalogTests: XCTestCase {
    /// A badge the reference screenshot shows, so the test fails if the import
    /// ever stops covering the common ones.
    private let pride = "ceee2445-4fbf-4f06-9421-286f0f4e875a"
    private let rocketBeans = "f22c22f1-8e2d-4d99-8de9-f352dc26ac5b"

    func testKnownBadgesHaveArtwork() {
        XCTAssertTrue(BadgeCatalog.hasArtwork(pride), "Pride badge is missing")
        XCTAssertTrue(BadgeCatalog.hasArtwork(rocketBeans), "Rocket Beans TV badge is missing")
    }

    func testKnownBadgesHaveNames() {
        XCTAssertEqual(BadgeCatalog.name(for: pride), "Pride")
        XCTAssertEqual(BadgeCatalog.name(for: rocketBeans), "Rocket Beans TV")
    }

    func testAnUnknownUuidIsSkippedRatherThanDrawn() {
        // A newer badge this build has no picture for is ordinary: the server
        // reports what the member signed, not what we can draw.
        let unknown = "00000000-0000-0000-0000-000000000000"
        XCTAssertFalse(BadgeCatalog.hasArtwork(unknown))
        XCTAssertNil(BadgeCatalog.name(for: unknown))
    }

    func testEveryNameHasArtwork() {
        // A name with no picture is a row nobody can draw; an artwork with no
        // name prints a UUID. Both mean the two imports disagree.
        for uuid in BadgeCatalog.knownUUIDs {
            XCTAssertTrue(
                BadgeCatalog.hasArtwork(uuid),
                "\(uuid) has a name but no artwork; rerun scripts/import-badges.sh"
            )
        }
    }

    func testEveryBadgeHasAName() {
        for uuid in BadgeCatalog.knownUUIDs {
            XCTAssertNotNil(
                BadgeCatalog.name(for: uuid),
                "\(uuid) has artwork but no name; rerun scripts/fetch-badge-names.py"
            )
        }
    }
}
