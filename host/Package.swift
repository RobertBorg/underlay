// swift-tools-version:6.0
import PackageDescription

let package = Package(
    name: "Underlay",
    platforms: [.macOS("26.0")],
    targets: [
        // bootstrap_check_in and friends are not visible to Swift.
        .target(name: "CMach"),
        .executableTarget(
            name: "Underlay",
            dependencies: ["CMach"],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
    ]
)
