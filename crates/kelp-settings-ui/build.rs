//! 用 swiftc 把设置窗口的 Swift 代码编成静态库，链接进最终的可执行文件。不是 macOS 时什么都不做。
//! 窗口和界面在 `macos/KelpShell/` 下，和 Swift 外壳共用一份源码（[`SOURCES`]）；这个 crate 自己
//! 只有 `swift/Settings.swift` 里的 C 入口。第 6 阶段 winit 前端退役时，这个 crate 连同 build.rs
//! 一起删掉（`docs/design/macos-shell.md` §5）。
//!
//! Swift 运行时和 SwiftUI 都是系统自带的（`/usr/lib/swift`、`/System/Library/Frameworks`），
//! 不打包进 app。Swift 的目标文件里带着自动链接的指令，链接器按它找到这些库；这里只给出
//! 找 `.tbd` 的目录。

use std::env;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

/// Swift 代码的最低系统：没设 MACOSX_DEPLOYMENT_TARGET 或者设得更低时用它。和
/// `scripts/package-macos.sh` 的 `min_macos` 相同（打包时它设这个变量）。设得更低时 swiftc 编不过
/// （`formStyle` 要 macOS 13），整个 kelp 都编不出来，所以往上抬，不跟着降。
const MIN_MACOS: &str = "14.0";

/// swiftc 最多跑这么久。卡住时（比如 Xcode 在等许可协议、模块缓存被锁）不让构建一直挂着。
const SWIFTC_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// 相对 crate 目录。除了入口，都是和 Swift 外壳共用的文件：它们不 import CKelp（外壳的 C 模块），
/// 这里也就不需要它。外壳里新加的设置窗口文件要加进这个列表。
const SOURCES: &[&str] = &[
    "swift/Settings.swift",
    "../../macos/KelpShell/SettingsModel.swift",
    "../../macos/KelpShell/SettingsState.swift",
    "../../macos/KelpShell/SettingsPages.swift",
    "../../macos/KelpShell/SettingsImportPage.swift",
];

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
    // 换了 Xcode、SDK 或最低系统都要重编。
    for var in ["DEVELOPER_DIR", "SDKROOT", "MACOSX_DEPLOYMENT_TARGET"] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    println!("cargo::rustc-check-cfg=cfg(kelp_settings_test_hooks)");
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
    println!("cargo:rerun-if-changed={}", swiftc.display());
    // `xcode-select -s` 换的是这个链接，xcrun 找到的 swiftc 和 SDK 跟着变。
    println!("cargo:rerun-if-changed=/var/db/xcode_select_link");
    println!("cargo:rerun-if-changed={sdk}/SDKSettings.json");
    let min_macos = match env::var("MACOSX_DEPLOYMENT_TARGET") {
        Ok(v) if !v.is_empty() && version(&v) >= version(MIN_MACOS) => v,
        Ok(v) if !v.is_empty() => {
            println!(
                "cargo:warning=MACOSX_DEPLOYMENT_TARGET={v} is below what the settings window \
                 needs; building its Swift code for macOS {MIN_MACOS}"
            );
            MIN_MACOS.to_owned()
        }
        _ => MIN_MACOS.to_owned(),
    };
    let release = env::var("PROFILE").as_deref() == Ok("release");

    let mut cmd = Command::new(&swiftc);
    cmd.args(["-emit-library", "-static", "-parse-as-library"])
        .args(["-module-name", "KelpSettingsUI", "-swift-version", "5"])
        .arg("-target")
        .arg(format!("{arch}-apple-macos{min_macos}"))
        .arg("-sdk")
        .arg(&sdk)
        // 模块缓存默认在用户的 Library/Caches 下，放进 OUT_DIR，构建不往 target 外面写。
        // 【实测】每个 OUT_DIR 约 140 MB（大部分是 SwiftUI 的模块），debug 和 release 各一份。
        .arg("-module-cache-path")
        .arg(out.join("module-cache"))
        .arg("-o")
        .arg(out.join("libkelp_settings_swift.a"));
    if release {
        cmd.arg("-O");
    } else {
        // 测试用的入口（kelp_settings_test_open_settings_file）只编进非 release 构建。
        cmd.args(["-Onone", "-g", "-D", "KELP_TEST_HOOKS"]);
        println!("cargo:rustc-cfg=kelp_settings_test_hooks");
    }
    cmd.args(SOURCES.iter().map(|s| manifest.join(s)));
    run_with_timeout(&mut cmd, SWIFTC_TIMEOUT);

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=kelp_settings_swift");
    // 系统的 Swift 库（libswiftCore.tbd 等）在 SDK 里，install name 是 /usr/lib/swift 下的绝对
    // 路径。不能加工具链 usr/lib 下给旧系统回退部署的目录（【实测】libswift_Concurrency.dylib 在
    // usr/lib/swift-5.5/macosx）：那里的 dylib install name 是 @rpath，链进来以后可执行文件要
    // 另加 rpath 才能启动。
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    // 【实测】Swift 代码引用 `___isPlatformVersionAtLeast`（Pages.swift 里 `.tag` 的不透明类型），
    // 它在 compiler-rt 的 libclang_rt.osx.a 里。clang 链接时默认带这个库，rustc 传
    // -nodefaultlibs 不带：release 构建的 kelp-app 链接时报 undefined symbol。debug 构建的库里
    // 也有这个引用，链接却能过，原因没查。用 xcrun 找到的 clang 自带的那份，和 swiftc 同一个工具链。
    let clang_rt = PathBuf::from(xcrun(&["--sdk", "macosx", "clang", "-print-resource-dir"]))
        .join("lib/darwin");
    println!(
        "cargo:rerun-if-changed={}",
        clang_rt.join("libclang_rt.osx.a").display()
    );
    println!("cargo:rustc-link-search=native={}", clang_rt.display());
    println!("cargo:rustc-link-lib=static=clang_rt.osx");
    // 本 crate 的测试也要 rpath（原因见 RPATH）。依赖它的可执行文件由各自的 build.rs 加：
    // link-arg 不会传给下游的 crate。
    println!("cargo:rustc-link-arg=-Wl,-rpath,{RPATH}");
}

/// 跑命令，超时就杀掉。失败和超时都打印完整的命令，方便在终端里单独重跑。
fn run_with_timeout(cmd: &mut Command, timeout: Duration) {
    let mut child = cmd
        .spawn()
        .unwrap_or_else(|e| panic!("could not run {cmd:?}: {e}"));
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return,
            Ok(Some(status)) => panic!("{status} from {cmd:?}"),
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("killed after {timeout:?}: {cmd:?}");
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => panic!("could not wait for {cmd:?}: {e}"),
        }
    }
}

/// "13.5" → [13, 5, 0]，按数字比较（补齐三段，"14" 和 "14.0" 相等）。认不出的部分当 0。
fn version(v: &str) -> [u32; 3] {
    let mut out = [0; 3];
    for (slot, part) in out.iter_mut().zip(v.trim().split('.')) {
        *slot = part.parse().unwrap_or(0);
    }
    out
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
