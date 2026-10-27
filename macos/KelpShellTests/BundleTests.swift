// Kelp.app 里要有 shell integration 脚本和命令行工具（macos-shell.md §3.9）。Rust 对宿主给的路径
// 不合格时只 warn、不回退，漏了拷贝阶段只有这里会发现。测试只看构建出来的包，不启动它。

import XCTest

@testable import KelpShell

final class BundleTests: XCTestCase {
    /// 测试 bundle 和 Kelp.app 在同一个构建产物目录里（scheme 的测试会先构建 Kelp）。
    var app: URL {
        Bundle(for: Self.self).bundleURL.deletingLastPathComponent()
            .appendingPathComponent("Kelp.app")
    }

    func testTheAppCarriesTheScriptsAndTheTool() throws {
        let fm = FileManager.default
        let scripts = app.appendingPathComponent("Contents/Resources/shell-integration")
        for file in [
            "zsh/.zshenv", "zsh/.zprofile", "zsh/.zshrc", "zsh/.zlogin", "zsh/LICENSE-vscode.txt",
            "bash/kelp.bash", "bash/LICENSE-vscode.txt", "fish/kelp.fish",
        ] {
            XCTAssertTrue(
                fm.fileExists(atPath: scripts.appendingPathComponent(file).path), "\(file) is missing")
        }
        let cli = app.appendingPathComponent("Contents/MacOS/kelp-cli")
        XCTAssertTrue(fm.isExecutableFile(atPath: cli.path), "kelp-cli is missing")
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
            paths["cli_path"] as? String, app.appendingPathComponent("Contents/MacOS/kelp-cli").path)
        XCTAssertNil(argv["config_dir"])
    }
}
