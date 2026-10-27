// swift-tools-version: 6.0
import PackageDescription
let package = Package(
    name: "KelpClient",
    platforms: [.macOS(.v14), .iOS(.v17)],
    products: [.library(name: "KelpClientCore", targets: ["KelpClientCore"]), .executable(name: "kelp-probe", targets: ["KelpProbe"])],
    targets: [.target(name: "KelpClientCore", exclude: ["ThirdParty/LICENSE-ghostty"]), .executableTarget(name: "KelpProbe", dependencies: ["KelpClientCore"]), .testTarget(name: "KelpClientCoreTests", dependencies: ["KelpClientCore"])],
    swiftLanguageModes: [.v5]
)
