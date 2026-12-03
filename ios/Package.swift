// swift-tools-version: 6.0
import PackageDescription
let package = Package(
    name: "SottyClient",
    platforms: [.macOS(.v14), .iOS(.v17)],
    products: [.library(name: "SottyClientCore", targets: ["SottyClientCore"]), .executable(name: "sotty-probe", targets: ["SottyProbe"])],
    targets: [.target(name: "SottyClientCore", exclude: ["ThirdParty/LICENSE-ghostty"]), .executableTarget(name: "SottyProbe", dependencies: ["SottyClientCore"]), .testTarget(name: "SottyClientCoreTests", dependencies: ["SottyClientCore"])],
    swiftLanguageModes: [.v5]
)
