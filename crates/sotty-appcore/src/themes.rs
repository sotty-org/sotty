//! 选主题（`docs/design/sotty-shell.md` §8.2）：按配置里的 `theme` 和当前的明暗找到主题文件，
//! 合并 `[colors]` 覆盖项，解析成 [`Theme`]。找不到、解析失败时退回自带的 Sotty Light 或
//! Sotty Dark，并报一条问题，其他配置照常生效。
//!
//! 纯函数，不碰窗口和渲染器：用户主题目录和自带主题列表都由调用方传进来，方便测试。

use std::path::Path;

use sotty_core::Appearance;
use sotty_render::theme::{Theme, ThemeOverrides};

use crate::config::{self, ThemeSpec};

/// 选出来的主题，和要告诉用户的问题（已经带上文件名或 `colors.` 前缀）。
#[derive(Debug)]
pub struct Resolved {
    pub theme: Theme,
    pub problems: Vec<String>,
}

/// `spec` 写成表（跟随系统）时按 `appearance` 选 light 或 dark 那一边；固定写法忽略它。
/// `user_dir` 是 `~/.config/sotty/themes/`，`builtins` 是 `sotty_render::theme::builtin_themes()`。
pub fn resolve(
    spec: &ThemeSpec,
    appearance: Appearance,
    colors: &toml::Table,
    user_dir: Option<&Path>,
    builtins: &[(&str, &str)],
) -> Resolved {
    let (overrides, color_problems) = ThemeOverrides::from_table(colors);
    let mut problems: Vec<String> = color_problems
        .iter()
        .map(|p| format!("colors.{p}"))
        .collect();
    let (name, fallback) = match spec {
        ThemeSpec::Fixed(name) => (name.as_str(), fallback_for(appearance)),
        ThemeSpec::System { light, dark } => match appearance {
            Appearance::Light => (light.as_str(), config::DEFAULT_LIGHT_THEME),
            Appearance::Dark => (dark.as_str(), config::DEFAULT_DARK_THEME),
        },
    };
    let theme = match find(name, user_dir, builtins) {
        Ok((label, src)) => match Theme::from_toml(&src, &overrides) {
            Ok((mut theme, theme_problems)) => {
                problems.extend(theme_problems.iter().map(|p| format!("{label}: {p}")));
                if theme.name.is_empty() {
                    theme.name = name.to_owned();
                }
                Some(theme)
            }
            Err(err) => {
                problems.push(format!("{label}: {err}; using {fallback}"));
                None
            }
        },
        Err(problem) => {
            problems.push(format!("{problem}; using {fallback}"));
            None
        }
    };
    let theme = theme.unwrap_or_else(|| builtin(fallback, builtins, &overrides));
    Resolved { theme, problems }
}

/// 固定写法的主题找不到时，按当前明暗退回自带的那一套。
fn fallback_for(appearance: Appearance) -> &'static str {
    match appearance {
        Appearance::Light => config::DEFAULT_LIGHT_THEME,
        Appearance::Dark => config::DEFAULT_DARK_THEME,
    }
}

/// 自带主题（合并覆盖项）。覆盖项不会让自带主题解析失败（只有语法错和 `[terminal]` 必填项
/// 才会），万一失败就用不带覆盖项的默认值。
fn builtin(name: &str, builtins: &[(&str, &str)], overrides: &ThemeOverrides) -> Theme {
    builtins
        .iter()
        .find(|(n, _)| *n == name)
        .and_then(|(_, src)| Theme::from_toml(src, overrides).ok())
        .map(|(theme, _)| theme)
        .unwrap_or_else(|| {
            if name == config::DEFAULT_LIGHT_THEME {
                Theme::light()
            } else {
                Theme::dark()
            }
        })
}

/// 名字规范化。规则放在 sotty-import 里（`sotty import` 生成的主题文件名要和这里查找的口径一致），
/// 这里直接用它。
pub use sotty_import::normalize;

/// 按名字或绝对路径找主题的源文本。返回问题里引用它的标签（文件路径或自带主题名）和源文本。
fn find(
    name: &str,
    user_dir: Option<&Path>,
    builtins: &[(&str, &str)],
) -> Result<(String, String), String> {
    let path = Path::new(name);
    if path.is_absolute() {
        return read(path);
    }
    // 相对路径和带分隔符的名字都不接受：名字只用来在 themes/ 里找，不能跳出这个目录。
    if name.contains(['/', '\\']) || name.contains("..") {
        return Err(format!(
            "theme `{name}`: use a theme name or an absolute path"
        ));
    }
    let key = normalize(name);
    if let Some(dir) = user_dir {
        let file = dir.join(format!("{key}.toml"));
        match read(&file) {
            Ok(found) => return Ok(found),
            // 文件不存在才去找自带的；存在但读不出来要报出来，不能悄悄换成别的主题。指向
            // 不存在的文件的符号链接也算存在：`exists()` 跟随链接，对它是 false，所以这里看
            // 链接本身。
            Err(_) if file.symlink_metadata().is_err() => {}
            Err(problem) => return Err(problem),
        }
    }
    builtins
        .iter()
        .find(|(n, _)| normalize(n) == key)
        .map(|(n, src)| ((*n).to_owned(), (*src).to_owned()))
        .ok_or_else(|| format!("theme `{name}` was not found"))
}

