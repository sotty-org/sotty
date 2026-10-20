//! 用户配置：`~/.config/kelp/config.toml`。没有这个文件时全用默认值。
//!
//! 读不出来、不是合法的 TOML、类型不对时**不崩溃**：用默认值启动，把问题交给调用方显示
//! （日志和窗口上的原生提示）。值超出范围时只把那一项换成默认值。
//!
//! 第一版只有字体三项。以后的热重载：监听文件变化，再调一次 [`load`]，把新的 [`Config`]
//! 交给 app 比较新旧、只重建变了的部分（字体变了重建字形缓存，主题变了换调色板）。所以这里
//! 只做"文件 → 值"，不碰窗口和渲染器，值本身可比较。

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// 配置文件大于这个就不读：正常的配置只有几百字节。
const MAX_BYTES: u64 = 1 << 20;

const MIN_FONT_SIZE: f32 = 4.0;
const MAX_FONT_SIZE: f32 = 200.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub font: Font,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    pub family: String,
    /// pt。
    pub size: f32,
    /// 主字体没有某个字时，按顺序先试这些字体，再交给系统的回退。
    pub fallback: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            font: Font {
                family: "Menlo".to_owned(),
                size: 13.0,
                fallback: Vec::new(),
            },
        }
    }
}

/// 文件里的样子：每项都可省略，省略的用默认值。
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawConfig {
    font: RawFont,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawFont {
    family: Option<String>,
    size: Option<f32>,
    fallback: Option<Vec<String>>,
}

/// 第一版认识的键，用来提示拼错的键（不认识的键不算错，只提示）。
const KNOWN: &[(&str, &[&str])] = &[("font", &["family", "size", "fallback"])];

/// 读配置的结果：用来启动的配置，加上要告诉用户的问题（空表示一切正常）。
#[derive(Debug, PartialEq)]
pub struct Loaded {
    pub config: Config,
    pub problems: Vec<String>,
}

/// `~/.config/kelp/config.toml`。
pub fn default_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config/kelp/config.toml"))
}

/// 读 `path`。文件不存在不算问题。
pub fn load(path: &Path) -> Loaded {
    let text = match read_capped(path) {
        Ok(Some(text)) => text,
        Ok(None) => {
            return Loaded {
                config: Config::default(),
                problems: Vec::new(),
            };
        }
        Err(err) => {
            return Loaded {
                config: Config::default(),
                problems: vec![format!("{}: {err}", path.display())],
            };
        }
    };
    let mut loaded = parse(&text);
    for problem in &mut loaded.problems {
        *problem = format!("{}: {problem}", path.display());
    }
    loaded
}

/// 文件不存在时是 `Ok(None)`。
fn read_capped(path: &Path) -> std::io::Result<Option<String>> {
    use std::io::Read;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(std::io::Error::other("file is larger than 1 MiB"));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| std::io::Error::other("file is not valid UTF-8"))
}

/// 解析配置文本。语法或类型错误时整份用默认值；单项的值不合理时只换掉那一项。
pub fn parse(text: &str) -> Loaded {
    let mut problems = Vec::new();
    let table: toml::Table = match toml::from_str(text) {
        Ok(table) => table,
        Err(err) => {
            return Loaded {
                config: Config::default(),
                problems: vec![format!("{}; using defaults", err.message())],
            };
        }
    };
    problems.extend(unknown_keys(&table));
    let raw: RawConfig = match RawConfig::deserialize(toml::Value::Table(table)) {
        Ok(raw) => raw,
        Err(err) => {
            return Loaded {
                config: Config::default(),
                problems: vec![format!("{}; using defaults", err.message())],
            };
        }
    };
    let mut config = Config::default();
    if let Some(family) = raw.font.family {
        if family.trim().is_empty() {
            problems.push("font.family is empty; using the default".to_owned());
        } else {
            config.font.family = family;
        }
    }
    if let Some(size) = raw.font.size {
        if (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&size) {
            config.font.size = size;
        } else {
            problems.push(format!(
                "font.size {size} is outside {MIN_FONT_SIZE}–{MAX_FONT_SIZE}; using the default"
            ));
        }
    }
    if let Some(fallback) = raw.font.fallback {
        config.font.fallback = fallback
            .into_iter()
            .filter(|name| !name.trim().is_empty())
            .collect();
    }
    Loaded { config, problems }
}

