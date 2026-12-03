// Sotty.app 里要有 shell integration 脚本和命令行工具（macos-shell.md §3.9）。Rust 对宿主给的路径
// 不合格时只 warn、不回退，漏了拷贝阶段只有这里会发现。测试只看构建出来的包，不启动它。

import XCTest

@testable import SottyShell

final class BundleTests: XCTestCase {
    /// 测试 bundle 和 Sotty.app 在同一个构建产物目录里（scheme 的测试会先构建 Sotty）。
    var app: URL {
        Bundle(for: Self.self).bundleURL.deletingLastPathComponent()
            .appendingPathComponent("Sotty.app")
    }

    func testTheAppCarriesTheScriptsAndTheTool() throws {
        let fm = FileManager.default
        let scripts = app.appendingPathComponent("Contents/Resources/shell-integration")
        for file in [
            "zsh/.zshenv", "zsh/.zprofile", "zsh/.zshrc", "zsh/.zlogin", "zsh/LICENSE-vscode.txt",
            "bash/sotty.bash", "bash/LICENSE-vscode.txt", "fish/sotty.fish",
        ] {
            XCTAssertTrue(
                fm.fileExists(atPath: scripts.appendingPathComponent(file).path), "\(file) is missing")
        }
        let cli = app.appendingPathComponent("Contents/MacOS/sotty-cli")
        XCTAssertTrue(fm.isExecutableFile(atPath: cli.path), "sotty-cli is missing")
    }

    func testTheHostPassesBothPaths() throws {
        let bundle = try XCTUnwrap(Bundle(url: app))
        let json = HostPaths.argvJSON(bundle: bundle)
        let argv = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any])
        let paths = try XCTUnwrap(argv["paths"] as? [String: Any])
        XCTAssertEqual(
            paths["resources_dir"] as? String,
            app.appendingPathComponent("Contents/Resources").path)
        XCTAssertEqual(
            paths["cli_path"] as? String, app.appendingPathComponent("Contents/MacOS/sotty-cli").path)
        XCTAssertNil(argv["config_dir"])
        // 测试不传 remote_store：Rust 只放内存，不碰钥匙串和文件。
        XCTAssertNil(argv["remote_store"])
    }

    /// app 传 remote_store：Debug 是 "file"，Release 是 "keychain"。测试只能跑 Debug，Release 那一支读源码
    /// 核对。
    func testTheAppPassesTheRemoteStore() throws {
        XCTAssertEqual(HostPaths.appRemoteStore, "file")
        let json = HostPaths.argvJSON(bundle: .main, remoteStore: HostPaths.appRemoteStore)
        let argv = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any])
        XCTAssertEqual(argv["remote_store"] as? String, "file")

        let source = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .deletingLastPathComponent().appendingPathComponent("SottyShell/AppDelegate.swift")
        let text = try String(contentsOf: source, encoding: .utf8)
        let body = try XCTUnwrap(text.range(of: "static var appRemoteStore: String {"))
        let rest = text[body.upperBound...]
        let end = try XCTUnwrap(rest.range(of: "#endif"))
        let branches = rest[..<end.lowerBound].components(separatedBy: "#else")
        XCTAssertEqual(branches.count, 2)
        XCTAssertTrue(branches[0].contains("#if DEBUG") && branches[0].contains(#""file""#), branches[0])
        XCTAssertEqual(branches[1].trimmingCharacters(in: .whitespacesAndNewlines), #""keychain""#)
        XCTAssertTrue(
            text.contains("HostPaths.argvJSON(bundle: .main, remoteStore: HostPaths.appRemoteStore)"),
            "the app passes it")
    }
}
