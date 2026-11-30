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
            path: "Sources/LiteSpeakDesktop"
        ),
    ]
)
