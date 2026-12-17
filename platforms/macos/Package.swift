// swift-tools-version:5.9
// Tests of the macOS shell's decisions (Logic/), which need no app or Accessibility grant:
// `swift test` from platforms/macos. The app itself is built by build-prototype.sh.
import PackageDescription

let package = Package(
    name: "TsuzukiMac",
    platforms: [.macOS(.v13)],
    targets: [
        .target(name: "ShellLogic", path: "Logic"),
        .testTarget(name: "ShellLogicTests", dependencies: ["ShellLogic"], path: "Tests/ShellLogicTests"),
    ]
)
