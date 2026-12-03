//! `.sottyrec` 录制格式。
//!
//! 文件是 NDJSON（每行一个 JSON 对象，UTF-8，`\n` 分隔）：
//!
//! ```text
//! {"sottyrec":1,"start":"2026-10-20T08:00:00.000000Z","cmd":["claude"],"cols":120,"rows":40,...}
//! {"t":0,"k":"o","d":"G1s/MjAyNiRw"}
//! {"t":1520,"k":"q","st":"bel","d":"..."}
//! {"t":20311,"k":"r","cols":100,"rows":40}
//! {"t":901233,"k":"x","code":0}
//! ```
//!
//! - `t`：距离录制开始的微秒数（单调时钟）。
//! - `k`：事件种类。`o` 输出、`i` 输入、`r` resize、`x` 子进程退出、`q` 已应答 OSC 7501 查询。
//! - `d`：字节数据，标准 base64（带 padding）。
//!
//! 读取时忽略未知字段，方便以后加字段；未知的 `k` 会报错。

use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::probe::Terminator;

/// 当前格式版本，写在 header 的 `sottyrec` 字段里。
pub const FORMAT_VERSION: u32 = 1;

/// 录制文件第一行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    /// 格式版本，目前是 [`FORMAT_VERSION`]。
    #[serde(rename = "sottyrec")]
    pub version: u32,
    /// 录制开始的墙钟时间，RFC 3339 UTC，例如 `2026-10-20T08:00:00.123456Z`。
    pub start: String,
    /// 子进程命令行（argv）。
    pub cmd: Vec<String>,
    /// 初始列数。
    pub cols: u16,
    /// 初始行数。
    pub rows: u16,
    /// 子进程看到的 `TERM`。
    #[serde(default)]
    pub term: Option<String>,
    /// 子进程看到的 `TERM_PROGRAM`。
    #[serde(default)]
    pub term_program: Option<String>,
    /// 子进程看到的 `TERM_PROGRAM_VERSION`。
    #[serde(default)]
    pub term_program_version: Option<String>,
    /// 宿主终端信息（从 sotty-rec 自己的环境变量推断）。
    #[serde(default)]
    pub host: HostInfo,
    /// 录制器名字和版本，例如 `sotty-rec 0.1.0`。
    pub recorder: String,
    /// 是否录了输入（`i` 事件）。
    #[serde(default)]
    pub record_input: bool,
    /// 为了不暴露宿主终端身份，从子进程环境里删掉的变量名（只记名字，不记值）。
    #[serde(default)]
    pub stripped_env: Vec<String>,
}

/// 宿主终端信息。所有字段都可能缺失。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInfo {
    /// 推断出的终端名字，例如 `ghostty`、`iTerm.app`、`kitty`、`tmux`。
    #[serde(default)]
    pub name: Option<String>,
    /// 宿主的 `TERM`。
    #[serde(default)]
    pub term: Option<String>,
    /// 宿主的 `TERM_PROGRAM`。
    #[serde(default)]
    pub term_program: Option<String>,
    /// 宿主的 `TERM_PROGRAM_VERSION`。
    #[serde(default)]
    pub term_program_version: Option<String>,
}

/// 录制事件。`t` 是距录制开始的微秒数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k")]
pub enum Event {
    /// PTY 输出的原始字节（`k = "o"`）。包括被 sotty-rec 拦下、没有转发给宿主的 `OSC 7501;?` 查询。
    #[serde(rename = "o")]
    Output {
        t: u64,
        #[serde(rename = "d", with = "b64")]
        data: Vec<u8>,
    },
    /// 写进 PTY 的输入字节（`k = "i"`），只有 `--record-input` 时才有。
    /// 宿主对 DA1、DECRQM 等查询的应答也走这条路。sotty-rec 自己写回的 7501 应答不算输入，记在 [`Event::Query`]。
    #[serde(rename = "i")]
    Input {
        t: u64,
        #[serde(rename = "d", with = "b64")]
        data: Vec<u8>,
    },
    /// 窗口尺寸变化（`k = "r"`）。
    #[serde(rename = "r")]
    Resize { t: u64, cols: u16, rows: u16 },
    /// 子进程退出（`k = "x"`）。正常退出时 `code` 有值；被信号杀死时 `signal` 有值。
    #[serde(rename = "x")]
    Exit {
        t: u64,
        code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<i32>,
    },
    /// sotty-rec 识别到 `OSC 7501;?` 并已写回应答（`k = "q"`）。
    /// 对应的查询字节在此前的 [`Event::Output`] 里。
    #[serde(rename = "q")]
    Query {
        t: u64,
        /// 查询使用的终止符，应答用同一种。
        #[serde(rename = "st")]
        terminator: Terminator,
        /// 写回 PTY 的完整应答字节。
        #[serde(rename = "d", with = "b64")]
        reply: Vec<u8>,
    },
}

