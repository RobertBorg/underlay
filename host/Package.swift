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
            swiftSettings: [.swiftLanguageMode(.v5)],
            // Info.plist in the binary, for running it outside the bundle:
            // macOS stops a process that uses the microphone without a
            // usage string.
            linkerSettings: [.unsafeFlags([
                "-Xlinker", "-sectcreate", "-Xlinker", "__TEXT",
                "-Xlinker", "__info_plist", "-Xlinker", Context.packageDirectory + "/Info.plist",
            ])]
        ),
        .testTarget(name: "UnderlayTests", dependencies: ["Underlay"]),
    ]
)
