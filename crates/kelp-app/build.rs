//! macOS：可执行文件加上 rpath /usr/lib/swift。kelp-settings-ui 链进来的 Swift 代码在日常构建
//! （最低系统是 rustc 默认的 11.0）下按 `@rpath` 引用 libswift_Concurrency.dylib，没有这条
//! rpath 启动时 dyld 找不到它（详见 kelp-settings-ui 的 build.rs）。

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    }
}