impl Event {
    /// 事件时间（微秒）。
    pub fn t(&self) -> u64 {
        match self {
            Event::Output { t, .. }
            | Event::Input { t, .. }
            | Event::Resize { t, .. }
            | Event::Exit { t, .. }
            | Event::Query { t, .. } => *t,
        }
    }
}

/// 读写录制文件时的错误。
#[derive(Debug)]
pub enum Error {
    /// 底层 I/O 错误。
    Io(io::Error),
    /// 某一行 JSON 解析失败。`line` 从 1 开始计。
    Json {
        line: usize,
        source: serde_json::Error,
    },
    /// 文件为空，没有 header。
    MissingHeader,
    /// header 里的版本号不认识。
    UnsupportedVersion(u32),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O 错误：{e}"),
            Error::Json { line, source } => write!(f, "第 {line} 行解析失败：{source}"),
            Error::MissingHeader => write!(f, "录制文件为空，缺少 header"),
            Error::UnsupportedVersion(v) => write!(f, "不支持的录制格式版本 {v}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            Error::Json { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

/// 流式读取器：构造时读 header，之后作为迭代器逐条产出事件。空行会被跳过。
pub struct Reader<R> {
    header: Header,
    lines: io::Lines<R>,
    line_no: usize,
}

impl Reader<BufReader<File>> {
    /// 打开一个录制文件。
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        Reader::new(BufReader::new(File::open(path)?))
    }
}

impl<R: BufRead> Reader<R> {
    /// 从任意 `BufRead` 读取，先解析 header。
    pub fn new(reader: R) -> Result<Self, Error> {
        let mut lines = reader.lines();
        let mut line_no = 0;
        let header: Header = loop {
            let Some(line) = lines.next() else {
                return Err(Error::MissingHeader);
            };
            line_no += 1;
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            break serde_json::from_str(&line).map_err(|source| Error::Json {
                line: line_no,
                source,
            })?;
        };
        if header.version != FORMAT_VERSION {
            return Err(Error::UnsupportedVersion(header.version));
        }
        Ok(Reader {
            header,
            lines,
            line_no,
        })
    }

    /// 录制文件的 header。
    pub fn header(&self) -> &Header {
        &self.header
    }
}

impl<R: BufRead> Iterator for Reader<R> {
    type Item = Result<Event, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let line = match self.lines.next()? {
                Ok(l) => l,
                Err(e) => return Some(Err(e.into())),
            };
            self.line_no += 1;
            if line.trim().is_empty() {
                continue;
            }
            let line_no = self.line_no;
            return Some(serde_json::from_str(&line).map_err(|source| Error::Json {
                line: line_no,
                source,
            }));
        }
    }
}

/// 整个文件读进内存后的结果，适合小文件和测试。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recording {
    pub header: Header,
    pub events: Vec<Event>,
}

impl Recording {
    /// 读取整个录制文件。
    pub fn load(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::from_reader(BufReader::new(File::open(path)?))
    }

    /// 从任意 `BufRead` 读取整个录制。
    pub fn from_reader(reader: impl BufRead) -> Result<Self, Error> {
        let mut r = Reader::new(reader)?;
        let events = (&mut r).collect::<Result<Vec<_>, _>>()?;
        Ok(Recording {
            header: r.header,
            events,
        })
    }

    /// 所有输出字节按顺序拼起来（不含时间信息）。
    pub fn output_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for e in &self.events {
            if let Event::Output { data, .. } = e {
                out.extend_from_slice(data);
            }
        }
        out
    }

    /// 录制时长（最后一条事件的时间，微秒）。
    pub fn duration_us(&self) -> u64 {
        self.events.last().map_or(0, Event::t)
    }
}

/// 写入器：构造时写 header，之后每次 [`Writer::write_event`] 写一行。
/// 不会自动 flush；录制器在每条事件后自己 flush，保证进程被杀时文件仍然可读。
pub struct Writer<W: Write> {
    inner: W,
}

impl<W: Write> Writer<W> {
    /// 写入 header 行，返回写入器。
    pub fn new(mut inner: W, header: &Header) -> Result<Self, Error> {
        write_line(&mut inner, header)?;
        Ok(Writer { inner })
    }

    /// 写一条事件。
    pub fn write_event(&mut self, event: &Event) -> Result<(), Error> {
        write_line(&mut self.inner, event)
    }

    /// flush 底层写入器。
    pub fn flush(&mut self) -> Result<(), Error> {
        Ok(self.inner.flush()?)
    }

    /// 取回底层写入器。
    pub fn into_inner(self) -> W {
        self.inner
    }
}

fn write_line<W: Write, T: Serialize>(w: &mut W, value: &T) -> Result<(), Error> {
    serde_json::to_writer(&mut *w, value).map_err(|e| match e.io_error_kind() {
        Some(kind) => Error::Io(io::Error::new(kind, e)),
        None => Error::Json { line: 0, source: e },
    })?;
    w.write_all(b"\n")?;
    Ok(())
}

