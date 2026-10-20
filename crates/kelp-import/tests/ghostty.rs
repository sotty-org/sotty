//! `kelp import ghostty` 端到端。fixture 是自己编的（`tests/fixtures/ghostty/home/`，按 HOME 的
//! 结构摆放）。只预览时 HOME 直接指向它；要写文件时先拷进临时目录，不碰真实的 `~`。

use std::fs;
use std::path::{Path, PathBuf};

use kelp_import::cli::{Env, run};

fn fixture_home() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ghostty/home")
}

/// 跑一次 `kelp import …`。返回（退出码，stdout，stderr）。
fn kelp_import(args: &[&str], env: &Env) -> (u8, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(args, env, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn home_env(home: &Path) -> Env {
    Env {
        home: Some(home.as_os_str().to_owned()),
        xdg_config_home: None,
    }
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let p = e.unwrap().path();
        let dest = to.join(p.file_name().unwrap());
        if p.is_dir() {
            copy_tree(&p, &dest);
        } else {
            fs::copy(&p, &dest).unwrap();
        }
    }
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
fn default_files_are_read_in_ghostty_order() {
    // 放在一个很深的目录里：报告里的路径超过 200 字符时要截中间，文件名留着。
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp
        .path()
        .join("a-rather-long-directory-name/".repeat(8))
        .join("home");
    assert!(home.as_os_str().len() > 220);
    copy_tree(&fixture_home(), &home);
    let before = files_under(&home);
    let (code, out, err) = kelp_import(&["ghostty"], &home_env(&home));
    assert_eq!(code, 0, "{err}");
    assert_eq!(files_under(&home), before, "preview writes nothing");

    // XDG 的 config、config.ghostty，再是 Application Support，最后是 config-file 引用的。
    let read: Vec<&str> = err.lines().filter(|l| l.starts_with("Read ")).collect();
    assert_eq!(
        read,
        [
            "Read ~/.config/ghostty/config",
            "Read ~/.config/ghostty/config.ghostty",
            "Read ~/Library/Application Support/com.mitchellh.ghostty/config",
            "Read ~/.config/ghostty/extra.conf",
        ]
    );

    for line in [
        // Application Support 里的 theme 覆盖了 XDG 里的 Dracula；Nord 是用户自己的主题文件，
        // 和自带主题重名，加了 -ghostty。
        "theme = { light = \"harbor-night\", dark = \"nord-ghostty\" }",
        "family = \"Example Mono\"",
        "fallback = [\"Symbols Nerd Font\"]",
        "size = 15",
        "cell_height = 1.1",
        "[text]",
        "bold_is_bright = true",
        "minimum_contrast = 3",
        "[cursor]",
        "blink = false",
        "selection_background = \"#334455\"",
        "palette = { 1 = \"#e05561\", 17 = \"#123456\" }",
    ] {
        assert!(out.lines().any(|l| l == line), "missing {line:?} in\n{out}");
    }
    // 颜色名和 cell-foreground 不导入。
    assert!(!out.contains("foreground ="), "{out}");
    assert!(!out.contains("cursor ="), "{out}");
    let _: toml::Table = out.parse().unwrap();

    for needle in [
        "foreground = black (color names are not imported",
        "cursor-color = cell-foreground (Kelp cannot take",
        "background-opacity = 0.9 (Kelp's window is opaque)",
        "keybind = cmd+t=new_tab",
        "mystery-option = 1 (no Kelp equivalent)",
        "~/.config/ghostty/config: line 15: this line has no equals",
        "Harbor Night: palette 16–255 (1 entry)",
        "Harbor Night: font-family (only colors are read from theme files)",
        "Nord: light or dark → theme meta.appearance",
    ] {
        assert!(err.contains(needle), "missing {needle:?} in\n{err}");
    }
    // 可以没有的引用不存在时不报。
    assert!(!err.contains("missing.conf"), "{err}");
    let to_write: Vec<&str> = err
        .lines()
        .filter(|l| l.starts_with("Theme to write: "))
        .collect();
    assert_eq!(to_write.len(), 2, "{err}");
    assert!(
        to_write[1].ends_with("/kelp/themes/nord-ghostty.toml"),
        "{err}"
    );
    assert!(to_write[1].contains('…'), "{err}");
}

#[test]
fn write_into_a_copy_of_home() {
    let tmp = tempfile::tempdir().unwrap();
    copy_tree(&fixture_home(), tmp.path());
    let kelp = tmp.path().join(".config/kelp");
    let (code, out, err) = kelp_import(&["ghostty", "--write"], &home_env(tmp.path()));
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        files_under(&kelp),
        [
            kelp.join("config.toml"),
            kelp.join("themes/harbor-night.toml"),
            kelp.join("themes/nord-ghostty.toml"),
        ],
        "{out}"
    );
    let harbor = fs::read_to_string(kelp.join("themes/harbor-night.toml")).unwrap();
    for line in [
        "name = \"Harbor Night\"",
        "appearance = \"dark\"",
        "background = \"#0f1720\"",
        "cursor = \"#f0c674\"",
        "selection_background = \"#2a3a4a\"",
    ] {
        assert!(harbor.lines().any(|l| l == line), "{line}\n{harbor}");
    }
    let nord = fs::read_to_string(kelp.join("themes/nord-ghostty.toml")).unwrap();
    assert!(nord.contains("name = \"Nord Ghostty\""), "{nord}");
    assert!(nord.contains("background = \"#2c313c\""), "{nord}");
}

#[test]
fn xdg_config_home_is_honoured() {
    let xdg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    copy_tree(
        &fixture_home().join(".config/ghostty"),
        &xdg.path().join("ghostty"),
    );
    let env = Env {
        home: Some(home.path().as_os_str().to_owned()),
        xdg_config_home: Some(xdg.path().as_os_str().to_owned()),
    };
    let (code, out, err) = kelp_import(&["ghostty", "--write"], &env);
    assert_eq!(code, 0, "{err}");
    // HOME 下没有 Application Support 的文件，theme 停在 XDG 里的 Dracula（Kelp 自带）。
    assert_eq!(
        err.lines().filter(|l| l.starts_with("Read ")).count(),
        3,
        "{err}"
    );
    assert!(err.contains("theme = Dracula → theme (Dracula)"), "{err}");
    assert!(files_under(home.path()).is_empty(), "{out}");
    let config = fs::read_to_string(xdg.path().join("kelp/config.toml")).unwrap();
    assert!(config.contains("theme = \"Dracula\""), "{config}");
    assert!(config.contains("size = 14"), "{config}");
}

#[test]
fn one_file_and_a_theme_by_absolute_path() {
    let tmp = tempfile::tempdir().unwrap();
    let theme = fixture_home().join(".config/ghostty/themes/Harbor Night");
    let config = tmp.path().join("my.conf");
    fs::write(
        &config,
        format!("theme = {}\nconfig-file = gone.conf\n", theme.display()),
    )
    .unwrap();
    let (code, out, err) = kelp_import(
        &["ghostty", config.to_str().unwrap()],
        &home_env(tmp.path()),
    );
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("theme = \"harbor-night\""), "{out}");
    // 用户指定了文件时只读它（和它引用的），默认文件不读。
    assert_eq!(
        err.lines().filter(|l| l.starts_with("Read ")).count(),
        1,
        "{err}"
    );
    assert!(
        err.contains("config-file = gone.conf (file not found)"),
        "{err}"
    );
}

