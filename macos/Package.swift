// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "PathfinderMac",
    platforms: [
        .macOS(.v26)
    ],
    products: [
        .library(
            name: "PathfinderCore",
            targets: ["PathfinderCore"]
        ),
        .executable(
            name: "PathfinderMac",
            targets: ["PathfinderMac"]
        ),
    ],
    targets: [
        .target(
            name: "PathfinderCore",
            linkerSettings: [
                .linkedLibrary("sqlite3")
            ]
        ),
        .executableTarget(
            name: "PathfinderMac",
            dependencies: ["PathfinderCore"]
        ),
        .testTarget(
            name: "PathfinderCoreTests",
            dependencies: ["PathfinderCore"]
        ),
    ]
)
