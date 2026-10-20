// 打开 `ghostty` feature 时：静态链接 libghostty-vt，并用 bindgen 从它的 C 头文件生成绑定。
// 链接的做法沿用 experiments/vt-bench/build.rs：macOS 的 ld 在同一目录下有 .dylib 时会优先链接它，
// 所以把 .a 单独拷进 OUT_DIR；静态库依赖 libc++（simdutf、highway），pkg-config 里没写，要手动加。
fn main() {
    println!("cargo:rerun-if-env-changed=GHOSTTY_VT_DIR");
    if std::env::var_os("CARGO_FEATURE_GHOSTTY").is_none() {
        return;
    }
    #[cfg(feature = "ghostty")]
    ghostty();
}

#[cfg(feature = "ghostty")]
fn ghostty() {
    use std::path::PathBuf;

    let dir = std::env::var_os("GHOSTTY_VT_DIR").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../experiments/.tools/ghostty-vt-out")
    });
    let lib = dir.join("lib/libghostty-vt.a");
    let include = dir.join("include");
    assert!(
        lib.exists(),
        "找不到 {}：先运行 experiments/vt-bench/build-ghostty.sh，或设置 GHOSTTY_VT_DIR",
        lib.display()
    );
    println!("cargo:rerun-if-changed={}", lib.display());
    println!("cargo:rerun-if-changed={}", include.display());

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::copy(&lib, out.join("libghostty-vt.a")).expect("copy libghostty-vt.a");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ghostty-vt");
    println!("cargo:rustc-link-lib=dylib=c++");

    bindgen::Builder::default()
        .header(include.join("ghostty/vt.h").to_str().unwrap())
        .clang_arg(format!("-I{}", include.display()))
        .allowlist_function("ghostty_.*")
        .allowlist_type("Ghostty.*")
        .allowlist_var("GHOSTTY_.*")
        .prepend_enum_name(false)
        .layout_tests(false)
        .generate()
        .expect("bindgen ghostty/vt.h")
        .write_to_file(out.join("ghostty_sys.rs"))
        .expect("write ghostty_sys.rs");
}