#[test]
fn bundled_ghostty_themes_are_not_read() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    fs::write(
        &config,
        "theme = light:Catppuccin Latte,dark:Some Bundled Theme\n",
    )
    .unwrap();
    let (code, out, err) = kelp_import(
        &["ghostty", config.to_str().unwrap()],
        &home_env(tmp.path()),
    );
    assert_eq!(code, 0, "{err}");
    // Kelp 有同名自带主题的引用它，算近似；没有的不导入。
    assert!(out.contains("theme = \"Catppuccin Latte\""), "{out}");
    assert!(
        err.contains(
            "theme (light) = Catppuccin Latte → theme (Catppuccin Latte) (uses Kelp's bundled theme"
        ),
        "{err}"
    );
    assert!(
        err.contains("theme (dark) = Some Bundled Theme (no theme file"),
        "{err}"
    );
    let (code, _, err) = kelp_import(&["ghostty"], &home_env(tempfile::tempdir().unwrap().path()));
    assert_eq!(code, 1);
    assert!(err.contains("no Ghostty config found"), "{err}");
}

/// config-file 指向 FIFO：报告里说明，不读、不卡住。
#[cfg(unix)]
#[test]
fn a_fifo_include_is_reported_not_read() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().to_owned();
    let dir = home.join(".config/ghostty");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("config"), "font-size = 14\nconfig-file = pipe\n").unwrap();
    let pipe = std::ffi::CString::new(dir.join("pipe").as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);

    let (tx, rx) = std::sync::mpsc::channel();
    let env = home_env(&home);
    std::thread::spawn(move || {
        let _ = tx.send(kelp_import(&["ghostty"], &env));
    });
    let (code, out, err) = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("a FIFO must not block the import");
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("size = 14"), "{out}");
    assert!(err.contains("pipe is not a regular file"), "{err}");
}
