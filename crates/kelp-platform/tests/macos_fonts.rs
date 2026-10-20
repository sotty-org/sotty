//! 已安装字体的族名：主线程上能列出来，是英文族名；其他线程上是空列表。

#[cfg(target_os = "macos")]
fn main() {
    let families = kelp_platform::font_families();
    assert!(families.iter().any(|f| f == "Menlo"), "{families:?}");
    // 族名，不是全名或 PostScript 名。
    assert!(!families.iter().any(|f| f == "Menlo-Regular"));
    // 英文族名，不是本地化的显示名。
    assert!(families.iter().any(|f| f == "PingFang SC"));
    assert!(!families.iter().any(|f| f == "苹方-简"));
    let other = std::thread::spawn(kelp_platform::font_families)
        .join()
        .unwrap();
    assert!(other.is_empty());
    println!("macos_fonts: ok");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
