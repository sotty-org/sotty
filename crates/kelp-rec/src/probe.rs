//! `OSC 7501;?` 特性查询的流式识别。
//!
//! 查询形如 `ESC ] 7501 ; ? ST`，ST 是 BEL（0x07）或 `ESC \`。
//! [`QueryFilter`] 把 PTY 输出逐块喂进来，产出两样东西：
//! - 要转发给宿主的字节（查询本身被去掉，避免宿主也应答一次）；
//! - 这一块里完整识别到的查询（带终止符类型）。
//!
//! 查询可能被切在两次 read 之间，过滤器会把"可能是查询开头"的字节暂存到下一块再决定。
//! 只识别 7-bit 形式；8-bit C1（0x9D/0x9C）不处理，UTF-8 环境下不会出现。

use serde::{Deserialize, Serialize};

/// 查询前缀 `ESC ] 7501 ; ?`。
pub const QUERY_PREFIX: &[u8] = b"\x1b]7501;?";

/// 应答正文（不含终止符），规范 rev 0.4 要求的格式。
pub const REPLY_BODY: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth";

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;

/// OSC 终止符的两种形式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Terminator {
    /// BEL，0x07。
    #[serde(rename = "bel")]
    Bel,
    /// ST 的 7-bit 形式 `ESC \`。
    #[serde(rename = "st")]
    St,
}

impl Terminator {
    /// 终止符字节。
    pub fn bytes(self) -> &'static [u8] {
        match self {
            Terminator::Bel => b"\x07",
            Terminator::St => b"\x1b\\",
        }
    }
}

/// 生成 `OSC 7501;?` 的应答，终止符与查询一致。
pub fn reply_7501(terminator: Terminator) -> Vec<u8> {
    let mut v = REPLY_BODY.to_vec();
    v.extend_from_slice(terminator.bytes());
    v
}

/// 从输出流中摘掉 `OSC 7501;?` 查询的流式过滤器。
///
/// `held` 里存的是已匹配的前缀：长度 0..=8 表示匹配了 `QUERY_PREFIX` 的前 n 个字节，
/// 长度 9 表示完整前缀后又来了一个 ESC，正在等 `\`。
#[derive(Debug, Default)]
pub struct QueryFilter {
    held: Vec<u8>,
}

