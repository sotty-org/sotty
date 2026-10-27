//! OSC 99 桌面通知：`OSC 99 ; <元数据> ; <载荷> ST`，元数据是 `:` 隔开的 `键=值`。
//!
//! 只做标题、正文、分段（`d`）、base64（`e`）、查询（`p=?`）和不出声（`s=silent`），
//! 其他键只解析不报错（docs/design/term-notify.md §5）：
//! - `i` 只收 `[A-Za-z0-9_+.-]`，最长 64 字节，不合法的整条丢掉：它会原样回显在查询回复里；
//! - `d=0` 表示后面还有：同一个 `i` 的标题、正文各自拼起来，到 `d=1`（缺省）才发出；
//!   没有 `i` 的分段按空 id 处理，同时只挂一条；
//! - `e=1` 的每段单独解码，没凑满一组的位留给同一字段的下一段：分段可能是先切后编码（每段
//!   都带 `=`），也可能是先编码后切（中间的段不带 `=`），两种都对；
//! - 标题、正文各最多 [`MAX_FIELD`] 字节，超了整条丢掉，之后同一个 `i` 的分段照收照丢，到
//!   `d=1` 为止；base64 解不开、解出来不是 UTF-8 的也一样；
//! - 同时挂着的未完成通知最多 [`MAX_PENDING`] 个，超了丢最早的。
//!
//! 载荷类型 `icon`、`buttons` 是同一条通知的一部分：内容不要，`d` 照常算；`close`、`alive`
//! 和不认识的类型整条忽略（规范：不认识的载荷类型要忽略）。

use crate::base64;

/// 标题、正文各自的上限（字节，解码后）。
pub(crate) const MAX_FIELD: usize = 4096;
/// 同时挂着的未完成通知最多几个。
pub(crate) const MAX_PENDING: usize = 8;
/// `i` 的长度上限。
const MAX_ID: usize = 64;

/// `p=?` 回复里 `;` 后面的部分。每一项都是实话：点通知会切到那个 tab（`a=focus`）；只在用户
/// 没看着时弹（`o=unfocused`）；`s` 是规范要求至少报的两个。不报 `c`、`u`、`w`：不支持关闭
/// 回报、紧急程度、自动关闭时间。
const QUERY_CAPS: &str = "a=focus:o=unfocused:p=?,title,body:s=system,silent";

/// 一段 OSC 99 处理完要做的事。只在测试里 derive Debug：通知的文字和查询的 id 是程序写的，
/// 不能打进日志。
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(crate) enum Action {
    Nothing,
    /// 查询的回复（不含 `ESC ]` 和终止符）。
    Reply(String),
    /// 一条完整的通知，文字还没清理。
    Notify {
        title: String,
        body: String,
        silent: bool,
    },
}

#[derive(Default)]
pub(crate) struct Notifications {
    /// 按开始的先后，最早的在前面。
    pending: Vec<Pending>,
}

impl Notifications {
    /// 还没收完的通知有几条（导出时丢掉，见 `crate::handoff`）。
    pub(crate) fn pending_count(&self) -> usize {
        self.pending.len()
    }
}

struct Pending {
    id: String,
    title: Field,
    body: Field,
    silent: bool,
    /// 超长或者解不开：剩下的分段收下来丢掉，到 `d=1` 为止。
    dropped: bool,
}

#[derive(Default)]
struct Field {
    bytes: Vec<u8>,
    decoder: base64::Decoder,
    /// 有过 base64 的段：结束时要检查剩下的位，文字必须是 UTF-8。
    encoded: bool,
}

impl Field {
    /// 追加一段。超长或者解不开返回 None。
    fn push(&mut self, payload: &[u8], encoded: bool) -> Option<()> {
        if encoded {
            self.encoded = true;
            self.decoder.feed(&mut self.bytes, payload)?;
        } else {
            self.bytes.extend_from_slice(payload);
        }
        (self.bytes.len() <= MAX_FIELD).then_some(())
    }

    fn finish(self) -> Option<String> {
        if self.encoded {
            self.decoder.finish()?;
            String::from_utf8(self.bytes).ok()
        } else {
            Some(String::from_utf8_lossy(&self.bytes).into_owned())
        }
    }
}

