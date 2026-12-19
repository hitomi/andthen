// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "AndThenCore",
    platforms: [.macOS(.v13)],
    products: [.library(name: "AndThenCore", targets: ["AndThenCore"])],
    targets: [
        .target(name: "AndThenCore"),
        .testTarget(name: "AndThenCoreTests", dependencies: ["AndThenCore"], resources: [.copy("Fixtures")])
    ]
)