impl QueryFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// 处理一块输出。可转发的字节追加到 `forward`，返回本块中识别到的查询。
    ///
    /// 末尾若是一个可能的查询开头（比如单独一个 ESC），这些字节会暂存，
    /// 等下一次 `feed` 或 [`QueryFilter::finish`] 再输出。
    pub fn feed(&mut self, input: &[u8], forward: &mut Vec<u8>) -> Vec<Terminator> {
        let mut found = Vec::new();
        let mut i = 0;
        while i < input.len() {
            // 快速路径：不在匹配中时，直接拷贝到下一个 ESC 为止。
            if self.held.is_empty() {
                match input[i..].iter().position(|&b| b == ESC) {
                    Some(p) => {
                        forward.extend_from_slice(&input[i..i + p]);
                        i += p;
                    }
                    None => {
                        forward.extend_from_slice(&input[i..]);
                        break;
                    }
                }
            }
            let b = input[i];
            if self.step(b, forward, &mut found) {
                i += 1;
            }
        }
        found
    }

    /// 流结束时调用：把暂存的字节原样输出。
    pub fn finish(&mut self, forward: &mut Vec<u8>) {
        forward.append(&mut self.held);
    }

    /// 当前是否暂存着字节（测试和调试用）。
    pub fn is_holding(&self) -> bool {
        !self.held.is_empty()
    }

    /// 处理一个字节。返回 true 表示该字节已消费；false 表示状态已回退，需要用同一个字节重试。
    fn step(&mut self, b: u8, forward: &mut Vec<u8>, found: &mut Vec<Terminator>) -> bool {
        let n = self.held.len();
        if n < QUERY_PREFIX.len() {
            if b == QUERY_PREFIX[n] {
                self.held.push(b);
                return true;
            }
            if n == 0 {
                forward.push(b);
                return true;
            }
            // 前缀里只有第 0 个字节是 ESC，所以全部吐出后从头重试当前字节即可。
            forward.append(&mut self.held);
            return false;
        }
        if n == QUERY_PREFIX.len() {
            match b {
                BEL => {
                    self.held.clear();
                    found.push(Terminator::Bel);
                    true
                }
                ESC => {
                    self.held.push(b);
                    true
                }
                _ => {
                    forward.append(&mut self.held);
                    false
                }
            }
        } else {
            // 已有 `ESC]7501;?ESC`，等 `\`。
            if b == b'\\' {
                self.held.clear();
                found.push(Terminator::St);
                return true;
            }
            // 不是 ST：前缀原样输出，末尾那个 ESC 可能是新序列的开头，留在 held 里重试。
            forward.extend_from_slice(QUERY_PREFIX);
            self.held.clear();
            self.held.push(ESC);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 把 input 在所有可能的位置切成两块（以及逐字节切开），结果必须和整块喂入一致。
    fn check_all_splits(input: &[u8], want_forward: &[u8], want_found: &[Terminator]) {
        let run = |chunks: &[&[u8]]| {
            let mut f = QueryFilter::new();
            let mut fwd = Vec::new();
            let mut found = Vec::new();
            for c in chunks {
                found.extend(f.feed(c, &mut fwd));
            }
            f.finish(&mut fwd);
            (fwd, found)
        };
        let whole = run(&[input]);
        assert_eq!(whole.0, want_forward, "整块：转发内容不对");
        assert_eq!(whole.1, want_found, "整块：识别结果不对");
        for cut in 0..=input.len() {
            let (a, b) = input.split_at(cut);
            assert_eq!(run(&[a, b]), whole, "在 {cut} 处切开结果不同");
        }
        let bytes: Vec<&[u8]> = input.chunks(1).collect();
        assert_eq!(run(&bytes), whole, "逐字节喂入结果不同");
    }

    #[test]
    fn bel_query_across_every_boundary() {
        check_all_splits(b"ab\x1b]7501;?\x07cd", b"abcd", &[Terminator::Bel]);
    }

    #[test]
    fn st_query_across_every_boundary() {
        check_all_splits(b"ab\x1b]7501;?\x1b\\cd", b"abcd", &[Terminator::St]);
    }

    #[test]
    fn query_followed_by_da1_keeps_da1() {
        check_all_splits(
            b"\x1b]7501;?\x1b\\\x1b[c\x1b]7501;?\x07",
            b"\x1b[c",
            &[Terminator::St, Terminator::Bel],
        );
    }

    #[test]
    fn reports_and_other_osc_pass_through() {
        let s: &[u8] =
            b"\x1b]7501;state=working:app=claude\x07\x1b]7;file:///tmp\x1b\\\x1b]7501;?x\x07";
        check_all_splits(s, s, &[]);
    }

    #[test]
    fn query_prefix_then_new_escape_sequence() {
        // `ESC]7501;?` 后面跟的 ESC 不是 ST 的一部分，而是新序列开头。
        let s: &[u8] = b"\x1b]7501;?\x1b[1m";
        check_all_splits(s, s, &[]);
        // 前缀中途被新的 ESC 打断，新的那个恰好是完整查询。
        check_all_splits(b"\x1b]75\x1b]7501;?\x07", b"\x1b]75", &[Terminator::Bel]);
        check_all_splits(
            b"\x1b]7501;?\x1b\x1b]7501;?\x1b\\",
            b"\x1b]7501;?\x1b",
            &[Terminator::St],
        );
    }

    #[test]
    fn holds_trailing_partial_prefix_until_next_chunk() {
        let mut f = QueryFilter::new();
        let mut fwd = Vec::new();
        assert!(f.feed(b"hello\x1b]750", &mut fwd).is_empty());
        assert_eq!(fwd, b"hello");
        assert!(f.is_holding());
        assert_eq!(f.feed(b"1;?\x07", &mut fwd), vec![Terminator::Bel]);
        assert_eq!(fwd, b"hello");
        assert!(!f.is_holding());
    }

    #[test]
    fn reply_format() {
        assert_eq!(
            reply_7501(Terminator::Bel),
            b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x07"
        );
        assert!(reply_7501(Terminator::St).ends_with(b"auth\x1b\\"));
    }
}
