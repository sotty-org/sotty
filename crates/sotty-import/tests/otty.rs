//! `sotty import otty` 端到端：fixture 是自己编的（`tests/fixtures/otty/`），读写都在临时目录里，
//! 不碰真实的 `~/.config`，也不依赖 `HOME`。

use std::fs;
use std::path::{Path, PathBuf};

use sotty_import::cli::{Env, run};
use sotty_import::otty::{self, OttyTheme};
use sotty_import::{Kind, Origin, ThemeChoice, ThemeRef};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/otty")
}

fn fixture_themes() -> Vec<OttyTheme> {
    let mut names: Vec<_> = fs::read_dir(fixtures().join("themes"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|n| OttyTheme {
            text: fs::read_to_string(fixtures().join("themes").join(&n)).unwrap(),
            file_name: n,
        })
        .collect()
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
fn the_fixture_converts_as_documented() {
    let config = fs::read_to_string(fixtures().join("config.toml")).unwrap();
    let imp = otty::convert(&config, "config.toml", &fixture_themes());
    let settings = imp.settings.as_ref().unwrap();
    // auto-theme-dark-mode = true：跟随系统。两个名字都在 themes/ 里有文件；Nord 和自带主题
    // 重名，加了 -otty。
    assert_eq!(
        settings.theme,
        Some(ThemeChoice::System {
            light: ThemeRef::File(0),
            dark: ThemeRef::File(1)
        })
    );
    let stems = imp.wanted_stems();
    assert_eq!(stems, ["harbor-night", "nord-otty"]);
    let text = imp.config_text(&stems, Origin::Command).unwrap();
    for line in [
        "theme = { light = \"harbor-night\", dark = \"nord-otty\" }",
        "family = \"Example Mono NF Medium\"",
        "fallback = [\"Symbols Nerd Font\"]",
        "size = 13.5",
        "cell_height = 1.12",
        "thicken = true",
        "[colors.terminal]",
        "foreground = \"#d0d0d0\"",
        "palette = { 1 = \"#e05561\", 17 = \"#123456\" }",
    ] {
        assert!(
            text.lines().any(|l| l == line),
            "missing {line:?} in\n{text}"
        );
    }
    // 半透明的光标色不能进 [colors.terminal]。
    assert!(!text.contains("cursor"), "{text}");
    // 生成的配置是合法的 TOML。
    let _: toml::Table = text.parse().unwrap();

    let nord = &imp.themes[1].body;
    assert!(nord.contains("name = \"Nord Otty\""), "{nord}");
    assert!(
        nord.contains("appearance = \"dark\""),
        "guessed from the background"
    );
    // [titlebar] 是 none，退到 [sidebar]。
    assert!(nord.contains("chrome_background = \"#3b4252\""), "{nord}");
    let harbor = &imp.themes[0].body;
    // rgba(255,255,255,0.10) 叠在 #0f1720 上。
    assert!(
        harbor.contains("chrome_background = \"#272f37\""),
        "{harbor}"
    );
    // 悬停底色可以半透明，原样保留。
    assert!(
        harbor.contains("tab_hover_background = \"#ffffff0f\""),
        "{harbor}"
    );
    for t in &imp.themes {
        let _: toml::Table = t.text(sotty_import::Origin::Command).parse().unwrap();
    }

    let find = |kind: Kind, needle: &str| {
        imp.report
            .entries
            .iter()
            .any(|e| e.kind == kind && e.source.contains(needle))
    };
    // 全名原样写进 font.family，字重交给 sotty-render。
    assert!(find(Kind::Mapped, "font-family = Example Mono NF Medium"));
    assert!(find(Kind::Approximate, "adjust-cell-height"));
    assert!(find(Kind::Mapped, "font-size = 13.5"));
    assert!(find(Kind::Skipped, "cursor = rgba"));
    assert!(find(Kind::Skipped, "open-with-app = Code"));
    assert!(find(Kind::Skipped, "open-with-app = Zed"));
    assert!(find(Kind::Skipped, "keybind"));
    assert!(find(Kind::Skipped, "mystery-option"));
    assert!(find(Kind::Skipped, "line 21"));
    assert!(find(
        Kind::Skipped,
        "harbor-night.ottytheme: [token] accent"
    ));
    assert!(find(Kind::Skipped, "harbor-night.ottytheme: [tab] radius"));
    // 没被引用的坏主题文件不出现在报告里。
    assert!(
        !imp.report
            .entries
            .iter()
            .any(|e| e.source.contains("broken"))
    );
}

#[test]
fn bundled_theme_is_referenced_when_otty_has_no_file() {
    let imp = otty::convert(
        "theme = \"Dracula\"\ntheme-dark = \"Nord\"\nauto-theme-dark-mode = false\n",
        "config.toml",
        &[],
    );
    let settings = imp.settings.as_ref().unwrap();
    assert_eq!(
        settings.theme,
        Some(ThemeChoice::Fixed(ThemeRef::Builtin("Dracula")))
    );
    assert!(imp.themes.is_empty());
    assert!(
        imp.config_text(&[], Origin::Command)
            .unwrap()
            .contains("theme = \"Dracula\"")
    );
    // auto 关着：theme-dark 不用，报告里说明。
    assert!(
        imp.report
            .entries
            .iter()
            .any(|e| e.kind == Kind::Skipped && e.source.starts_with("theme-dark"))
    );
    let unknown = otty::convert("theme = \"No Such Theme\"\n", "config.toml", &[]);
    assert_eq!(unknown.settings.unwrap().theme, None);
}

#[test]
fn preview_writes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let config = fixtures().join("config.toml");
    let (code, out, err) = sotty_import(&["otty", config.to_str().unwrap()], home.path());
    assert_eq!(code, 0, "{err}");
    assert!(
        out.starts_with("# Imported from Otty (config.toml)"),
        "{out}"
    );
    assert!(err.contains("Not Imported"), "{err}");
    assert!(err.contains("Nothing was written"), "{err}");
    assert!(files_under(home.path()).is_empty());
}

#[test]
fn write_then_write_again() {
    let home = tempfile::tempdir().unwrap();
    let sotty = home.path().join(".config/sotty");
    let config = fixtures().join("config.toml");
    let args = ["otty", config.to_str().unwrap(), "--write"];
    let (code, out, err) = sotty_import(&args, home.path());
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        files_under(home.path()),
        [
            sotty.join("config.toml"),
            sotty.join("themes/harbor-night.toml"),
            sotty.join("themes/nord-otty.toml"),
        ],
        "{out}"
    );
    // 第二次：内容都一样，什么也不多写。
    let (code, out, _) = sotty_import(&args, home.path());
    assert_eq!(code, 0);
    assert_eq!(out.matches("Already there").count(), 3, "{out}");
    assert_eq!(files_under(home.path()).len(), 3);

    // 用户改过 config.toml：不覆盖，写 config.imported.toml。
    fs::write(sotty.join("config.toml"), "# mine\n").unwrap();
    let (code, _, err) = sotty_import(&args, home.path());
    assert_eq!(code, 0);
    assert_eq!(
        fs::read_to_string(sotty.join("config.toml")).unwrap(),
        "# mine\n"
    );
    assert!(sotty.join("config.imported.toml").exists());
    assert!(err.contains("Merge"), "{err}");
}

