// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "AndThenMac",
    platforms: [.macOS("26.0")],
    products: [
        .library(name: "AndThenMac", type: .static, targets: ["AndThenMac"])
    ],
    targets: [
        .systemLibrary(name: "CAndThenDesktop"),
        // Vision has no reverse calls into the Rust executable. Its tests
        // link the production reader directly without an application host.
        .target(name: "AndThenVision", dependencies: ["CAndThenDesktop"]),
        .target(
            name: "AndThenMac",
            dependencies: ["CAndThenDesktop", "AndThenVision"],
            linkerSettings: [.linkedFramework("AVKit")]
        ),
        .testTarget(name: "AndThenVisionTests", dependencies: ["AndThenVision", "CAndThenDesktop"])
    ],
    swiftLanguageModes: [.v5]
)
