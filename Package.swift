// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "AndThen",
    platforms: [.macOS("26.0")],
    dependencies: [.package(path: "Packages/AndThenCore")],
    targets: [
        // SwiftUI.VideoPlayer resolves AVPlayerView dynamically. The SwiftUI
        // overlay alone does not load its AppKit superclass in a SwiftPM app.
        .executableTarget(name: "AndThen", dependencies: ["AndThenCore"], linkerSettings: [.linkedFramework("AVKit")]),
        .testTarget(name: "AndThenTests", dependencies: ["AndThen", "AndThenCore"])
    ],
    swiftLanguageModes: [.v5]
)
