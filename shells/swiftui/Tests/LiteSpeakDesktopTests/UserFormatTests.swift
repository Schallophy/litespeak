import XCTest
@testable import LiteSpeakDesktop

/// The two strings the details pane prints for a person.
///
/// Both are copied from the official client's own wording, so they are a
/// contract rather than a preference: `3.6.2 [Stable] Windows` and
/// `5 hour(s) 11 minute(s) 15 second(s)`. A "prettier" version here would make
/// two clients describe the same person differently.
final class UserFormatTests: XCTestCase {
    private func user(version: String, platform: String) -> UserEntry {
        var user = UserEntry()
        user.version = version
        user.platform = platform
        return user
    }

    func testVersionKeepsTheBracketedPartAndAppendsThePlatform() {
        let user = user(version: "3.6.2 [Stable]", platform: "Windows")
        XCTAssertEqual(user.versionSummary, "3.6.2 [Stable] Windows")
    }

    func testVersionKeepsABuildNumberWhenThatIsWhatTheClientAnnounced() {
        // An older client reports a build number instead of a release channel.
        // It is still the only thing that tells two 3.6.3 clients apart.
        let user = user(version: "3.6.3 [Build: 1701166057]", platform: "Windows")
        XCTAssertEqual(user.versionSummary, "3.6.3 [Build: 1701166057] Windows")
    }

    func testVersionWithoutAPlatformStillReads() {
        let user = user(version: "3.6.2 [Stable]", platform: "")
        XCTAssertEqual(user.versionSummary, "3.6.2 [Stable]")
    }

    func testNoVersionAndNoPlatformIsNothingToShow() {
        let user = user(version: "", platform: "")
        XCTAssertNil(user.versionSummary)
    }

    func testOnlineDurationUsesAllThreeUnits() {
        let start = Date(timeIntervalSince1970: 1_700_000_000)
        let now = start.addingTimeInterval(5 * 3600 + 11 * 60 + 15)
        let text = UserEntry.onlineDuration(
            since: Int64(start.timeIntervalSince1970),
            at: now
        )
        XCTAssertEqual(text, "5 hour(s) 11 minute(s) 15 second(s)")
    }

    func testOnlineDurationPrintsZeroUnitsRatherThanDroppingThem() {
        // A row that hides "0 hour(s)" reads as a different shape from the one
        // beside it, and the official client keeps them.
        let start = Date(timeIntervalSince1970: 1_700_000_000)
        let now = start.addingTimeInterval(45)
        XCTAssertEqual(
            UserEntry.onlineDuration(since: Int64(start.timeIntervalSince1970), at: now),
            "0 hour(s) 0 minute(s) 45 second(s)"
        )
    }

    func testOnlineDurationNeverGoesNegative() {
        // The server's clock and ours are not the same clock; a start time a few
        // seconds in the future must not print a negative duration.
        let start = Date(timeIntervalSince1970: 1_700_000_000)
        let now = start.addingTimeInterval(-30)
        XCTAssertEqual(
            UserEntry.onlineDuration(since: Int64(start.timeIntervalSince1970), at: now),
            "0 hour(s) 0 minute(s) 0 second(s)"
        )
    }
}
