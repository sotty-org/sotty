//! 解析器补丁 P-5 的回归测试：输入在任意一个字节处被切成两次 `advance`（PTY 读的块边界可以落在任何
//! 地方），解析出的动作必须和整段一次喂入时完全一样。

use sotty_vt::parser::{Params, Parser, Perform};

/// 把每个回调记成一行文字。`print` 和 `print_str` 都拆成逐个字符记，因为切块会改变一段文字被分成
/// 几次 `print_str`，但不该改变打印了哪些字符。
#[derive(Default)]
struct Log(Vec<String>);

impl Perform for Log {
    fn print(&mut self, c: char) {
        self.0.push(format!("print {c:?}"));
    }
    fn print_str(&mut self, s: &str) {
        for c in s.chars() {
            self.print(c);
        }
    }
    fn execute(&mut self, b: u8) {
        self.0.push(format!("execute {b:#x}"));
    }
    fn hook(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        let p: Vec<&[u16]> = params.iter().collect();
        self.0
            .push(format!("hook {p:?} {intermediates:?} {ignore} {action:?}"));
    }
    fn put(&mut self, b: u8) {
        self.0.push(format!("put {b:#x}"));
    }
    fn unhook(&mut self) {
        self.0.push("unhook".into());
    }
    fn apc_start(&mut self) {
        self.0.push("apc_start".into());
    }
    fn apc_put(&mut self, b: u8) {
        self.0.push(format!("apc_put {b:#x}"));
    }
    fn apc_end(&mut self) {
        self.0.push("apc_end".into());
    }
    fn osc_dispatch(&mut self, params: &[&[u8]], bell: bool) {
        self.0.push(format!("osc {params:?} {bell}"));
    }
    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        let p: Vec<&[u16]> = params.iter().collect();
        self.0
            .push(format!("csi {p:?} {intermediates:?} {ignore} {action:?}"));
    }
    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, b: u8) {
        self.0
            .push(format!("esc {intermediates:?} {ignore} {b:#x}"));
    }
}

fn parse(chunks: &[&[u8]]) -> Vec<String> {
    let mut parser = Parser::new();
    let mut log = Log::default();
    for chunk in chunks {
        parser.advance(&mut log, chunk);
    }
    log.0
}

fn corpus() -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = [
        // 实测会丢字的三个例子：2 字节字符在第一个字节后被切开，后面跟一个 ASCII 和另一个多字节字符。
        "я,мир",
        "é[中",
        "café 中文",
        // 3 字节、4 字节字符和混排。
        "中文字符",
        "😀🎉👍🏽",
        "a中b😀cé d",
        "日本語,テキスト",
        "Привет, мир",
        // 切在 ESC 序列中间：SGR、OSC 标题、OSC 8 超链接、DCS、APC 里夹着多字节字符。
        "\x1b[31m红色\x1b[0m\x1b]0;标题 é\x07正文\x1b]8;;http://例子.cn/é\x1b\\链接\x1b]8;;\x1b\\",
        "\x1bP1$r0m\x1b\\é\x1b_Gi=1;AAAA\x1b\\中",
        "\x1b[38;2;10;20;30mé\x1b[48:5:3m中\x1b[m",
    ]
    .iter()
    .map(|s| s.as_bytes().to_vec())
    .collect();
    // UTF-8 编码的全部 C1 控制字符（c2 80 到 c2 9f），夹在文字中间。
    let mut c1 = Vec::new();
    for b in 0x80..=0x9fu8 {
        c1.extend_from_slice("é".as_bytes());
        c1.extend_from_slice(&[0xc2, b]);
        c1.push(b'x');
    }
    out.push(c1);
    // 非法字节和被截断的序列也不能因为切块而结果不同（fuzz 找到的输入）。
    out.push(vec![
        0x00, 0x50, 0xff, 0xff, 0x50, 0xe5, 0xd4, 0xa4, 0x5b, 0xcd, 0xcf, 0xe5, 0xd1, 0x0b,
    ]);
    out.push(vec![
        0x1b, 0x64, 0xff, 0x2a, 0xe5, 0xe5, 0xa5, 0x2a, 0xe5, 0x1b, 0x64, 0xff, 0x2a, 0xe5, 0x95,
        0x95, 0x95,
    ]);
    out
}

#[test]
fn splitting_at_any_byte_does_not_change_the_result() {
    for input in corpus() {
        let whole = parse(&[&input]);
        for cut in 1..input.len() {
            let (a, b) = input.split_at(cut);
            assert_eq!(
                parse(&[a, b]),
                whole,
                "输入 {:?} 在第 {cut} 个字节处切开",
                String::from_utf8_lossy(&input)
            );
        }
    }
}

/// 切成三段（两个切点）也一样：一个 4 字节字符可以被切成三块。
#[test]
fn splitting_twice_does_not_change_the_result() {
    for input in corpus() {
        let whole = parse(&[&input]);
        for i in 1..input.len() {
            for j in i + 1..input.len() {
                assert_eq!(
                    parse(&[&input[..i], &input[i..j], &input[j..]]),
                    whole,
                    "输入 {:?} 在第 {i}、{j} 个字节处切开",
                    String::from_utf8_lossy(&input)
                );
            }
        }
    }
}