#[test]
fn xdg_config_home_is_honoured() {
    let home = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let env = Env {
        home: Some(home.path().as_os_str().to_owned()),
        xdg_config_home: Some(xdg.path().as_os_str().to_owned()),
        ghostty_resources: None,
    };
    let theme = fixtures().join("themes/harbor-night.ottytheme");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(
        &["otty", theme.to_str().unwrap(), "--write"],
        &env,
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0);
    assert_eq!(
        files_under(xdg.path()),
        [xdg.path().join("sotty/themes/harbor-night.toml")]
    );
    assert!(files_under(home.path()).is_empty());
    assert!(
        String::from_utf8(err)
            .unwrap()
            .contains("theme = \"harbor-night\"")
    );
}

#[test]
fn one_theme_file() {
    let home = tempfile::tempdir().unwrap();
    let theme = fixtures().join("themes/nord.ottytheme");
    let (code, out, err) = sotty_import(&["otty", theme.to_str().unwrap()], home.path());
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("[terminal]"),
        "stdout is the theme file: {out}"
    );
    assert!(err.contains("theme = \"nord-otty\""), "{err}");
    assert!(files_under(home.path()).is_empty());
}

#[test]
fn errors_and_usage() {
    let home = tempfile::tempdir().unwrap();
    let missing = home.path().join("nope.toml");
    let (code, _, err) = sotty_import(&["otty", missing.to_str().unwrap()], home.path());
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("cannot read"), "{err}");
    // 默认路径在 HOME 下，不存在时同样是读失败。
    assert_eq!(sotty_import(&["otty"], home.path()).0, 1);
    for args in [
        &[][..],
        &["foo"][..],
        &["otty", "--force"][..],
        &["otty", "a", "b"][..],
    ] {
        let (code, _, err) = sotty_import(args, home.path());
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(err.contains("Usage"), "{err}");
    }
    let (code, out, _) = sotty_import(&["--help"], home.path());
    assert_eq!(code, 0);
    assert!(out.contains("sotty import otty"));
    // 坏主题文件单独导入：报告里说明，什么也不写。
    let broken = fixtures().join("themes/broken.ottytheme");
    let (code, _, err) = sotty_import(&["otty", broken.to_str().unwrap(), "--write"], home.path());
    assert_eq!(code, 0);
    assert!(err.contains("not valid TOML"), "{err}");
    assert!(files_under(home.path()).is_empty());
}