fn unknown_keys(table: &toml::Table) -> Vec<String> {
    let mut problems = Vec::new();
    for (key, value) in table {
        let Some((_, fields)) = KNOWN.iter().find(|(name, _)| name == key) else {
            problems.push(format!("unknown key `{key}` is ignored"));
            continue;
        };
        if let toml::Value::Table(section) = value {
            for field in section.keys() {
                if !fields.contains(&field.as_str()) {
                    problems.push(format!("unknown key `{key}.{field}` is ignored"));
                }
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_means_defaults_and_no_problems() {
        let tmp = tempfile::tempdir().unwrap();
        let loaded = load(&tmp.path().join("config.toml"));
        assert_eq!(loaded.config, Config::default());
        assert!(loaded.problems.is_empty());
    }

    #[test]
    fn font_settings_are_read() {
        let loaded = parse(
            r#"
            [font]
            family = "JetBrainsMono Nerd Font"
            size = 14.5
            fallback = ["Symbols Nerd Font Mono", "", "PingFang SC"]
            "#,
        );
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        let font = loaded.config.font;
        assert_eq!(font.family, "JetBrainsMono Nerd Font");
        assert_eq!(font.size, 14.5);
        assert_eq!(font.fallback, ["Symbols Nerd Font Mono", "PingFang SC"]);
        // 只写一部分，其余用默认值。
        let partial = parse("[font]\nsize = 15\n");
        assert_eq!(partial.config.font.size, 15.0);
        assert_eq!(partial.config.font.family, "Menlo");
        assert!(partial.problems.is_empty());
        assert_eq!(parse("").config, Config::default());
    }

    #[test]
    fn broken_files_fall_back_to_defaults_with_a_message() {
        for text in [
            "[font\nfamily = 1",              // 语法错误
            "[font]\nsize = \"big\"\n",       // 类型不对
            "font = 3\n",                     // 段落不是表
            "[font]\nfallback = \"Menlo\"\n", // 应该是数组
        ] {
            let loaded = parse(text);
            assert_eq!(loaded.config, Config::default(), "{text}");
            assert_eq!(loaded.problems.len(), 1, "{text}: {:?}", loaded.problems);
            assert!(
                loaded.problems[0].ends_with("using defaults"),
                "{:?}",
                loaded.problems
            );
        }
    }

    #[test]
    fn bad_values_only_reset_their_own_key() {
        let loaded =
            parse("[font]\nfamily = \" \"\nsize = 1000\nfallback = [\"Apple Color Emoji\"]\n");
        assert_eq!(loaded.config.font.family, "Menlo");
        assert_eq!(loaded.config.font.size, 13.0);
        assert_eq!(loaded.config.font.fallback, ["Apple Color Emoji"]);
        assert_eq!(loaded.problems.len(), 2, "{:?}", loaded.problems);
    }

    #[test]
    fn unknown_keys_are_reported_but_not_fatal() {
        let loaded = parse("[font]\nfamliy = \"Fira Code\"\nsize = 12\n[theme]\nname = \"x\"\n");
        assert_eq!(loaded.config.font.size, 12.0);
        assert_eq!(
            loaded.problems,
            [
                "unknown key `font.famliy` is ignored",
                "unknown key `theme` is ignored"
            ]
        );
    }

    #[test]
    fn unreadable_files_are_problems_with_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let big = tmp.path().join("big.toml");
        std::fs::write(&big, vec![b'#'; (MAX_BYTES + 1) as usize]).unwrap();
        let loaded = load(&big);
        assert_eq!(loaded.config, Config::default());
        assert!(loaded.problems[0].starts_with(&big.display().to_string()));
        let binary = tmp.path().join("bin.toml");
        std::fs::write(&binary, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(load(&binary).problems.len(), 1);
        // 一个目录也不是配置文件。
        assert_eq!(load(tmp.path()).problems.len(), 1);
    }
}