enum Kind {
    Title,
    Body,
    Query,
    /// `icon`、`buttons`：算这条通知的分段，内容不要。
    Skipped,
}

fn valid_id(id: &str) -> bool {
    id.len() <= MAX_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'.' | b'-'))
}

impl Notifications {
    pub(crate) fn apply(&mut self, meta: &[u8], payload: &[u8]) -> Action {
        let (mut id, mut done, mut encoded, mut kind, mut silent) =
            ("", true, false, Kind::Title, None);
        let Ok(meta) = std::str::from_utf8(meta) else {
            return Action::Nothing;
        };
        // 同一个键出现多次，取最后一个；没有 `=` 的、不认识的键跳过。
        for (key, value) in meta.split(':').filter_map(|kv| kv.split_once('=')) {
            match key {
                "i" => id = value,
                "d" => done = value != "0",
                "e" => encoded = value == "1",
                "p" => {
                    kind = match value {
                        "title" => Kind::Title,
                        "body" => Kind::Body,
                        "?" => Kind::Query,
                        "icon" | "buttons" => Kind::Skipped,
                        _ => return Action::Nothing,
                    }
                }
                "s" => silent = Some(value == "silent"),
                _ => {}
            }
        }
        if !valid_id(id) {
            return Action::Nothing;
        }
        if let Kind::Query = kind {
            let id = if id.is_empty() {
                String::new()
            } else {
                format!("i={id}:")
            };
            return Action::Reply(format!("99;{id}p=?;{QUERY_CAPS}"));
        }

        let at = match self.pending.iter().position(|p| p.id == id) {
            Some(at) => at,
            None => {
                if self.pending.len() == MAX_PENDING {
                    self.pending.remove(0);
                }
                self.pending.push(Pending {
                    id: id.to_owned(),
                    title: Field::default(),
                    body: Field::default(),
                    silent: false,
                    dropped: false,
                });
                self.pending.len() - 1
            }
        };
        let pending = &mut self.pending[at];
        if let Some(silent) = silent {
            pending.silent = silent;
        }
        if !pending.dropped {
            let field = match kind {
                Kind::Title => Some(&mut pending.title),
                Kind::Body => Some(&mut pending.body),
                Kind::Query | Kind::Skipped => None,
            };
            if let Some(field) = field
                && field.push(payload, encoded).is_none()
            {
                // 丢掉的通知只记一个标记，攒下的内容先放掉。
                pending.dropped = true;
                pending.title = Field::default();
                pending.body = Field::default();
            }
        }
        if !done {
            return Action::Nothing;
        }
        let pending = self.pending.remove(at);
        if pending.dropped {
            return Action::Nothing;
        }
        match (pending.title.finish(), pending.body.finish()) {
            (Some(title), Some(body)) => Action::Notify {
                title,
                body,
                silent: pending.silent,
            },
            _ => Action::Nothing,
        }
    }

    /// RIS：挂着的分段都不要了。
    pub(crate) fn clear(&mut self) {
        self.pending.clear();
    }

