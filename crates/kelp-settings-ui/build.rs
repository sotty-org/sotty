//! 用 swiftc 把 `swift/` 编成静态库，链接进最终的可执行文件。不是 macOS 时什么都不做。
//!
//! Swift 运行时和 SwiftUI 都是系统自带的（`/usr/lib/swift`、`/System/Library/Frameworks`），
//! 不打包进 app。Swift 的目标文件里带着自动链接的指令，链接器按它找到这些库；这里只给出
//! 找 `.tbd` 的目录。

use std::env;
use std::path::PathBuf;
use std::process::Command;

/// 最低支持的系统，和 `scripts/package-macos.sh` 的 `min_macos` 相同。
const MIN_MACOS: &str = "14.0";

const SOURCES: &[&str] = &["swift/Settings.swift"];

/// 链接时的最低系统低于 12（rustc 默认 11.0，日常的 cargo build 就是这样）时，链接器按 SDK 里
/// libswift_Concurrency.tbd 的 `$ld$previous` 记成 `@rpath/libswift_Concurrency.dylib`，
/// 可执行文件要有这个 rpath 才能启动。打包时 MACOSX_DEPLOYMENT_TARGET=14.0，记的是绝对路径，
/// 这个 rpath 用不上，留着也无害。Xcode 给 Swift 目标默认也加这一条。
const RPATH: &str = "/usr/lib/swift";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for source in SOURCES {
        println!("cargo:rerun-if-changed={source}");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => panic!("no Swift target for {other:?}"),
    };
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let sdk = xcrun(&["--sdk", "macosx", "--show-sdk-path"]);
    let swiftc = PathBuf::from(xcrun(&["--sdk", "macosx", "--find", "swiftc"]));

    let mut cmd = Command::new(&swiftc);
    cmd.args(["-emit-library", "-static", "-parse-as-library"])
        .args(["-module-name", "KelpSettingsUI", "-swift-version", "5"])
        .arg("-target")
        .arg(format!("{arch}-apple-macos{MIN_MACOS}"))
        .arg("-sdk")
        .arg(&sdk)
        // 模块缓存默认在用户的 Library/Caches 下，放进 OUT_DIR，构建不往 target 外面写。
        .arg("-module-cache-path")
        .arg(out.join("module-cache"))
        .arg("-o")
        .arg(out.join("libkelp_settings_swift.a"));
    if env::var("PROFILE").as_deref() == Ok("release") {
        cmd.arg("-O");
    } else {
        cmd.args(["-Onone", "-g"]);
    }
    cmd.args(SOURCES.iter().map(|s| manifest.join(s)));
    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("could not run {}: {e}", swiftc.display()));
    assert!(status.success(), "swiftc failed: {status}");

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=kelp_settings_swift");
    // 系统的 Swift 库（libswiftCore.tbd 等）在 SDK 里，install name 是 /usr/lib/swift 下的绝对
    // 路径。不能加工具链的 lib/swift/macosx：那里有给旧系统回退部署的 libswift_Concurrency.dylib，
    // install name 是 @rpath，链进来以后可执行文件要另加 rpath 才能启动。
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    // 本 crate 的测试也要 rpath（原因见 RPATH）。依赖它的可执行文件由各自的 build.rs 加：
    // link-arg 不会传给下游的 crate。
    println!("cargo:rustc-link-arg=-Wl,-rpath,{RPATH}");
}

fn xcrun(args: &[&str]) -> String {
    let output = Command::new("xcrun")
        .args(args)
        .output()
        .unwrap_or_else(|e| {
            panic!("could not run xcrun (install Xcode or the Command Line Tools): {e}")
        });
    assert!(output.status.success(), "xcrun {args:?} failed: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
