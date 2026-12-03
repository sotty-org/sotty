//! `sotty import itermcolors` 端到端。fixture 是自己编的（`tests/fixtures/itermcolors/`，用
//! Python 的 plistlib 生成，格式和苹果的工具写出来的一样），写文件都在临时目录里。

use std::fs;
use std::path::{Path, PathBuf};

use sotty_import::cli::{Env, run};

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/itermcolors")
        .join(name)
        .to_str()
        .unwrap()
        .to_owned()
}

/// 跑一次 `sotty import …`，HOME 指向 `home`。返回（退出码，stdout，stderr）。
fn sotty_import(args: &[&str], home: &Path) -> (u8, String, String) {
    let env = Env {
        home: Some(home.as_os_str().to_owned()),
        xdg_config_home: None,
        ghostty_resources: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(args, &env, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries {
            let p = e.unwrap().path();
            if p.is_dir() {
                out.extend(files_under(&p));
            } else {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn srgb_preset_preview_and_write() {
    let home = tempfile::tempdir().unwrap();
    let path = fixture("Harbor Dusk.itermcolors");
    let (code, out, err) = sotty_import(&["itermcolors", &path], home.path());
    assert_eq!(code, 0, "{err}");
    assert!(files_under(home.path()).is_empty());
    // stdout 是主题文件本身。
    for line in [
        "name = \"Harbor Dusk\"",
        "appearance = \"dark\"",
        "background = \"#141a21\"",
        "foreground = \"#d6dbe1\"",
        "cursor = \"#edae49\"",
        "cursor_text = \"#141a21\"",
        "selection_background = \"#2b3a4a\"",
        "selection_foreground = \"#f1f3f5\"",
    ] {
        assert!(out.lines().any(|l| l == line), "missing {line:?} in\n{out}");
    }
    assert!(out.contains("palette = [\"#1c2128\", \"#d1495b\""), "{out}");
    let _: toml::Table = out.parse().unwrap();
    for needle in [
        "Harbor Dusk.itermcolors: Background Color → theme [terminal] (translucent;",
        "Harbor Dusk.itermcolors: Bold Color, Cursor Guide Color, Link Color (no Sotty equivalent)",
        "Use it with: theme = \"harbor-dusk\"",
    ] {
        assert!(err.contains(needle), "missing {needle:?} in\n{err}");
    }
    // sRGB 的颜色不用换算，报告里不提色彩空间。
    assert!(!err.contains("converted to sRGB"), "{err}");

    let (code, _, err) = sotty_import(&["itermcolors", &path, "--write"], home.path());
    assert_eq!(code, 0, "{err}");
    let theme = home.path().join(".config/sotty/themes/harbor-dusk.toml");
    assert_eq!(files_under(home.path()), std::slice::from_ref(&theme));
    assert_eq!(fs::read_to_string(theme).unwrap(), out);
}

#[test]
fn p3_and_calibrated_colors_are_converted() {
    let home = tempfile::tempdir().unwrap();
    let (code, out, err) = sotty_import(
        &["itermcolors", &fixture("Tidepool.itermcolors")],
        home.path(),
    );
    assert_eq!(code, 0, "{err}");
    // 期望值见 itermcolors.rs 的 conversions_match_appkit（macOS 上 NSColor 的实测）。
    assert!(
        out.contains("background = \"#1b689d\""),
        "P3 (0.2, 0.4, 0.6)\n{out}"
    );
    assert!(
        out.contains("foreground = \"#929292\""),
        "Calibrated 0.5 gray\n{out}"
    );
    let palette: toml::Table = out.parse().unwrap();
    let palette = palette["terminal"]["palette"].as_array().unwrap();
    assert_eq!(palette[1].as_str(), Some("#ed6320"), "Calibrated");
    assert_eq!(palette[9].as_str(), Some("#f93b00"), "P3, clipped");
    // 没写 Color Space：和 iTerm2 一样按 Calibrated 读，0.8 灰不是 #cccccc。
    assert_eq!(
        palette[7].as_str(),
        Some("#d6d6d6"),
        "no Color Space: as Calibrated"
    );
    for needle in [
        "Tidepool.itermcolors: Display P3 colors → converted to sRGB",
        "Tidepool.itermcolors: Calibrated (Generic RGB) colors → converted to sRGB",
        // 0x00798c 之类饱和的颜色当成 P3 时也超出 sRGB。
        "Tidepool.itermcolors: Ansi 4 Color, Ansi 6 Color, Ansi 9 Color, Ansi 12 Color → theme [terminal] (outside sRGB",
        "Tidepool.itermcolors: colors without a Color Space → read as Calibrated like iTerm2, converted to sRGB",
    ] {
        assert!(err.contains(needle), "missing {needle:?} in\n{err}");
    }
}

#[test]
fn separate_light_and_dark_colors_become_two_themes() {
    let home = tempfile::tempdir().unwrap();
    let path = fixture("Sample Dawn.itermcolors");
    let (code, out, err) = sotty_import(&["itermcolors", &path, "--write"], home.path());
    assert_eq!(code, 0, "{err}");
    let themes = home.path().join(".config/sotty/themes");
    assert_eq!(
        files_under(home.path()),
        [
            themes.join("sample-dawn-dark.toml"),
            themes.join("sample-dawn-light.toml"),
        ],
        "{out}"
    );
    assert!(
        err.contains(
            "Use it with: theme = { light = \"sample-dawn-light\", dark = \"sample-dawn-dark\" }"
        ),
        "{err}"
    );
    let light = fs::read_to_string(themes.join("sample-dawn-light.toml")).unwrap();
    assert!(light.contains("name = \"Sample Dawn Light\""), "{light}");
    assert!(light.contains("appearance = \"light\""), "{light}");
    assert!(light.contains("background = \"#fbf8f2\""), "{light}");
    let dark = fs::read_to_string(themes.join("sample-dawn-dark.toml")).unwrap();
    assert!(dark.contains("background = \"#141a21\""), "{dark}");
    // Tab Color 的三种写法合成一项报告。
    assert!(
        err.contains("Sample Dawn.itermcolors: Tab Color (no Sotty equivalent)"),
        "{err}"
    );
}

#[test]
fn errors() {
    let home = tempfile::tempdir().unwrap();
    // 必须给路径。
    let (code, _, err) = sotty_import(&["itermcolors"], home.path());
    assert_eq!(code, 2, "{err}");
    // 坏文件：报告里说明，什么也不写。
    let (code, _, err) = sotty_import(
        &["itermcolors", &fixture("broken.itermcolors"), "--write"],
        home.path(),
    );
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("not a valid XML plist"), "{err}");
    assert!(files_under(home.path()).is_empty());
    // 二进制 plist：提示先用 plutil 转换。
    let binary = home.path().join("binary.itermcolors");
    fs::write(&binary, b"bplist00\xd1\x01\x02").unwrap();
    let (code, _, err) = sotty_import(&["itermcolors", binary.to_str().unwrap()], home.path());
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("plutil -convert xml1"), "{err}"); // FIFO：不读、不卡住（大小检查对它无效，长度是 0）。
    #[cfg(unix)]
    {
        let fifo = home.path().join("fifo.itermcolors");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let path = fifo.to_str().unwrap().to_owned();
        let home = home.path().to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(sotty_import(&["itermcolors", &path], &home));
        });
        let (code, _, err) = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("a FIFO must not block the import");
        assert_eq!(code, 1, "{err}");
        assert!(err.contains("is not a regular file"), "{err}");
    }
}