    /// 挂着的分段占的字节（按容量），见 `Terminal::memory_stats`。
    pub(crate) fn heap_bytes(&self) -> usize {
        self.pending.capacity() * size_of::<Pending>()
            + self
                .pending
                .iter()
                .map(|p| p.id.capacity() + p.title.bytes.capacity() + p.body.bytes.capacity())
                .sum::<usize>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notify(title: &str, body: &str, silent: bool) -> Action {
        Action::Notify {
            title: title.into(),
            body: body.into(),
            silent,
        }
    }

    fn b64(text: &str) -> String {
        base64::encode(text.as_bytes())
    }

    #[test]
    fn a_single_title() {
        let mut n = Notifications::default();
        assert_eq!(n.apply(b"", b"Hello"), notify("Hello", "", false));
        assert_eq!(
            n.apply(b"i=a:p=body", b"only body"),
            notify("", "only body", false)
        );
        assert!(n.pending.is_empty());
    }

    #[test]
    fn chunks_join_until_done() {
        let mut n = Notifications::default();
        assert_eq!(n.apply(b"i=a:d=0", b"Hel"), Action::Nothing);
        assert_eq!(n.apply(b"i=a:d=0:p=body", b"Wor"), Action::Nothing);
        assert_eq!(n.apply(b"i=a:d=0", b"lo"), Action::Nothing);
        assert_eq!(
            n.apply(b"i=a:p=body", b"ld"),
            notify("Hello", "World", false)
        );
        assert!(n.pending.is_empty());
    }

    #[test]
    fn chunks_without_an_id_share_one_slot() {
        let mut n = Notifications::default();
        assert_eq!(n.apply(b"d=0", b"a"), Action::Nothing);
        assert_eq!(n.apply(b"d=0", b"b"), Action::Nothing);
        assert_eq!(n.pending.len(), 1);
        assert_eq!(n.apply(b"", b"c"), notify("abc", "", false));
    }

    #[test]
    fn base64_split_after_encoding() {
        // 先切后编码：每段都带填充。
        let mut n = Notifications::default();
        let (a, b) = (b64("Héllo, "), b64("wörld"));
        assert!(a.ends_with('='), "{a}");
        n.apply(b"i=x:d=0:e=1", a.as_bytes());
        assert_eq!(
            n.apply(b"i=x:e=1", b.as_bytes()),
            notify("Héllo, wörld", "", false)
        );
    }

    #[test]
    fn base64_split_before_encoding() {
        // 先编码后切：中间的段不带填充，长度也不是 4 的倍数；最后一段省掉了 `=`。
        let mut n = Notifications::default();
        let whole = b64("Build finished: 3 tests");
        let whole = whole.trim_end_matches('=');
        let (a, rest) = whole.split_at(5);
        let (b, c) = rest.split_at(7);
        n.apply(b"i=x:d=0:e=1:p=body", a.as_bytes());
        n.apply(b"i=x:d=0:e=1:p=body", b.as_bytes());
        assert_eq!(
            n.apply(b"i=x:e=1:p=body", c.as_bytes()),
            notify("", "Build finished: 3 tests", false)
        );
    }

    #[test]
    fn bad_base64_drops_the_notification() {
        let mut n = Notifications::default();
        assert_eq!(n.apply(b"e=1", b"!!!!"), Action::Nothing, "not base64");
        assert_eq!(
            n.apply(b"e=1", b"Zm9vY"),
            Action::Nothing,
            "a lone character"
        );
        let latin1 = base64::encode(b"caf\xe9");
        assert_eq!(
            n.apply(b"e=1", latin1.as_bytes()),
            Action::Nothing,
            "not UTF-8"
        );
        // 不编码的照常收，不是 UTF-8 的字节换成替换字符。
        assert_eq!(n.apply(b"", b"caf\xe9"), notify("caf\u{fffd}", "", false));
    }

    #[test]
    fn a_bad_id_drops_the_whole_sequence() {
        let mut n = Notifications::default();
        for meta in ["i=a b", "i=a;b", "i=é", &format!("i={}", "a".repeat(65))] {
            assert_eq!(n.apply(meta.as_bytes(), b"x"), Action::Nothing, "{meta}");
            assert_eq!(
                n.apply(format!("{meta}:p=?").as_bytes(), b""),
                Action::Nothing,
                "{meta}"
            );
        }
        assert!(n.pending.is_empty());
        let id = "aZ09_+.-".repeat(8);
        assert_eq!(
            n.apply(format!("i={id}").as_bytes(), b"x"),
            notify("x", "", false)
        );
    }

    #[test]
    fn unknown_payloads_and_keys() {
        let mut n = Notifications::default();
        for p in ["close", "alive", "nonsense"] {
            assert_eq!(n.apply(format!("p={p}").as_bytes(), b"x"), Action::Nothing);
        }
        assert!(n.pending.is_empty(), "ignored sequences start nothing");
        // 不认识的键、没有 `=` 的项跳过；a、o、u、w 等只解析。
        assert_eq!(
            n.apply(b"zz=1:junk:a=report:o=always:u=2:w=10:i=a", b"x"),
            notify("x", "", false)
        );
        // icon、buttons 的内容不要，但这一段的 d 照算。
        n.apply(b"i=b:d=0", b"Title");
        n.apply(b"i=b:d=0:p=icon", b"bytes");
        assert_eq!(n.apply(b"i=b:p=buttons", b"OK"), notify("Title", "", false));
    }

    #[test]
    fn too_long_drops_every_chunk_until_done() {
        let mut n = Notifications::default();
        let half = "x".repeat(MAX_FIELD / 2 + 1);
        n.apply(b"i=a:d=0", half.as_bytes());
        n.apply(b"i=a:d=0", half.as_bytes());
        assert_eq!(n.pending[0].title.bytes.capacity(), 0, "freed");
        n.apply(b"i=a:d=0:p=body", b"more");
        n.apply(b"i=a:d=0", b"more");
        let p = &n.pending[0];
        assert_eq!(
            (p.title.bytes.capacity(), p.body.bytes.capacity()),
            (0, 0),
            "later chunks are not kept"
        );
        assert_eq!(n.apply(b"i=a", b"end"), Action::Nothing);
        assert!(n.pending.is_empty());
        // 到上限正好的收。
        let full = "y".repeat(MAX_FIELD);
        assert_eq!(n.apply(b"i=a", full.as_bytes()), notify(&full, "", false));

        // base64 段按解出来的字节算：两段各解出一半多一点，第二段就超了。
        let half = b64(&"z".repeat(MAX_FIELD / 2 + 1));
        n.apply(b"i=e:d=0:e=1:p=body", half.as_bytes());
        n.apply(b"i=e:d=0:e=1:p=body", half.as_bytes());
        assert_eq!(n.pending[0].body.bytes.capacity(), 0, "freed");
        assert_eq!(n.apply(b"i=e:e=1:p=body", half.as_bytes()), Action::Nothing);
        assert!(n.pending.is_empty());
        let full = "w".repeat(MAX_FIELD);
        assert_eq!(
            n.apply(b"i=e:e=1:p=body", b64(&full).as_bytes()),
            notify("", &full, false)
        );
    }

    #[test]
    fn the_oldest_pending_goes_first() {
        let mut n = Notifications::default();
        for i in 0..=MAX_PENDING {
            n.apply(format!("i={i}:d=0").as_bytes(), b"t");
        }
        assert_eq!(n.pending.len(), MAX_PENDING);
        assert_eq!(n.apply(b"i=1", b"x"), notify("tx", "", false));
        assert_eq!(
            n.apply(b"i=0", b"x"),
            notify("x", "", false),
            "0 was dropped"
        );
        n.clear();
        assert!(n.pending.is_empty());
    }

    #[test]
    fn silent_comes_from_s() {
        let mut n = Notifications::default();
        assert_eq!(n.apply(b"s=silent", b"a"), notify("a", "", true));
        assert_eq!(n.apply(b"s=system", b"a"), notify("a", "", false));
        assert_eq!(n.apply(b"s=x", b"a"), notify("a", "", false));
        // 分段里任何一段带的都算，后来的覆盖前面的。
        n.apply(b"i=a:d=0:s=silent", b"a");
        assert_eq!(n.apply(b"i=a", b"b"), notify("ab", "", true));
        n.apply(b"i=a:d=0:s=silent", b"a");
        assert_eq!(n.apply(b"i=a:s=system", b"b"), notify("ab", "", false));
    }

    #[test]
    fn query_echoes_the_id() {
        let mut n = Notifications::default();
        let caps = "p=?;a=focus:o=unfocused:p=?,title,body:s=system,silent";
        assert_eq!(
            n.apply(b"i=q1:p=?", b""),
            Action::Reply(format!("99;i=q1:{caps}"))
        );
        assert_eq!(n.apply(b"p=?", b""), Action::Reply(format!("99;{caps}")));
        // 查询不碰挂着的分段。
        n.apply(b"i=a:d=0", b"x");
        n.apply(b"i=a:p=?:d=0", b"");
        assert_eq!(n.apply(b"i=a", b"y"), notify("xy", "", false));
    }
}