/// 字节字段的 base64 编解码。
mod b64 {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = <std::borrow::Cow<'de, str>>::deserialize(d)?;
        STANDARD.decode(s.as_bytes()).map_err(de::Error::custom)
    }
}

/// 把 Unix 时间（微秒）格式化为 RFC 3339 UTC 字符串，例如 `2026-10-20T08:00:00.123456Z`。
pub fn format_rfc3339_utc(unix_us: u64) -> String {
    let secs = unix_us / 1_000_000;
    let micros = unix_us % 1_000_000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{micros:06}Z",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    )
}

/// Howard Hinnant 的 civil_from_days 算法：1970-01-01 起的天数转公历年月日。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_header() -> Header {
        Header {
            version: FORMAT_VERSION,
            start: format_rfc3339_utc(1_792_483_200_123_456),
            cmd: vec!["claude".into(), "--debug".into()],
            cols: 120,
            rows: 40,
            term: Some("xterm-256color".into()),
            term_program: Some("Sotty".into()),
            term_program_version: Some("0.1.0".into()),
            host: HostInfo {
                name: Some("ghostty".into()),
                term: Some("xterm-ghostty".into()),
                term_program: Some("ghostty".into()),
                term_program_version: Some("1.3.0".into()),
            },
            recorder: "sotty-rec 0.1.0".into(),
            record_input: true,
            stripped_env: vec!["GHOSTTY_RESOURCES_DIR".into()],
        }
    }

    #[test]
    fn roundtrip() {
        let header = sample_header();
        let events = vec![
            Event::Output {
                t: 0,
                data: b"\x1b]7501;?\x07\x1b[c".to_vec(),
            },
            Event::Query {
                t: 12,
                terminator: Terminator::Bel,
                reply: crate::probe::reply_7501(Terminator::Bel),
            },
            Event::Input {
                t: 30,
                data: vec![0, 255, 0x1b, b'['],
            },
            Event::Resize {
                t: 40,
                cols: 100,
                rows: 30,
            },
            Event::Output {
                t: 50,
                data: Vec::new(),
            },
            Event::Exit {
                t: 60,
                code: Some(3),
                signal: None,
            },
            Event::Exit {
                t: 61,
                code: None,
                signal: Some(9),
            },
        ];
        let mut w = Writer::new(Vec::new(), &header).unwrap();
        for e in &events {
            w.write_event(e).unwrap();
        }
        let bytes = w.into_inner();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert_eq!(text.lines().count(), events.len() + 1);
        assert!(
            text.lines()
                .nth(1)
                .unwrap()
                .starts_with(r#"{"k":"o","t":0,"d":""#)
        );

        let rec = Recording::from_reader(&bytes[..]).unwrap();
        assert_eq!(rec.header, header);
        assert_eq!(rec.events, events);
        assert_eq!(rec.duration_us(), 61);
        assert_eq!(rec.output_bytes(), b"\x1b]7501;?\x07\x1b[c");
    }

    #[test]
    fn reader_tolerates_unknown_fields_and_blank_lines() {
        let text = concat!(
            r#"{"sottyrec":1,"start":"x","cmd":[],"cols":80,"rows":24,"recorder":"r","future":true}"#,
            "\n\n",
            r#"{"t":5,"k":"o","d":"aGk=","extra":1}"#,
            "\n",
        );
        let rec = Recording::from_reader(text.as_bytes()).unwrap();
        assert_eq!(rec.header.host, HostInfo::default());
        assert_eq!(
            rec.events,
            vec![Event::Output {
                t: 5,
                data: b"hi".to_vec()
            }]
        );
    }

    #[test]
    fn reader_errors() {
        assert!(matches!(
            Recording::from_reader(&b""[..]),
            Err(Error::MissingHeader)
        ));
        let v2 = r#"{"sottyrec":2,"start":"x","cmd":[],"cols":80,"rows":24,"recorder":"r"}"#;
        assert!(matches!(
            Recording::from_reader(v2.as_bytes()),
            Err(Error::UnsupportedVersion(2))
        ));
        let bad = concat!(
            r#"{"sottyrec":1,"start":"x","cmd":[],"cols":80,"rows":24,"recorder":"r"}"#,
            "\n",
            r#"{"t":5,"k":"z"}"#
        );
        assert!(matches!(
            Recording::from_reader(bad.as_bytes()),
            Err(Error::Json { line: 2, .. })
        ));
    }

    #[test]
    fn rfc3339() {
        assert_eq!(format_rfc3339_utc(0), "1970-01-01T00:00:00.000000Z");
        // 2000-02-29T12:34:56.000789Z
        assert_eq!(
            format_rfc3339_utc(951_827_696_000_789),
            "2000-02-29T12:34:56.000789Z"
        );
    }
}
