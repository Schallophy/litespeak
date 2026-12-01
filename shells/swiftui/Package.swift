// swift-tools-version:5.9
import PackageDescription

// A SwiftUI desktop shell over the same core as the other clients.
//
// It consumes the LiteSpeak Swift package (`swift/`), which wraps the C ABI in
// the prebuilt `litespeak.xcframework`. That framework is a build artifact:
// run `./tools/build-macos.sh` from the repository root before building this
// package.
let package = Package(
    name: "LiteSpeakDesktop",
    platforms: [.macOS("26.0")],
    dependencies: [
        .package(path: "../../swift"),
    ],
    targets: [
        .executableTarget(
            name: "LiteSpeakDesktop",
            dependencies: [
                .product(name: "LiteSpeak", package: "swift"),
            ],
            path: "Sources/LiteSpeakDesktop",
            resources: [
                // The TeamSpeak icon pack, copied from the Android shell's
                // release artifact by `scripts/import-icons.sh`.
                .copy("Resources/Icons"),
                // The myTeamSpeak badge artwork and its names, from the same
                // set the Android shell ships.
                .copy("Resources/Badges"),
                .copy("Resources/badge-names.json"),
                // The pack's BSD-3-Clause text has to ship with the artwork.
                .copy("Resources/LICENSE-TEAMSPEAK-ICONS"),
            ]
        ),
        .testTarget(
            name: "LiteSpeakDesktopTests",
            dependencies: ["LiteSpeakDesktop"],
            path: "Tests/LiteSpeakDesktopTests"
        ),
    ]
)
