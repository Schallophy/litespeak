import XCTest
@testable import LiteSpeakDesktop

/// The icon pack is copied into the resource bundle by
/// `scripts/import-icons.sh`, and `PackIconView` draws nothing when a file is
/// missing. That is the right runtime behaviour — a wrong mark is worse than a
/// gap — but it also means a forgotten import shows up as a silently empty
/// column rather than a failure. This is the check that makes it loud.
final class PackIconTests: XCTestCase {
    func testEveryIconIsInTheBundle() {
        for icon in PackIcon.allCases {
            XCTAssertNotNil(
                Bundle.module.url(
                    forResource: icon.rawValue,
                    withExtension: "svg",
                    subdirectory: "Icons"
                ),
                "\(icon.rawValue).svg is missing; run scripts/import-icons.sh"
            )
        }
    }

    func testEveryIconDecodes() {
        for icon in PackIcon.allCases {
            XCTAssertNotNil(icon.image, "\(icon.rawValue).svg did not decode as an image")
        }
    }

    /// The pack's artwork is not square for every mark, and `PackIconView` fits
    /// rather than stretches, so a zero size here would draw an invisible icon.
    func testIconsHaveASize() {
        for icon in PackIcon.allCases {
            guard let image = icon.image else { continue }
            XCTAssertGreaterThan(image.size.width, 0, "\(icon.rawValue) has no width")
            XCTAssertGreaterThan(image.size.height, 0, "\(icon.rawValue) has no height")
        }
    }
}
