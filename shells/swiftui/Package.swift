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
    platforms: [.macOS(.v14)],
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
            ],
            // The system design and the deployment target are two different
            // things, and SwiftPM only lets you set one.
            //
            // macOS draws the window chrome from the app's own binary, and
            // whether it uses Liquid Glass depends on the SDK the binary was
            // *linked* against — Apple's own wording in `NSSavePanel.h` is
            // "for applications that link on 26.0 and later". That is the `sdk`
            // field of `LC_BUILD_VERSION`, and SwiftPM fills it from the
            // deployment target, so a package targeting macOS 14 keeps the old
            // design on a macOS 26 machine no matter what it calls.
            //
            // `-platform_version macos 14.0 26.0` sets the two fields apart:
            // the app still runs on macOS 14, and it is linked against the
            // 26 SDK, so it gets the new design. Plain `swiftc` does this on
            // its own; SwiftPM passes a target triple instead, and the linker
            // follows it.
            //
            // `unsafeFlags` because SwiftPM exposes no other way to say this.
            // It is safe here: nothing consumes this package as a dependency,
            // which is the one thing `unsafeFlags` rules out.
            linkerSettings: [
                .unsafeFlags([
                    "-Xlinker", "-platform_version",
                    "-Xlinker", "macos",
                    // The oldest macOS the app runs on.
                    "-Xlinker", "14.0",
                    // The SDK it is linked against, which decides the design.
                    "-Xlinker", "26.0",
                ])
            ]
        ),
        .testTarget(
            name: "LiteSpeakDesktopTests",
            dependencies: ["LiteSpeakDesktop"],
            path: "Tests/LiteSpeakDesktopTests"
        ),
    ]
)