fn read(path: &Path) -> Result<(String, String), String> {
    let label = path.display().to_string();
    match config::read_file(path) {
        Ok(Some(src)) => Ok((label, src)),
        Ok(None) if path.symlink_metadata().is_ok() => {
            Err(format!("{label}: the link points to a missing file"))
        }
        Ok(None) => Err(format!("{label}: the file does not exist")),
        Err(err) => Err(format!("{label}: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK: &str = r##"
        [meta]
        name = "Sotty Dark"
        [terminal]
        foreground = "#dddddd"
        background = "#111111"
        palette = ["#000000", "#cc0000", "#00cc00", "#cccc00", "#4466ff", "#cc00cc", "#00cccc", "#cccccc",
                   "#555555", "#ff5555", "#55ff55", "#ffff55", "#7f95ff", "#ff55ff", "#55ffff", "#ffffff"]
    "##;
    const LIGHT: &str = r##"
        [meta]
        name = "Sotty Light"
        [terminal]
        foreground = "#222222"
        background = "#fafafa"
        palette = ["#000000", "#aa0000", "#007700", "#776600", "#0033aa", "#880088", "#006677", "#bbbbbb",
                   "#555555", "#cc3333", "#228822", "#887700", "#2255cc", "#aa22aa", "#118888", "#ffffff"]
    "##;
    // Nord 调色板（https://github.com/nordtheme/nord，MIT，许可全文在
    // crates/sotty-render/themes/LICENSE-nord）。
    const NORD: &str = r##"
        [meta]
        name = "Nord"
        [terminal]
        foreground = "#d8dee9"
        background = "#2e3440"
        palette = ["#3b4252", "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead", "#88c0d0", "#e5e9f0",
                   "#4c566a", "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead", "#8fbcbb", "#eceff4"]
    "##;
    const BUILTINS: &[(&str, &str)] =
        &[("Sotty Dark", DARK), ("Sotty Light", LIGHT), ("Nord", NORD)];

    fn fixed(name: &str) -> ThemeSpec {
        ThemeSpec::Fixed(name.into())
    }

    fn resolve_in(spec: &ThemeSpec, appearance: Appearance, dir: Option<&Path>) -> Resolved {
        resolve(spec, appearance, &toml::Table::new(), dir, BUILTINS)
    }

    #[test]
    fn names_are_normalized() {
        let r = resolve_in(&fixed("nord"), Appearance::Light, None);
        assert_eq!(r.theme.name, "Nord");
        assert!(r.problems.is_empty(), "{:?}", r.problems);
    }

    /// sotty-import 不依赖 sotty-render，自带主题的名单在那边另存了一份，要和这里的一致。
    #[test]
    fn import_knows_the_bundled_themes() {
        let names: Vec<&str> = sotty_render::theme::builtin_themes()
            .iter()
            .map(|(n, _)| *n)
            .collect();
        assert_eq!(sotty_import::BUILTIN_THEMES, names.as_slice());
    }

    /// `sotty import otty` 的 fixture 转出来的配置和主题，Sotty 读起来没有任何问题：配置项都认识，
    /// 两个主题按配置里的名字都找得到、解析干净。
    #[test]
    fn imported_otty_settings_load_cleanly() {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sotty-import/tests/fixtures/otty");
        let config = std::fs::read_to_string(fixtures.join("config.toml")).unwrap();
        let themes: Vec<sotty_import::otty::OttyTheme> = ["harbor-night", "nord", "broken"]
            .iter()
            .map(|n| sotty_import::otty::OttyTheme {
                file_name: format!("{n}.ottytheme"),
                text: std::fs::read_to_string(fixtures.join(format!("themes/{n}.ottytheme")))
                    .unwrap(),
            })
            .collect();
        let import = sotty_import::otty::convert(&config, "config.toml", &themes);
        let tmp = tempfile::tempdir().unwrap();
        let written = sotty_import::write::write(&import, tmp.path());
        assert!(written.failed.is_empty(), "{:?}", written.failed);

        let loaded = config::load(&tmp.path().join("config.toml"));
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        assert_eq!(loaded.config.font.family, "Example Mono NF Medium");
        assert_eq!(loaded.config.font.cell_height, 1.12);
        let builtins = sotty_render::theme::builtin_themes();
        for (appearance, name) in [
            (Appearance::Light, "Harbor Night"),
            (Appearance::Dark, "Nord Otty"),
        ] {
            let r = resolve(
                &loaded.config.theme,
                appearance,
                &loaded.config.colors,
                Some(&tmp.path().join("themes")),
                builtins,
            );
            assert!(r.problems.is_empty(), "{name}: {:?}", r.problems);
            assert_eq!(r.theme.name, name);
        }
    }

    #[test]
    fn imported_ghostty_settings_load_cleanly() {
        // XDG_CONFIG_HOME 指到临时目录，Ghostty 的 fixture 拷进去，导入结果也写在那里。
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../sotty-import/tests/fixtures/ghostty/home/.config/ghostty");
        let xdg = tempfile::tempdir().unwrap();
        let ghostty = xdg.path().join("ghostty");
        std::fs::create_dir_all(ghostty.join("themes")).unwrap();
        for f in [
            "config",
            "config.ghostty",
            "themes/Harbor Night",
            "themes/Nord",
        ] {
            std::fs::copy(fixtures.join(f), ghostty.join(f)).unwrap();
        }
        // config 里引用的 extra.conf 最后读：在这里把主题换成两个用户主题。
        std::fs::write(
            ghostty.join("extra.conf"),
            "theme = light:Harbor Night,dark:Nord\nminimum-contrast = 3\n",
        )
        .unwrap();
        let env = sotty_import::cli::Env {
            home: Some(xdg.path().join("home").into_os_string()),
            xdg_config_home: Some(xdg.path().as_os_str().to_owned()),
            ghostty_resources: None,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = sotty_import::cli::run(&["ghostty", "--write"], &env, &mut out, &mut err);
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));

        let sotty = xdg.path().join("sotty");
        let loaded = config::load(&sotty.join("config.toml"));
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        assert_eq!(loaded.config.font.family, "Example Mono");
        assert_eq!(loaded.config.text.minimum_contrast, 3.0);
        assert!(loaded.config.text.bold_is_bright);
        assert!(!loaded.config.cursor.blink);
        let builtins = sotty_render::theme::builtin_themes();
        for (appearance, name) in [
            (Appearance::Light, "Harbor Night"),
            (Appearance::Dark, "Nord Ghostty"),
        ] {
            let r = resolve(
                &loaded.config.theme,
                appearance,
                &loaded.config.colors,
                Some(&sotty.join("themes")),
                builtins,
            );
            assert!(r.problems.is_empty(), "{name}: {:?}", r.problems);
            assert_eq!(r.theme.name, name);
        }
    }

    #[test]
    fn imported_itermcolors_themes_load_cleanly() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../sotty-import/tests/fixtures/itermcolors");
        let xdg = tempfile::tempdir().unwrap();
        let env = sotty_import::cli::Env {
            home: None,
            xdg_config_home: Some(xdg.path().as_os_str().to_owned()),
            ghostty_resources: None,
        };
        for file in ["Harbor Dusk", "Tidepool", "Sample Dawn"] {
            let path = fixtures.join(format!("{file}.itermcolors"));
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let args = ["itermcolors", path.to_str().unwrap(), "--write"];
            let code = sotty_import::cli::run(&args, &env, &mut out, &mut err);
            assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        }
        let builtins = sotty_render::theme::builtin_themes();
        for name in [
            "Harbor Dusk",
            "Tidepool",
            "Sample Dawn Light",
            "Sample Dawn Dark",
        ] {
            let r = resolve(
                &fixed(name),
                Appearance::Dark,
                &toml::Table::new(),
                Some(&xdg.path().join("sotty/themes")),
                builtins,
            );
            assert!(r.problems.is_empty(), "{name}: {:?}", r.problems);
            assert_eq!(r.theme.name, name);
        }
    }

    /// 真正的自带主题：每一个都能按名字（也能按不带重音的写法）找到，解析时没有问题。
    #[test]
    fn every_builtin_theme_resolves_by_name() {
        let builtins = sotty_render::theme::builtin_themes();
        assert!(builtins.len() >= 19, "{}", builtins.len());
        for (name, _) in builtins {
            for spelling in [name.to_string(), normalize(name)] {
                let r = resolve(
                    &fixed(&spelling),
                    Appearance::Dark,
                    &toml::Table::new(),
                    None,
                    builtins,
                );
                assert_eq!(r.theme.name, *name, "{spelling}");
                assert!(r.problems.is_empty(), "{spelling}: {:?}", r.problems);
            }
        }
    }

    #[test]
    fn the_user_directory_wins() {
        let tmp = tempfile::tempdir().unwrap();
        // 和自带的 Nord 同名，背景不同；没写 [meta] name，用配置里的名字补上。
        let mine = NORD
            .replace("#2e3440", "#202020")
            .replace("name = \"Nord\"", "");
        std::fs::write(tmp.path().join("nord.toml"), mine).unwrap();
        let r = resolve_in(&fixed("Nord"), Appearance::Dark, Some(tmp.path()));
        assert_eq!(r.theme.terminal.bg, sotty_core::Rgb::new(0x20, 0x20, 0x20));
        assert_eq!(r.theme.name, "Nord");
        // 用户目录里没有的名字照样找自带的。
        let r = resolve_in(&fixed("Sotty Light"), Appearance::Dark, Some(tmp.path()));
        assert_eq!(r.theme.name, "Sotty Light");
    }

    #[test]
    fn paths_must_be_absolute() {
        for name in ["themes/nord", "../nord", "nord/../x", "a\\b"] {
            let r = resolve_in(&fixed(name), Appearance::Dark, None);
            assert_eq!(r.theme.name, "Sotty Dark", "{name}");
            assert_eq!(r.problems.len(), 1, "{name}: {:?}", r.problems);
            assert!(
                r.problems[0].contains("use a theme name or an absolute path"),
                "{:?}",
                r.problems
            );
        }
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("mine.toml");
        std::fs::write(&file, NORD).unwrap();
        let r = resolve_in(&fixed(file.to_str().unwrap()), Appearance::Dark, None);
        assert_eq!(r.theme.name, "Nord");
    }

    #[test]
    fn missing_or_broken_themes_fall_back_with_a_problem() {
        let r = resolve_in(&fixed("No Such Theme"), Appearance::Light, None);
        assert_eq!(r.theme.name, "Sotty Light", "falls back by appearance");
        assert_eq!(
            r.problems,
            ["theme `No Such Theme` was not found; using Sotty Light"]
        );

        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("broken.toml"), "[terminal\n").unwrap();
        let r = resolve_in(&fixed("broken"), Appearance::Dark, Some(tmp.path()));
        assert_eq!(r.theme.name, "Sotty Dark");
        assert_eq!(r.problems.len(), 1);
        assert!(
            r.problems[0].starts_with(&tmp.path().join("broken.toml").display().to_string()),
            "{:?}",
            r.problems
        );
        assert!(
            r.problems[0].ends_with("; using Sotty Dark"),
            "{:?}",
            r.problems
        );
    }

    #[test]
    #[cfg(unix)]
    fn broken_links_are_reported_not_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("nord.toml");
        std::os::unix::fs::symlink(tmp.path().join("gone.toml"), &link).unwrap();
        // 和自带的 Nord 同名，但用户显然想用自己的那份：不能悄悄换成自带的。
        let r = resolve_in(&fixed("Nord"), Appearance::Dark, Some(tmp.path()));
        assert_eq!(r.theme.name, "Sotty Dark");
        assert_eq!(
            r.problems,
            [format!(
                "{}: the link points to a missing file; using Sotty Dark",
                link.display()
            )]
        );
    }

    #[test]
    fn system_spec_follows_the_appearance() {
        let spec = ThemeSpec::System {
            light: "Sotty Light".into(),
            dark: "Nord".into(),
        };
        assert_eq!(
            resolve_in(&spec, Appearance::Light, None).theme.name,
            "Sotty Light"
        );
        assert_eq!(resolve_in(&spec, Appearance::Dark, None).theme.name, "Nord");
        // 那一边找不到：退回那一边的默认值。
        let spec = ThemeSpec::System {
            light: "Nope".into(),
            dark: "Nord".into(),
        };
        let r = resolve_in(&spec, Appearance::Light, None);
        assert_eq!(r.theme.name, "Sotty Light");
        assert_eq!(r.problems.len(), 1);
    }

    #[test]
    fn colors_override_and_report_with_a_prefix() {
        let colors: toml::Table =
            toml::from_str("[terminal]\nbackground = \"#000000\"\nnope = 1\n").unwrap();
        let r = resolve(&fixed("Nord"), Appearance::Dark, &colors, None, BUILTINS);
        assert_eq!(r.theme.terminal.bg, sotty_core::Rgb::new(0, 0, 0));
        assert_eq!(r.problems.len(), 1, "{:?}", r.problems);
        assert!(
            r.problems[0].starts_with("colors.terminal.nope"),
            "{:?}",
            r.problems
        );
        // 退回默认主题时覆盖项照样生效
        let r = resolve(&fixed("Nope"), Appearance::Dark, &colors, None, BUILTINS);
        assert_eq!(r.theme.terminal.bg, sotty_core::Rgb::new(0, 0, 0));
    }
}
