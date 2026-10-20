// Links libghostty-vt statically when the `ghostty` feature is enabled.
// The .a is copied into OUT_DIR by itself, because macOS ld prefers the .dylib
// sitting next to it in zig-out/lib even when rustc asks for a static lib.
fn main() {
    println!("cargo:rerun-if-env-changed=GHOSTTY_VT_LIB_DIR");
    if std::env::var_os("CARGO_FEATURE_GHOSTTY").is_some() {
        let dir = std::env::var("GHOSTTY_VT_LIB_DIR").unwrap_or_else(|_| {
            concat!(env!("CARGO_MANIFEST_DIR"), "/../.tools/ghostty-vt-out/lib").to_string()
        });
        let src = std::path::Path::new(&dir).join("libghostty-vt.a");
        println!("cargo:rerun-if-changed={}", src.display());
        let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
        std::fs::copy(&src, out.join("libghostty-vt.a")).expect("copy libghostty-vt.a");
        println!("cargo:rustc-link-search=native={}", out.display());
        println!("cargo:rustc-link-lib=static=ghostty-vt");
        println!("cargo:rustc-link-lib=dylib=c++");
    }
}
