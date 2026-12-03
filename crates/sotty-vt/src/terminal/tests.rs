//! 内核自己的单元测试：应答和事件。屏幕内容的正确性由 sotty-vt-difftest 对照 libghostty 验证。

use std::time::{Duration, Instant};

use sotty_core::{
    CursorShape, GridSize, Identity, Palette, RenderSnapshot, TermConfig, TermEvent, TerminalCore,
    ViewPoint,
};

use super::Terminal;

fn term() -> Terminal {
    Terminal::new(config())
}

pub(super) fn config() -> TermConfig {
    TermConfig {
        size: GridSize {
            cols: 20,
            rows: 5,
            cell_width_px: 9,
            cell_height_px: 18,
        },
        scrollback_bytes: 1 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_millis(100),
    }
}

fn replies(t: &mut Terminal, input: &str) -> String {
    t.advance(input.as_bytes(), Instant::now());
    let mut out = Vec::new();
    t.take_replies(&mut out);
    String::from_utf8(out).unwrap()
}

#[test]
fn device_attributes_and_version() {
    let mut t = term();
    assert_eq!(replies(&mut t, "\x1b[c"), "\x1b[?62;22;52c");
    // DECID 和 DA1 一样答。
    assert_eq!(replies(&mut t, "\x1bZ"), "\x1b[?62;22;52c");
    assert_eq!(replies(&mut t, "\x1b[>c"), "\x1b[>1;10;0c");
    assert_eq!(replies(&mut t, "\x1b[>q"), "\x1bP>|Sotty 0.1.0\x1b\\");
}

#[test]
fn cursor_position_report() {
    let mut t = term();
    assert_eq!(replies(&mut t, "\x1b[3;7H\x1b[6n"), "\x1b[3;7R");
    assert_eq!(replies(&mut t, "\x1b[?6n"), "\x1b[?3;7R");
    // DECOM：行号相对滚动区。
    assert_eq!(
        replies(&mut t, "\x1b[2;4r\x1b[?6h\x1b[2;1H\x1b[6n"),
        "\x1b[2;1R"
    );
    assert_eq!(replies(&mut t, "\x1b[5n"), "\x1b[0n");
}

/// DECOM 下 HPA、HPR、VPA、VPR 的行列号相对边距，移列不动行、移行不动列（xterm 的 CursorSet 加
/// CursorRow、CursorCol；libghostty 不一样，差异清单 origin-relative-moves）。CPR 也相对边距。
#[test]
fn origin_relative_moves_follow_xterm() {
    let mut t = term();
    replies(&mut t, "\x1b[2;4r\x1b[?69h\x1b[5;15s\x1b[?6h");
    for (input, cpr) in [
        ("\x1b[4G", "\x1b[1;4R"),
        ("\x1b[2a", "\x1b[1;6R"),
        ("\x1b[2d", "\x1b[2;6R"),
        ("\x1b[e", "\x1b[3;6R"),
        ("\x1b[9e", "\x1b[3;6R"),
        ("\x1b[30`", "\x1b[3;11R"),
        ("\x1b[d", "\x1b[1;11R"),
    ] {
        assert_eq!(
            replies(&mut t, &format!("{input}\x1b[6n")),
            cpr,
            "{input:?}"
        );
    }
    let c = t.st.screen().cursor;
    assert_eq!((c.x, c.y), (14, 1), "绝对位置");
}

#[test]
fn decrqm() {
    let mut t = term();
    assert_eq!(replies(&mut t, "\x1b[?2026$p"), "\x1b[?2026;2$y");
    assert_eq!(
        replies(&mut t, "\x1b[?2026h\x1b[?2026$p\x1b[?2026l"),
        "\x1b[?2026;1$y"
    );
    assert_eq!(replies(&mut t, "\x1b[?1016$p"), "\x1b[?1016;2$y");
    assert_eq!(
        replies(&mut t, "\x1b[?2031h\x1b[?2031$p\x1b[?2031l"),
        "\x1b[?2031;1$y"
    );
    assert_eq!(replies(&mut t, "\x1b[?7$p"), "\x1b[?7;1$y");
    assert_eq!(
        replies(&mut t, "\x1b[?1049h\x1b[?1049$p\x1b[?1049l"),
        "\x1b[?1049;1$y"
    );
    // 左右边距照开关报。
    assert_eq!(replies(&mut t, "\x1b[?69$p"), "\x1b[?69;2$y");
    assert_eq!(
        replies(&mut t, "\x1b[?69h\x1b[?69$p\x1b[?69l"),
        "\x1b[?69;1$y"
    );
    assert_eq!(replies(&mut t, "\x1b[?9999$p"), "\x1b[?9999;0$y");
    assert_eq!(replies(&mut t, "\x1b[4$p"), "\x1b[4;2$y");
    // 永远不实现的 ECMA-48 模式和 DECECM 报永久重置；同号的另一类模式不受影响。
    assert_eq!(replies(&mut t, "\x1b[1$p"), "\x1b[1;4$y");
    assert_eq!(replies(&mut t, "\x1b[19$p"), "\x1b[19;4$y");
    assert_eq!(replies(&mut t, "\x1b[?117$p"), "\x1b[?117;4$y");
    assert_eq!(replies(&mut t, "\x1b[?1$p"), "\x1b[?1;2$y");
    assert_eq!(replies(&mut t, "\x1b[117$p"), "\x1b[117;0$y");
    assert_eq!(replies(&mut t, "\x1b[9$p"), "\x1b[9;0$y");
}

/// 1007 默认开，和 libghostty 一样；DECSTR 不复位，RIS 复位。1036 不认识（宿主决定 Option 键发不发
/// ESC，内核不看它）。
#[test]
fn alternate_scroll_defaults_on() {
    let mut t = term();
    assert!(t.modes().alternate_scroll);
    assert_eq!(replies(&mut t, "\x1b[?1007$p"), "\x1b[?1007;1$y");
    assert_eq!(
        replies(&mut t, "\x1b[?1007l\x1b[!p\x1b[?1007$p"),
        "\x1b[?1007;2$y",
        "DECSTR 之后不变"
    );
    assert!(!t.modes().alternate_scroll);
    assert_eq!(
        replies(&mut t, "\x1bc\x1b[?1007$p"),
        "\x1b[?1007;1$y",
        "RIS"
    );
    assert_eq!(replies(&mut t, "\x1b[?1036h\x1b[?1036$p"), "\x1b[?1036;0$y");
}

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02X}")).collect()
}

/// XTGETTCAP：每个认识的名字单独一条应答，名字照请求的大写十六进制回；不认识的、格式错的跳过。
#[test]
fn xtgettcap() {
    let mut t = term();
    let q = |names: &[&str]| {
        let names: Vec<_> = names.iter().map(|n| hex(n)).collect();
        format!("\x1bP+q{}\x1b\\", names.join(";"))
    };
    let ok = |name: &str, value: &str| format!("\x1bP1+r{}={}\x1b\\", hex(name), hex(value));
    assert_eq!(replies(&mut t, &q(&["TN"])), ok("TN", "xterm-256color"));
    assert_eq!(
        replies(&mut t, &q(&["Co", "WHO", "colors"])),
        ok("Co", "256") + &ok("colors", "256")
    );
    // 布尔能力不带 `=`。
    assert_eq!(
        replies(&mut t, &q(&["Tc", "RGB"])),
        format!("\x1bP1+r{}\x1b\\\x1bP1+r{}\x1b\\", hex("Tc"), hex("RGB"))
    );
    assert_eq!(
        replies(&mut t, &q(&["Ms"])),
        ok("Ms", "\\E]52;%p1%s;%p2%s\\007")
    );
    // 小写十六进制也认，回的是大写。
    assert_eq!(
        replies(&mut t, "\x1bP+q544e\x1b\\"),
        ok("TN", "xterm-256color")
    );
    assert_eq!(replies(&mut t, &q(&["Enmg"])), ok("Enmg", "\\E[?69h"));
    assert_eq!(
        replies(&mut t, &q(&["Cmg"])),
        ok("Cmg", "\\E[%i%p1%d;%p2%ds")
    );
    // 故意不答的，和格式错的。
    for bad in ["kbs", "Se", "Ss", "tn"] {
        assert_eq!(replies(&mut t, &q(&[bad])), "", "{bad}");
    }
    for bad in ["", "544", "54GE", ";", "5;4E"] {
        assert_eq!(
            replies(&mut t, &format!("\x1bP+q{bad}\x1b\\")),
            "",
            "{bad:?}"
        );
    }
    // 名单里的每一项都答。
    for (name, _) in super::tcap::CAPS {
        assert!(
            replies(&mut t, &q(&[name])).starts_with(&format!("\x1bP1+r{}", hex(name))),
            "{name}"
        );
    }
    // 参数超过上限的整条丢掉（parser 标了 ignore）。
    assert_eq!(
        replies(
            &mut t,
            &format!("\x1bP{}+q{}\x1b\\", "1;".repeat(40), hex("TN"))
        ),
        ""
    );
    // 被 CAN 打断也照样答（和 libghostty 一样，unhook 就应答）。
    assert_eq!(
        replies(&mut t, &format!("\x1bP+q{}\x18", hex("TN"))),
        ok("TN", "xterm-256color")
    );
}

/// 超过 1 MiB 的 XTGETTCAP 整条丢掉，正好 1 MiB 的照常答。
#[test]
fn xtgettcap_over_the_limit_is_dropped() {
    let mut t = term();
    let long = format!("\x1bP+q{}{}\x1b\\", hex("TN"), ";".repeat((1 << 20) - 3));
    assert_eq!(replies(&mut t, &long), "");
    let just = format!("\x1bP+q{}{}\x1b\\", hex("TN"), ";".repeat((1 << 20) - 4));
    assert_eq!(
        replies(&mut t, &just),
        format!("\x1bP1+r{}={}\x1b\\", hex("TN"), hex("xterm-256color"))
    );
}

/// 同一条请求里重复的名字只答一次：1 MiB 的请求塞满同一个名字，应答还是一条；整张表各问两遍，
/// 应答和各问一遍一样，不超过 1.4 KB。
#[test]
fn xtgettcap_answers_each_name_once_per_request() {
    let mut t = term();
    let one = replies(&mut t, &format!("\x1bP+q{}\x1b\\", hex("Setulc")));
    let name = format!("{};", hex("Setulc"));
    let many = name.repeat(((1 << 20) - 1) / name.len());
    assert_eq!(replies(&mut t, &format!("\x1bP+q{many}\x1b\\")), one);

    let names: Vec<_> = super::tcap::CAPS.iter().map(|(n, _)| hex(n)).collect();
    let all = replies(&mut t, &format!("\x1bP+q{}\x1b\\", names.join(";")));
    let twice = format!("{0};{0}", names.join(";"));
    assert_eq!(replies(&mut t, &format!("\x1bP+q{twice}\x1b\\")), all);
    assert!(all.len() < 1400, "{}", all.len());
    // 下一条请求重新算。
    assert_eq!(
        replies(&mut t, &format!("\x1bP+q{}\x1b\\", hex("Setulc"))),
        one
    );
}

/// `tparm` 的参数。
#[derive(Clone)]
enum Param {
    Int(i64),
    Str(&'static str),
}

/// 只实现能力表里用到的 tparm：`%p` `%d` `%s` `%{n}` `%i` 算术、`%? %t %e %;`。转义只认 `\E`
/// 和三位八进制。
fn tparm(src: &str, params: &[Param]) -> Vec<u8> {
    use Param::{Int, Str};
    let mut b = Vec::new();
    let s = src.as_bytes();
    let mut i = 0;
    while i < s.len() {
        match (s[i], s.get(i + 1)) {
            (b'\\', Some(b'E')) => {
                b.push(0x1b);
                i += 2;
            }
            (b'\\', Some(b'0'..=b'7')) => {
                b.push(u8::from_str_radix(&src[i + 1..i + 4], 8).unwrap());
                i += 4;
            }
            (c, _) => {
                b.push(c);
                i += 1;
            }
        }
    }
    // 跳到同一层的 `%e`（`to_else`）或 `%;`。
    let skip = |mut i: usize, to_else: bool| {
        let mut depth = 0;
        while i + 1 < b.len() {
            if b[i] != b'%' {
                i += 1;
                continue;
            }
            i += 2;
            match b[i - 1] {
                b'?' => depth += 1,
                b';' if depth == 0 => return i,
                b';' => depth -= 1,
                b'e' if depth == 0 && to_else => return i,
                _ => {}
            }
        }
        i
    };
    let mut params = params.to_vec();
    let mut stack = Vec::new();
    let int = |p: Option<Param>| match p {
        Some(Int(v)) => v,
        _ => panic!("要整数"),
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'%' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        let c = b[i + 1];
        i += 2;
        match c {
            b'p' => {
                stack.push(params[(b[i] - b'1') as usize].clone());
                i += 1;
            }
            b'd' => out.extend(int(stack.pop()).to_string().bytes()),
            b's' => match stack.pop() {
                Some(Str(s)) => out.extend(s.bytes()),
                _ => panic!("要字符串"),
            },
            b'{' => {
                let end = i + b[i..].iter().position(|&x| x == b'}').unwrap();
                let n = std::str::from_utf8(&b[i..end]).unwrap().parse().unwrap();
                stack.push(Int(n));
                i = end + 1;
            }
            b'/' | b'&' | b'-' | b'+' => {
                let (y, x) = (int(stack.pop()), int(stack.pop()));
                stack.push(Int(match c {
                    b'/' => x / y,
                    b'&' => x & y,
                    b'-' => x - y,
                    _ => x + y,
                }));
            }
            b'i' => {
                for p in params.iter_mut().take(2) {
                    if let Int(v) = p {
                        *v += 1;
                    }
                }
            }
            b'?' | b';' => {}
            b't' if int(stack.pop()) == 0 => i = skip(i, true),
            b't' => {}
            b'e' => i = skip(i, false),
            _ => panic!("不支持 %{}", c as char),
        }
    }
    out
}

/// 能力表的值展开以后喂回 sotty-vt，效果和能力的含义一致；应答解回来和表一致。
#[test]
fn xtgettcap_values_work_when_fed_back() {
    use Param::{Int, Str};
    use sotty_core::{ClipboardKind, ColorKind};
    let unhex = |h: &str| -> String {
        (0..h.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap() as char)
            .collect()
    };
    let mut t = term();
    for (name, value) in super::tcap::CAPS {
        let r = replies(&mut t, &format!("\x1bP+q{}\x1b\\", hex(name)));
        let body = r
            .strip_prefix("\x1bP1+r")
            .unwrap()
            .strip_suffix("\x1b\\")
            .unwrap();
        let (k, v) = match body.split_once('=') {
            Some((k, v)) => (k, Some(unhex(v))),
            None => (body, None),
        };
        assert_eq!(unhex(k), *name);
        assert_eq!(v.as_deref(), *value, "{name}");
    }
    let cap = |name: &str| {
        let (_, v) = super::tcap::CAPS.iter().find(|(n, _)| *n == name).unwrap();
        v.unwrap()
    };
    let feed = |t: &mut Terminal, b: &[u8]| t.advance(b, Instant::now());

    feed(&mut t, &tparm(cap("setrgbf"), &[Int(10), Int(20), Int(30)]));
    feed(&mut t, &tparm(cap("setrgbb"), &[Int(1), Int(2), Int(255)]));
    let pen = &t.st.screen().cursor.pen;
    assert!(matches!(pen.fg.kind(), ColorKind::Rgb(c) if (c.r, c.g, c.b) == (10, 20, 30)));
    assert!(matches!(pen.bg.kind(), ColorKind::Rgb(c) if (c.r, c.g, c.b) == (1, 2, 255)));

    for n in 0..=5 {
        feed(&mut t, b"\x1b[0m");
        feed(&mut t, &tparm(cap("Smulx"), &[Int(n)]));
        assert_eq!(t.st.screen().cursor.pen.flags.underline() as i64, n);
    }

    feed(&mut t, &tparm(cap("Setulc"), &[Int(0x0a141e)]));
    let ul = t.st.screen().cursor.pen.underline_color.kind();
    assert!(matches!(ul, ColorKind::Rgb(c) if (c.r, c.g, c.b) == (10, 20, 30)));

    feed(&mut t, &tparm(cap("Sync"), &[Int(1)]));
    assert_eq!(replies(&mut t, "\x1b[?2026$p"), "\x1b[?2026;1$y");
    feed(&mut t, &tparm(cap("Sync"), &[Int(2)]));
    assert_eq!(replies(&mut t, "\x1b[?2026$p"), "\x1b[?2026;2$y");

    // hpa 的参数从 0 数。
    feed(&mut t, b"\x1b[3;1H");
    feed(&mut t, &tparm(cap("hpa"), &[Int(4)]));
    assert_eq!(replies(&mut t, "\x1b[6n"), "\x1b[3;5R");

    let mut t = term();
    feed(&mut t, b"A\r\nB\r\nC");
    feed(&mut t, &tparm(cap("indn"), &[Int(2)]));
    assert_eq!(row0_texts(&mut t), ["C"]);

    let s = tparm(cap("Ms"), &[Str("c"), Str("aGk=")]);
    assert_eq!(
        events(&mut term(), &s),
        [TermEvent::ClipboardStore {
            kind: ClipboardKind::Clipboard,
            data: b"hi".to_vec(),
        }]
    );
}

/// DECRQSS。SGR 的写法由 sotty-vt-difftest 对照 libghostty；这里核对其余几项和不认识的。
#[test]
fn decrqss() {
    let mut t = term();
    let q = |s: &str| format!("\x1bP$q{s}\x1b\\");
    let ok = |s: &str| format!("\x1bP1$r{s}\x1b\\");
    assert_eq!(replies(&mut t, &q("m")), ok("0m"));
    assert_eq!(
        replies(&mut t, &format!("\x1b[1;4:3;38;5;200m{}", q("m"))),
        ok("0;1;4:3;38:5:200m")
    );
    assert_eq!(replies(&mut t, &q("r")), ok("1;5r"));
    assert_eq!(replies(&mut t, &format!("\x1b[2;4r{}", q("r"))), ok("2;4r"));
    assert_eq!(replies(&mut t, &q("s")), "\x1bP0$r\x1b\\");
    assert_eq!(
        replies(&mut t, &format!("\x1b[?69h{}", q("s"))),
        ok("1;20s")
    );
    assert_eq!(replies(&mut t, &q(" q")), ok("2 q"));
    set_default_shape(&mut t, CursorShape::Bar);
    assert_eq!(replies(&mut t, &q(" q")), ok("6 q"));
    assert_eq!(replies(&mut t, &format!("\x1b[3 q{}", q(" q"))), ok("3 q"));
    for bad in ["", "x", "q", "mm"] {
        assert_eq!(replies(&mut t, &q(bad)), "\x1bP0$r\x1b\\", "{bad:?}");
    }
    // 超过两个字节的整条不答。
    assert_eq!(replies(&mut t, &q("foo")), "");
    // 别的 DCS（sixel、tmux 透传）不答，也不影响后面。
    assert_eq!(
        replies(&mut t, "\x1bPqsixel\x1b\\\x1bP1000p\x1b\\\x1b[5n"),
        "\x1b[0n"
    );
}

/// DEC 2027 默认开；DECSTR 不复位它（libghostty 也一样，DECSTR 只复位 softReset 里列出的那些），
/// RIS 回到默认的开。
#[test]
fn decrqm_grapheme_cluster() {
    let mut t = term();
    assert_eq!(replies(&mut t, "\x1b[?2027$p"), "\x1b[?2027;1$y", "默认");
    assert_eq!(
        replies(&mut t, "\x1b[?2027l\x1b[?2027$p"),
        "\x1b[?2027;2$y",
        "?2027l"
    );
    assert_eq!(
        replies(&mut t, "\x1b[!p\x1b[?2027$p"),
        "\x1b[?2027;2$y",
        "DECSTR 之后不变"
    );
    assert_eq!(
        replies(&mut t, "\x1b[?2027h\x1b[?2027$p"),
        "\x1b[?2027;1$y",
        "?2027h"
    );
    assert_eq!(
        replies(&mut t, "\x1b[?2027l\x1bc\x1b[?2027$p"),
        "\x1b[?2027;1$y",
        "RIS 之后回到默认"
    );
}

#[test]
fn window_size_reports() {
    let mut t = term();
    assert_eq!(replies(&mut t, "\x1b[16t"), "\x1b[6;18;9t");
    assert_eq!(replies(&mut t, "\x1b[14t"), "\x1b[4;90;180t");
    assert_eq!(replies(&mut t, "\x1b[18t"), "\x1b[8;5;20t");
    t.resize(GridSize {
        cols: 30,
        rows: 6,
        cell_width_px: 10,
        cell_height_px: 20,
    });
    assert_eq!(
        replies(&mut t, "\x1b[16t\x1b[18t"),
        "\x1b[6;20;10t\x1b[8;6;30t"
    );
}

/// Claude Code 2.1.304 启动时的整段探测，字节原样取自录制（claude-2.sottyrec 的第 43 字节起）。
/// 每条都要应答，顺序和查询一致：kitty graphics 的查询应答排在最后那个 DA1 之前。
#[test]
fn claude_probe_sequence() {
    let mut t = term();
    let probe = "\x1b[>0q\x1b[?u\x1b]7501;?\x07\x1b[c\x1b[<u\x1b[>5u\x1b[>4;2m\x1b[?2026$p\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[16t\x1b[?1016$p\x1b[c";
    let expected = [
        "\x1bP>|Sotty 0.1.0\x1b\\",
        "\x1b[?0u",
        "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x07",
        "\x1b[?62;22;52c",
        "\x1b[?2026;2$y",
        "\x1b_Gi=31;OK\x1b\\",
        "\x1b[6;18;9t",
        "\x1b[?1016;2$y",
        "\x1b[?62;22;52c",
    ];
    assert_eq!(replies(&mut t, probe), expected.concat());
    // 查询不保存图片。
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    assert!(snap.images.is_empty());
}

/// XTWINOPS 22/23 只关心标题事件。
fn title_events(t: &mut Terminal, input: &str) -> Vec<TermEvent> {
    let mut ev = events(t, input.as_bytes());
    ev.retain(|e| matches!(e, TermEvent::Title(_) | TermEvent::IconTitle(_)));
    ev
}

/// 像 Neovim 那样：shell 还没设过标题时入栈，设标题，退出时出栈。回到"没设过"：标题清空（app
/// 退回后备的名字），不是留着 nvim 的标题。
///
/// 栈里"没设过"存成 None。现在把它改成存空串测不出来（等价变异）：sotty-vt 的空标题就是没设过，
/// app 收到空标题也退回后备的名字。类型上分开，是为了以后区分空标题和没设过时不用改栈。
#[test]
fn title_pop_returns_to_never_set() {
    use TermEvent::{IconTitle, Title};
    let mut t = term();
    assert_eq!(title_events(&mut t, "\x1b[22;0;0t"), []);
    assert_eq!(
        title_events(&mut t, "\x1b]2;nvim\x07"),
        [Title("nvim".into())]
    );
    assert_eq!(title_events(&mut t, "\x1b[23;0;0t"), [Title(String::new())]);
    assert_eq!(t.title(), "");
    // OSC 0 设了两种标题，入栈两种都存，出栈两种都恢复。
    title_events(&mut t, "\x1b]0;zsh\x07");
    title_events(&mut t, "\x1b[22;0t\x1b]0;vim\x07");
    assert_eq!(
        title_events(&mut t, "\x1b[23;0t"),
        [IconTitle("zsh".into()), Title("zsh".into())]
    );
    assert_eq!(t.title(), "zsh");
}

/// 恢复的和当前一样时不推事件；栈空的时候出栈什么都不做。
#[test]
fn title_pop_is_quiet_when_nothing_changes() {
    let mut t = term();
    title_events(&mut t, "\x1b]2;zsh\x07");
    assert_eq!(title_events(&mut t, "\x1b[22;2t\x1b[23;2t"), []);
    assert_eq!(title_events(&mut t, "\x1b[23;0t\x1b[23;2t"), []);
    assert_eq!(t.title(), "zsh");
}

/// 栈最多 10 层，满了丢最老的；RIS 清空栈。
#[test]
fn title_stack_keeps_the_newest_ten() {
    let mut t = term();
    for n in 0..12 {
        title_events(&mut t, &format!("\x1b]2;t{n}\x07\x1b[22;2t"));
    }
    for n in (2..12).rev() {
        title_events(&mut t, "\x1b]2;other\x07");
        assert_eq!(
            title_events(&mut t, "\x1b[23;2t"),
            [TermEvent::Title(format!("t{n}"))]
        );
    }
    title_events(&mut t, "\x1b]2;other\x07");
    assert_eq!(title_events(&mut t, "\x1b[23;2t"), [], "只留了 10 层");

    title_events(&mut t, "\x1b[22;2t\x1bc\x1b]2;after\x07");
    assert_eq!(title_events(&mut t, "\x1b[23;2t"), [], "RIS 清空了栈");
    assert_eq!(t.title(), "after");
}

/// 只入栈窗口标题（22;2）时出栈不动 icon 标题；出栈恢复哪些看出栈自己的参数（23;2 只恢复窗口
/// 标题）；1（只有 icon 标题）、指定栈位置的第三个参数、多余的参数都忽略；只写 22 当作 22;0。
#[test]
fn title_stack_parameters() {
    use TermEvent::{IconTitle, Title};
    for pop in ["\x1b[23;2t", "\x1b[23;0t"] {
        let mut t = term();
        title_events(&mut t, "\x1b]0;a\x07\x1b[22;2t\x1b]0;b\x07");
        assert_eq!(title_events(&mut t, pop), [Title("a".into())], "{pop:?}");
        assert_eq!(t.st.icon_title, "b");
    }

    let mut t = term();
    title_events(&mut t, "\x1b]0;a\x07\x1b[22;0t\x1b]0;b\x07");
    assert_eq!(title_events(&mut t, "\x1b[23;2t"), [Title("a".into())]);
    assert_eq!(t.st.icon_title, "b", "23;2 不恢复 icon 标题");
    assert_eq!(title_events(&mut t, "\x1b[23;0t"), [], "这一层已经出栈了");

    for ignored in ["\x1b[22;1t", "\x1b[22;0;3t", "\x1b[22;0;0;0t"] {
        let mut t = term();
        title_events(&mut t, &format!("\x1b]0;a\x07{ignored}\x1b]0;b\x07"));
        assert_eq!(title_events(&mut t, "\x1b[23;0t"), [], "{ignored:?}");
    }

    let mut t = term();
    title_events(&mut t, "\x1b]0;a\x07\x1b[22t\x1b]0;b\x07");
    assert_eq!(
        title_events(&mut t, "\x1b[23t"),
        [IconTitle("a".into()), Title("a".into())]
    );
}

#[test]
fn title_and_bell_events() {
    let mut t = term();
    t.advance(
        b"\x1b]0;\xe2\xa0\xb9 sandbox\x07\x07\x1b]2;win\x1b\\",
        Instant::now(),
    );
    let mut ev = Vec::new();
    t.drain_events(&mut ev);
    ev.retain(|e| !matches!(e, TermEvent::Damage));
    assert_eq!(
        ev,
        [
            TermEvent::IconTitle("⠹ sandbox".into()),
            TermEvent::Title("⠹ sandbox".into()),
            TermEvent::Bell,
            TermEvent::Title("win".into()),
        ]
    );
    assert_eq!(t.title(), "win");
}

/// 喂一次，返回除 Damage 以外的事件。
fn events_of(t: &mut Terminal, input: &[u8]) -> Vec<TermEvent> {
    t.advance(input, Instant::now());
    let mut ev = Vec::new();
    t.drain_events(&mut ev);
    ev.retain(|e| !matches!(e, TermEvent::Damage));
    ev
}

/// 同一次 feed 里连着的 BEL 只有一个 Bell，中间夹着打印的字和不产生事件的控制字符也算连着。
#[test]
fn bells_in_a_row_are_one_event() {
    let mut t = term();
    assert_eq!(events_of(&mut t, &[0x07; 65536]), [TermEvent::Bell]);
    assert_eq!(
        events_of(&mut t, b"\x07a\x07\r\n\x07\x1b[1mb\x07"),
        [TermEvent::Bell]
    );
}

/// 中间隔着别的事件的 BEL 各是各的，先后不变。
#[test]
fn bells_around_another_event_stay_apart() {
    let mut t = term();
    assert_eq!(
        events_of(&mut t, b"\x07\x07\x1b]2;t\x1b\\\x07\x07"),
        [
            TermEvent::Bell,
            TermEvent::Title("t".into()),
            TermEvent::Bell
        ]
    );
}

/// 不跨 feed 合并：同步更新时两次 feed 之间没有 Damage，上一个事件就是上次的 Bell。
#[test]
fn bells_in_separate_feeds_stay_apart() {
    let mut t = term();
    events_of(&mut t, b"\x1b[?2026h");
    t.advance(b"\x07", Instant::now());
    t.advance(b"\x07", Instant::now());
    let mut ev = Vec::new();
    t.drain_events(&mut ev);
    assert_eq!(ev, [TermEvent::Bell, TermEvent::Bell]);
}

/// 连着两次 feed 都不取事件，取完以后再响铃：`feed_start` 要跟着事件数组变短。PTY 线程一次持锁
/// 会 advance 好几块才取事件，就是这种情况。
#[test]
fn bell_after_draining_several_feeds() {
    let mut t = term();
    t.advance(b"a", Instant::now());
    t.advance(b"b", Instant::now());
    let mut ev = Vec::new();
    t.drain_events(&mut ev);
    assert_eq!(events_of(&mut t, b"\x07\x07"), [TermEvent::Bell]);
}

/// resize 结束同步更新，格子数没变、只改像素尺寸时也结束（和 libghostty 一样）。
#[test]
fn resize_ends_sync_output_even_without_grid_change() {
    let mut t = term();
    let mut size = config().size;
    t.advance(b"\x1b[?2026h", Instant::now());
    size.cell_width_px += 1;
    t.resize(size);
    assert_eq!(replies(&mut t, "\x1b[?2026$p"), "\x1b[?2026;2$y");
}

#[test]
fn sync_output_holds_snapshot_until_esu_or_timeout() {
    let mut t = term();
    let now = Instant::now();
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    snap.damage.clear();
    t.advance(b"\x1b[?2026hframe", now);
    t.snapshot(&mut snap);
    assert!(snap.sync_held);
    assert!(snap.damage.is_empty());
    t.advance(b"\x1b[?2026l", now);
    t.snapshot(&mut snap);
    assert!(!snap.sync_held);
    assert_eq!(snap.rows[0].cells[0].ch, 'f');

    // 超时：没有 ESU，tick 到点后放行。
    t.advance(b"\x1b[?2026hmore", now);
    assert_eq!(t.tick(now), Some(now + Duration::from_millis(100)));
    assert_eq!(t.tick(now + Duration::from_millis(100)), None);
    t.snapshot(&mut snap);
    assert!(!snap.sync_held);
}

#[test]
fn margin_scroll_marks_region_rows() {
    // 左右边距不是整行时，滚动只搬边距之间的格子：不报 scroll、不整份重建，只标滚动区里的行。
    let mut t = term();
    let mut snap = RenderSnapshot::default();
    t.advance(b"\x1b[2;4r\x1b[?69h\x1b[3;8s", Instant::now());
    t.snapshot(&mut snap);
    snap.damage.clear();
    t.advance(b"\x1b[S", Instant::now());
    t.snapshot(&mut snap);
    assert!(!snap.damage.full);
    assert_eq!(snap.damage.scroll_up, 0);
    assert_eq!(snap.damage.rows.iter().collect::<Vec<_>>(), [1, 2, 3]);
}

#[test]
fn scroll_is_reported_in_damage() {
    let mut t = term();
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    snap.damage.clear();
    t.advance(b"\x1b[5;1Ha\r\nb\r\nc", Instant::now());
    t.snapshot(&mut snap);
    assert_eq!(snap.damage.scroll_up, 2);
    assert_eq!(snap.damage.rows.iter().collect::<Vec<_>>(), [2, 3, 4]);
    let col0: String = snap.rows.iter().map(|r| r.cells[0].ch).collect();
    assert_eq!(col0, "  abc");
}

/// 第 1 行行首是从第 0 行折下来的宽字符，盖住它（写字、DCH、ECH）时第 0 行行尾的 spacer head 要清掉。
/// 第 0 行行尾不是 spacer head（宽字符正好在行首开始）时不动它，快照也不重写第 0 行。
#[test]
fn breaking_a_wrapped_wide_char_dirties_the_row_above_only_when_changed() {
    let dirty = |head: bool, op: &[u8]| {
        let mut t = term();
        // 20 列：19 个 a 时"中"放不下，第 0 行行尾留 spacer head；20 个 a 时没有。
        let a = "a".repeat(if head { 19 } else { 20 });
        t.advance(format!("{a}中").as_bytes(), Instant::now());
        let mut snap = RenderSnapshot::default();
        t.snapshot(&mut snap);
        snap.damage.clear();
        t.advance(b"\x1b[2;1H", Instant::now());
        t.advance(op, Instant::now());
        t.snapshot(&mut snap);
        snap.damage.rows.iter().collect::<Vec<_>>()
    };
    for op in [&b"x"[..], b"\x1b[P", b"\x1b[X"] {
        let name = String::from_utf8_lossy(op);
        assert_eq!(dirty(false, op), [1], "{name:?}，上一行没有 spacer head");
        assert_eq!(dirty(true, op), [0, 1], "{name:?}，上一行有 spacer head");
    }
}

/// 滚动区从第 1 行开始、不到最后一行时也报 scroll：整个活动区上移了，变了的只有滚动区底部的新行和
/// 滚动区下面转回原位的行。两次 LF 不吸收，合并成 scroll 2，第一次的新行跟着上移到第 1 行。
#[test]
fn top_region_scroll_is_reported_in_damage() {
    let mut t = term();
    let mut snap = RenderSnapshot::default();
    t.advance(b"1\r\n2\r\n3\r\n4\r\n5\x1b[1;3r\x1b[3;1H", Instant::now());
    t.snapshot(&mut snap);
    snap.damage.clear();
    t.advance(b"\n\n", Instant::now());
    t.snapshot(&mut snap);
    assert_eq!(snap.damage.scroll_up, 2);
    assert_eq!(snap.damage.rows.iter().collect::<Vec<_>>(), [1, 2, 3, 4]);
    let col0: String = snap.rows.iter().map(|r| r.cells[0].ch).collect();
    assert_eq!(col0, "3  45");
    assert_eq!(t.history(), 2);
}

/// 回归（M1 审查阻塞问题 1）：一个格子挂无限多组合字符会让快照的文本长度超出 u16 而 panic，
/// 内存也不受上限约束。
#[test]
fn grapheme_cluster_length_is_capped() {
    let mut t = term();
    let mut input = b"a".to_vec();
    for _ in 0..32768 {
        input.extend_from_slice("\u{301}".as_bytes());
    }
    t.advance(&input, Instant::now());
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    let row = &snap.rows[0];
    let cluster = row.grapheme(&row.cells[0]).unwrap();
    assert_eq!(
        cluster.chars().count(),
        crate::storage::MAX_GRAPHEME_CODEPOINTS
    );
    assert!(cluster.starts_with("a\u{301}"));
}

/// 第 0 行各格的文本（含挂上去的组合字符），空格子跳过。
fn row0_texts(t: &mut Terminal) -> Vec<String> {
    let s = snap(t);
    let row = &s.rows[0];
    row.cells
        .iter()
        .filter(|c| c.ch != ' ' && c.ch != '\0')
        .map(|c| {
            row.grapheme(c)
                .map_or_else(|| c.ch.to_string(), str::to_owned)
        })
        .collect()
}

/// DECAWM 关、写满最后一列以后的组合字符挂到最后一格（divergences.toml 的
/// zero-width-at-edge-nowrap：libghostty 在 2027 关时挂到倒数第二格）。
#[test]
fn zero_width_at_edge_without_autowrap_joins_the_last_cell() {
    let mut t = term();
    t.advance(
        "\x1b[?2027l\x1b[?7l0123456789abcdefghiz\u{301}".as_bytes(),
        Instant::now(),
    );
    let texts = row0_texts(&mut t);
    assert_eq!(texts.len(), 20);
    assert_eq!(texts[18..], ["i", "z\u{301}"]);
}

/// VS16 挂到 Emoji_Modifier_Base（👍）上（divergences.toml 的 vs-after-modifier-base：libghostty
/// 在 2027 关时丢掉它）。
#[test]
fn vs16_joins_an_emoji_modifier_base() {
    let mut t = term();
    t.advance("\x1b[?2027l\u{1f44d}\u{fe0f}x".as_bytes(), Instant::now());
    assert_eq!(row0_texts(&mut t), ["\u{1f44d}\u{fe0f}", "x"]);
}

/// 回归（M1 审查阻塞问题 2）：大窗口里一页超过 65535 格，逐格真彩色会把 u16 的样式 id 用完。
#[test]
fn style_table_overflow_falls_back_instead_of_panicking() {
    let mut t = Terminal::new(TermConfig {
        size: GridSize {
            cols: 400,
            rows: 120,
            cell_width_px: 9,
            cell_height_px: 18,
        },
        ..config()
    });
    let mut input = String::new();
    for i in 0u32..70_000 {
        input.push_str(&format!(
            "\x1b[38;2;{};{};{}mx",
            i >> 16,
            (i >> 8) & 255,
            i & 255
        ));
    }
    t.advance(input.as_bytes(), Instant::now());
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    // 不 panic；还装得下的格子保留颜色，装不下的退回默认样式。
    let fgs: Vec<_> = snap
        .rows
        .iter()
        .flat_map(|r| r.cells.iter().map(|c| c.fg))
        .collect();
    assert!(
        fgs.iter()
            .any(|c| matches!(c.kind(), sotty_core::ColorKind::Rgb(_)))
    );
    assert!(
        fgs.iter().filter(|c| c.is_default()).count() > 400,
        "最后写的那些退回了默认样式"
    );
}
fn events(t: &mut Terminal, input: &[u8]) -> Vec<TermEvent> {
    t.advance(input, Instant::now());
    let mut ev = Vec::new();
    t.drain_events(&mut ev);
    ev.retain(|e| !matches!(e, TermEvent::Damage));
    ev
}

#[test]
fn osc_7501_query_matches_terminator_and_precedes_da1() {
    let mut t = term();
    let q = "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth";
    assert_eq!(
        replies(&mut t, "\x1b]7501;?\x07\x1b[c"),
        format!("{q}\x07\x1b[?62;22;52c")
    );
    assert_eq!(replies(&mut t, "\x1b]7501;?\x1b\\"), format!("{q}\x1b\\"));
}

#[test]
fn osc_7501_reports_from_recordings() {
    use sotty_core::{AgentState, BlockedKind, StatusChange};
    let mut t = term();
    let msg = crate::base64::encode("approve Write: /tmp/hello.py".as_bytes());
    // Claude：BEL 结尾；blocked 带 kind 和 msg。
    let ev = events(
        &mut t,
        format!("\x1b]7501;state=blocked:app=claude-code:kind=permission:msg={msg}\x07").as_bytes(),
    );
    let [TermEvent::ProgramStatus(StatusChange::Set(r))] = &ev[..] else {
        panic!("{ev:?}")
    };
    assert_eq!(
        (r.state, r.kind, r.msg.as_deref()),
        (
            AgentState::Blocked,
            Some(BlockedKind::Permission),
            Some("approve Write: /tmp/hello.py")
        )
    );
    assert_eq!(t.program_status().len(), 1);
    // Codex：ESC \ 结尾；blocked 不带 kind；退出时 state=clear。
    events(&mut t, b"\x1b]7501;state=blocked:app=codex\x1b\\");
    assert_eq!(t.program_status()[0].kind, None);
    assert_eq!(
        events(&mut t, b"\x1b]7501;state=clear\x1b\\"),
        [TermEvent::ProgramStatus(StatusChange::Cleared)]
    );
    assert!(t.program_status().is_empty());
    // 进行中的状态在 OSC 133;A 时丢掉，done 保留。
    events(
        &mut t,
        b"\x1b]7501;state=working:id=a\x07\x1b]7501;state=done:id=b\x07",
    );
    let ev = events(&mut t, b"\x1b]133;A\x07");
    assert!(
        ev.contains(&TermEvent::ProgramStatus(StatusChange::Removed {
            id: "a".into()
        }))
    );
    assert_eq!(
        t.program_status()
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["b"]
    );
    // RIS 清空。
    assert!(events(&mut t, b"\x1bc").contains(&TermEvent::ProgramStatus(StatusChange::Cleared)));
}

#[test]
fn semantic_prompts() {
    use sotty_core::{SemanticZone, TerminalCore, ViewPoint};
    let mut t = term();
    let ev = events(
        &mut t,
        b"\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]133;C\x07\r\nout\r\n\x1b]133;D;2\x07",
    );
    assert_eq!(
        ev,
        [
            TermEvent::PromptStart,
            TermEvent::CommandStart,
            TermEvent::CommandFinished { exit_code: Some(2) }
        ]
    );
    let zone = |t: &Terminal, row, col| t.hit_test(ViewPoint { row, col }).zone;
    assert_eq!(zone(&t, 0, 0), Some(SemanticZone::Prompt));
    assert_eq!(zone(&t, 0, 2), Some(SemanticZone::Input));
    assert_eq!(zone(&t, 1, 0), Some(SemanticZone::Output));
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    assert!(snap.rows[0].flags.contains(sotty_core::RowFlags::PROMPT));
    assert!(!snap.rows[1].flags.contains(sotty_core::RowFlags::PROMPT));
}

/// 非法的 OSC 133（不认识的字母、多出来的字母、L 带选项）整条忽略，不算用过 OSC 133：之后不报语义区。
#[test]
fn invalid_semantic_prompt_reports_no_zone() {
    use sotty_core::{TerminalCore, ViewPoint};
    for s in [
        "\x1b]133;Z\x07",
        "\x1b]133;x\x07",
        "\x1b]133;Ax\x07",
        "\x1b]133;L;x\x07",
        "\x1b]133;\x07",
    ] {
        let mut t = term();
        assert!(
            events(&mut t, format!("{s}$ ls").as_bytes()).is_empty(),
            "{s:?}"
        );
        assert_eq!(t.hit_test(ViewPoint { row: 0, col: 0 }).zone, None, "{s:?}");
    }
}

/// 133;N 和 A 一样发 PromptStart；P 和 L 不发。续行提示符（P;k=s、A;k=s）的行不是 PROMPT，跳转提示符
/// 不停在那里。
#[test]
fn semantic_prompt_variants() {
    let mut t = term();
    assert_eq!(
        events(&mut t, b"\x1b]133;N\x07$ "),
        [TermEvent::PromptStart]
    );
    assert_eq!(
        events(&mut t, b"\r\n\x1b]133;P;k=s\x07> \x1b]133;L\x07"),
        []
    );
    t.advance(b"\x1b]133;A;k=c\x07> ", Instant::now());
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    let prompt = |y: usize| snap.rows[y].flags.contains(sotty_core::RowFlags::PROMPT);
    assert!(prompt(0));
    assert!(!prompt(1) && !prompt(2));
}

#[test]
fn hyperlinks() {
    use sotty_core::{TerminalCore, ViewPoint};
    let mut t = term();
    t.advance(
        b"a\x1b]8;id=x;https://example.com/a;b\x1b\\link\x1b]8;;\x1b\\z",
        Instant::now(),
    );
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    let row = &snap.rows[0];
    let ids: Vec<_> = row.cells[..6]
        .iter()
        .map(|c| row.extra(c).and_then(|e| e.hyperlink))
        .collect();
    assert!(ids[0].is_none() && ids[5].is_none());
    assert!(ids[1].is_some() && ids[1..5].iter().all(|i| *i == ids[1]));
    // 同一个链接连续 4 格只占一条 extras 记录（sotty_core::Row::push_extra 合并）。
    assert_eq!(row.extras.len(), 1);
    let hit = t.hit_test(ViewPoint { row: 0, col: 2 });
    assert_eq!(
        hit.hyperlink.unwrap().uri.as_ref(),
        "https://example.com/a;b"
    );
    assert!(t.hit_test(ViewPoint { row: 0, col: 0 }).hyperlink.is_none());
    // 覆盖写之后链接消失。
    t.advance(b"\r\x1b[2Cxx", Instant::now());
    assert!(t.hit_test(ViewPoint { row: 0, col: 2 }).hyperlink.is_none());
}

/// DECRC 不恢复超链接，保持当前的（和 libghostty 一致：它的 SavedCursor 里没有链接）。
#[test]
fn restoring_the_cursor_keeps_the_current_hyperlink() {
    use sotty_core::{TerminalCore, ViewPoint};
    let linked = |t: &mut Terminal, col| t.hit_test(ViewPoint { row: 0, col }).hyperlink.is_some();
    let mut t = term();
    // 链接里 DECSC，关掉链接再 DECRC：后面写的字不带链接。
    t.advance(
        b"\x1b]8;;https://a\x1b\\a\x1b7\x1b]8;;\x1b\\\x1b8b",
        Instant::now(),
    );
    assert!(linked(&mut t, 0));
    assert!(!linked(&mut t, 1));
    // 链接外 DECSC，打开链接再 DECRC：后面写的字带链接。
    t.advance(
        b"\r\n\x1b[2J\x1b[H\x1b7\x1b]8;;https://b\x1b\\\x1b8c",
        Instant::now(),
    );
    assert!(linked(&mut t, 0));
}

#[test]
fn clipboard_policy() {
    use sotty_core::{ClipboardKind, TerminalCore};
    let mut t = term();
    assert_eq!(
        events(&mut t, b"\x1b]52;c;aGVsbG8=\x07"),
        [TermEvent::ClipboardStore {
            kind: ClipboardKind::Clipboard,
            data: b"hello".to_vec()
        }]
    );
    // 读取默认关闭。
    assert!(events(&mut t, b"\x1b]52;c;?\x07").is_empty());
    let mut t = Terminal::new(TermConfig {
        clipboard: sotty_core::ClipboardPolicy {
            allow_write: false,
            allow_read: true,
            max_bytes: 4,
        },
        ..config()
    });
    assert!(
        events(&mut t, b"\x1b]52;c;aGVsbG8=\x07").is_empty(),
        "写入被禁止"
    );
    assert_eq!(
        events(&mut t, b"\x1b]52;p;?\x1b\\"),
        [TermEvent::ClipboardLoad {
            kind: ClipboardKind::Primary
        }]
    );
    t.reply_clipboard(ClipboardKind::Primary, b"hi");
    let mut out = Vec::new();
    t.take_replies(&mut out);
    assert_eq!(out, b"\x1b]52;p;aGk=\x1b\\");

    // 回归（M2 审查问题 7）：没有挂着的请求就不应答；每个请求只应答一次，用它自己的终止符；
    // 种类要对得上；挂着的请求有上限；RIS 清掉。
    let take = |t: &mut Terminal| {
        let mut out = Vec::new();
        t.take_replies(&mut out);
        String::from_utf8(out).unwrap()
    };
    t.reply_clipboard(ClipboardKind::Primary, b"hi");
    assert_eq!(take(&mut t), "", "没人问过");
    events(&mut t, b"\x1b]52;c;?\x07\x1b]52;p;?\x1b\\\x1b]52;c;?\x1b\\");
    t.reply_clipboard(ClipboardKind::Clipboard, b"a");
    t.reply_clipboard(ClipboardKind::Clipboard, b"b");
    t.reply_clipboard(ClipboardKind::Clipboard, b"c");
    assert_eq!(take(&mut t), "\x1b]52;c;YQ==\x07\x1b]52;c;Yg==\x1b\\");
    t.reply_clipboard(ClipboardKind::Primary, b"p");
    assert_eq!(take(&mut t), "\x1b]52;p;cA==\x1b\\");
    let many = "\x1b]52;c;?\x07".repeat(10);
    assert_eq!(events(&mut t, many.as_bytes()).len(), 4, "最多挂 4 个");
    t.advance(b"\x1bc", Instant::now());
    t.reply_clipboard(ClipboardKind::Clipboard, b"x");
    assert_eq!(take(&mut t), "", "RIS 清掉挂着的请求");
}

#[test]
fn color_queries() {
    let mut t = term();
    assert_eq!(
        replies(&mut t, "\x1b]10;?\x07"),
        "\x1b]10;rgb:e5e5/e5e5/e5e5\x07"
    );
    assert_eq!(
        replies(&mut t, "\x1b]11;?\x1b\\"),
        "\x1b]11;rgb:0000/0000/0000\x1b\\"
    );
    assert_eq!(
        replies(&mut t, "\x1b]11;#1e1e2e\x07\x1b]11;?\x07"),
        "\x1b]11;rgb:1e1e/1e1e/2e2e\x07"
    );
    assert_eq!(
        replies(&mut t, "\x1b]111\x07\x1b]11;?\x07"),
        "\x1b]11;rgb:0000/0000/0000\x07"
    );
    assert_eq!(
        replies(&mut t, "\x1b]4;1;?\x07"),
        "\x1b]4;1;rgb:cdcd/0000/0000\x07"
    );
    let mut snap = RenderSnapshot::default();
    t.advance(b"\x1b]4;1;rgb:12/34/56\x07", Instant::now());
    t.snapshot(&mut snap);
    assert_eq!(
        snap.palette.indexed[1],
        sotty_core::Rgb::new(0x12, 0x34, 0x56)
    );
    // RIS 恢复全部颜色，包括 OSC 10/11/12 改过的（libghostty 不恢复后者，见 ris-dynamic-colors）。
    assert_eq!(
        replies(
            &mut t,
            "\x1b]11;#123456\x07\x1bc\x1b]11;?\x07\x1b]4;1;?\x07"
        ),
        "\x1b]11;rgb:0000/0000/0000\x07\x1b]4;1;rgb:cdcd/0000/0000\x07"
    );
}

/// 一条 OSC 4 最多应答 256 项查询（差异清单 palette-query-cap），设置不受影响。
#[test]
fn palette_queries_are_capped_per_sequence() {
    let mut t = term();
    let mut q = String::from("\x1b]4");
    for _ in 0..300 {
        q.push_str(";0;?");
    }
    q.push_str(";1;#123456\x07\x1b]4;1;?\x07");
    let r = replies(&mut t, &q);
    assert_eq!(r.matches("\x1b]4;0;").count(), 256);
    assert!(r.ends_with("\x1b]4;1;rgb:1212/3434/5656\x07"), "{r:?}");
}

/// DSR 996 报主题的明暗。mode 2031 打开时，`set_palette` 让生效的颜色或明暗变了就通知（明暗没变也
/// 通知），一模一样的调色板不通知，模式关着不通知。
#[test]
fn color_scheme_reports() {
    use sotty_core::{Appearance, Palette, Rgb};
    let mut t = term();
    let dark = Palette::xterm();
    let mut light = dark.clone();
    light.fg = Rgb::new(0x20, 0x20, 0x20);
    light.bg = Rgb::new(0xfa, 0xfa, 0xfa);
    light.appearance = Appearance::Light;
    let mut light2 = light.clone();
    light2.bg = Rgb::new(0xff, 0xff, 0xf0);

    assert_eq!(replies(&mut t, "\x1b[?996n"), "\x1b[?997;1n");
    t.set_palette(&light);
    assert_eq!(replies(&mut t, ""), "", "mode 2031 关着不通知");
    assert_eq!(replies(&mut t, "\x1b[?996n"), "\x1b[?997;2n");
    // 程序自己改背景不算换主题。
    assert_eq!(
        replies(&mut t, "\x1b]11;#000000\x07\x1b[?996n"),
        "\x1b[?997;2n"
    );

    t.advance(b"\x1b[?2031h", Instant::now());
    // 程序设过背景：同一个主题再设一次会清掉它，生效的颜色变了，要通知。
    t.set_palette(&light);
    assert_eq!(replies(&mut t, ""), "\x1b[?997;2n");
    assert_eq!(
        replies(&mut t, "\x1b]11;?\x07"),
        "\x1b]11;rgb:fafa/fafa/fafa\x07",
        "换主题清掉程序设的颜色"
    );
    t.set_palette(&light);
    assert_eq!(replies(&mut t, ""), "", "一模一样的调色板");
    t.set_palette(&light2);
    assert_eq!(replies(&mut t, ""), "\x1b[?997;2n", "明暗没变、颜色变了");
    // 只改明暗、颜色不变也通知。
    let mut light2_dark = light2.clone();
    light2_dark.appearance = Appearance::Dark;
    t.set_palette(&light2_dark);
    assert_eq!(replies(&mut t, ""), "\x1b[?997;1n");
    t.set_palette(&light);
    assert_eq!(replies(&mut t, ""), "\x1b[?997;2n");
    t.advance(b"\x1b[?2031l", Instant::now());
    t.set_palette(&dark);
    assert_eq!(replies(&mut t, ""), "");
    // 不带 ? 的 996 不是这条查询。
    assert_eq!(replies(&mut t, "\x1b[996n"), "");
    // RIS 关掉 2031。
    t.advance(b"\x1b[?2031h\x1bc", Instant::now());
    t.set_palette(&light);
    assert_eq!(replies(&mut t, ""), "");
}

#[test]
fn notifications_and_progress() {
    use sotty_core::{NotifySource, ProgressState};
    let mut t = term();
    assert_eq!(
        events(&mut t, b"\x1b]9;4;1;40\x07"),
        [TermEvent::Progress(ProgressState::Set(40))]
    );
    assert_eq!(
        events(
            &mut t,
            b"\x1b]9;done; really\x07\x1b]777;notify;Claude;needs input\x07"
        ),
        [
            TermEvent::Notify {
                title: None,
                body: "done; really".into(),
                source: NotifySource::Osc9,
                silent: false
            },
            TermEvent::Notify {
                title: Some("Claude".into()),
                body: "needs input".into(),
                source: NotifySource::Osc777,
                silent: false
            },
        ]
    );
    // 收到 OSC 7501 之后，9;4 进度忽略。
    events(&mut t, b"\x1b]7501;state=working\x07");
    assert!(events(&mut t, b"\x1b]9;4;1;50\x07").is_empty());
}

#[test]
fn cwd_from_osc7() {
    let mut t = term();
    assert_eq!(
        events(&mut t, b"\x1b]7;file://mac/Users/me/my%20proj\x1b\\"),
        [TermEvent::Cwd("/Users/me/my proj".into())]
    );
    assert_eq!(t.cwd(), Some("/Users/me/my proj"));
}

#[test]
fn kitty_keyboard_stack() {
    let mut t = term();
    assert_eq!(replies(&mut t, "\x1b[?u"), "\x1b[?0u");
    // Claude 推 5，Codex 推 7；pop 比 push 多也要安全。
    assert_eq!(replies(&mut t, "\x1b[>5u\x1b[>7u\x1b[?u"), "\x1b[?7u");
    assert_eq!(replies(&mut t, "\x1b[<u\x1b[?u"), "\x1b[?5u");
    assert_eq!(replies(&mut t, "\x1b[<1u\x1b[<u\x1b[<u\x1b[?u"), "\x1b[?0u");
    assert_eq!(
        replies(&mut t, "\x1b[=3;1u\x1b[=8;2u\x1b[=1;3u\x1b[?u"),
        "\x1b[?10u"
    );
    // 主屏和 alt screen 各有一个栈。
    assert_eq!(
        replies(&mut t, "\x1b[?1049h\x1b[?u\x1b[>1u\x1b[?1049l\x1b[?u"),
        "\x1b[?0u\x1b[?10u"
    );
    assert_eq!(t.modes().kitty_keyboard, 10);
    // OSC 133;D 兜底重置。
    assert_eq!(replies(&mut t, "\x1b]133;D;0\x07\x1b[?u"), "\x1b[?0u");
    t.advance(b"\x1b[>3u", Instant::now());
    t.on_child_exit();
    assert_eq!(t.modes().kitty_keyboard, 0);
}

#[test]
fn shift_enter_for_claude_and_codex() {
    use sotty_core::{Key, KeyEvent, KeyLocation, KeyState, Modifiers, NamedKey};
    let enter = |mods| KeyEvent {
        logical: Key::Named(NamedKey::Enter),
        unmodified: Key::Named(NamedKey::Enter),
        base_layout: None,
        location: KeyLocation::Standard,
        state: KeyState::Press,
        mods,
        text: None,
    };
    let enc = |t: &Terminal, mods| {
        let mut out = Vec::new();
        t.encode_key(&enter(mods), &mut out);
        String::from_utf8(out).unwrap()
    };
    let mut t = term();
    // 传统模式：回车是 CR，Shift+Enter 用 CSI 27;2;13~ 区分（libghostty 的做法）。
    assert_eq!(enc(&t, Modifiers::empty()), "\r");
    assert_eq!(enc(&t, Modifiers::SHIFT), "\x1b[27;2;13~");
    // Claude Code 推 kitty flags 5，Codex 推 7：Shift+Enter 都是 CSI 13;2u。
    for push in ["\x1b[>5u", "\x1b[>7u"] {
        t.advance(push.as_bytes(), Instant::now());
        assert_eq!(enc(&t, Modifiers::empty()), "\r");
        assert_eq!(enc(&t, Modifiers::SHIFT), "\x1b[13;2u");
        t.advance(b"\x1b[<u", Instant::now());
    }
}

#[test]
fn ctrl_letters_on_a_russian_layout() {
    use sotty_core::{Key, KeyEvent, KeyLocation, KeyState, Modifiers};
    // 俄语布局的 С（U+0441）在 US 的 C 键上。
    let key = |mods: Modifiers| {
        let c = if mods.contains(Modifiers::SHIFT) {
            'С'
        } else {
            'с'
        };
        KeyEvent {
            logical: Key::Char(c),
            unmodified: Key::Char('с'),
            base_layout: Some('c'),
            location: KeyLocation::Standard,
            state: KeyState::Press,
            mods,
            text: Some(c.to_string()),
        }
    };
    let enc = |t: &Terminal, mods| {
        let mut out = Vec::new();
        t.encode_key(&key(mods), &mut out);
        String::from_utf8(out).unwrap()
    };
    let mut t = term();
    // 传统模式：Ctrl+С 是 ^C，Alt 照常加 ESC 前缀；带 Shift 时没有对应的控制字节，用 CSI u。
    assert_eq!(enc(&t, Modifiers::CTRL), "\x03");
    assert_eq!(enc(&t, Modifiers::CTRL | Modifiers::ALT), "\x1b\x03");
    assert_eq!(enc(&t, Modifiers::CTRL | Modifiers::SHIFT), "\x1b[1057;5u");
    assert_eq!(enc(&t, Modifiers::empty()), "с");
    // kitty：键码是布局里的字符，flag 4 另报物理键的 US 字母。
    t.advance(b"\x1b[>1u", Instant::now());
    assert_eq!(enc(&t, Modifiers::CTRL), "\x1b[1089;5u");
    t.advance(b"\x1b[<u\x1b[>5u", Instant::now());
    assert_eq!(enc(&t, Modifiers::CTRL), "\x1b[1089::99;5u");
}

fn select(
    t: &mut Terminal,
    a: (u16, u16),
    b: (u16, u16),
    kind: sotty_core::SelectionKind,
) -> Option<String> {
    use sotty_core::{SelectOp, ViewPoint};
    t.select(SelectOp::Start {
        point: ViewPoint { row: a.0, col: a.1 },
        kind,
    });
    t.select(SelectOp::Update {
        point: ViewPoint { row: b.0, col: b.1 },
    });
    t.selection_text()
}

#[test]
fn selection_text_and_kinds() {
    use sotty_core::SelectionKind::*;
    let mut t = term();
    // 20 列：第一行软换行到第二行；带宽字符和组合字符。
    t.advance(
        "hello wörld foo-bar baz\r\n中文 e\u{301}x  \r\nlast".as_bytes(),
        Instant::now(),
    );
    assert_eq!(
        select(&mut t, (0, 0), (0, 4), Char).as_deref(),
        Some("hello")
    );
    assert_eq!(
        select(&mut t, (0, 12), (1, 2), Char).as_deref(),
        Some("foo-bar baz"),
        "软换行不插换行符"
    );
    assert_eq!(
        select(&mut t, (2, 1), (3, 3), Char).as_deref(),
        Some("中文 e\u{301}x\nlast"),
        "起点在“中”的右半格上，整个字包进来；行尾空白去掉，宽字符和组合字符完整"
    );
    assert_eq!(
        select(&mut t, (0, 8), (0, 8), Word).as_deref(),
        Some("wörld")
    );
    assert_eq!(
        select(&mut t, (0, 14), (0, 14), Word).as_deref(),
        Some("foo-bar")
    );
    assert_eq!(
        select(&mut t, (1, 1), (1, 1), Line).as_deref(),
        Some("hello wörld foo-bar baz"),
        "选行包括软换行的上一行"
    );
    assert_eq!(
        select(&mut t, (0, 1), (3, 2), Block).as_deref(),
        Some("el\naz\n中文\nas"),
        "块选区：第 1–2 列；第 2 行的第 1 列是“中”的后半格，整个字包进来"
    );
}

#[test]
fn word_selection_crosses_soft_wraps() {
    use sotty_core::SelectionKind::Word;
    let url = "https://example.com/a/very/long/path?q=1";
    let mut t = term();
    // 20 列：URL 从第 0 行折到第 2 行。
    t.advance(format!("see {url} ok").as_bytes(), Instant::now());
    for at in [(0, 6), (1, 5), (2, 1)] {
        assert_eq!(select(&mut t, at, at, Word).as_deref(), Some(url), "{at:?}");
    }
    assert_eq!(select(&mut t, (0, 1), (0, 1), Word).as_deref(), Some("see"));
    assert_eq!(select(&mut t, (2, 6), (2, 6), Word).as_deref(), Some("ok"));
    let all = format!("see {url} ok");
    assert_eq!(
        select(&mut t, (2, 6), (1, 3), Word).as_deref(),
        Some(&all[4..]),
        "往回拖"
    );
    assert_eq!(
        select(&mut t, (0, 1), (2, 6), Word).as_deref(),
        Some(&all[..])
    );

    // 第 10 个宽字符放不下，第 0 行行尾留下 SpacerHead：它算下一行开头那个字，词照样接过去。
    let mut t = term();
    let cjk = "x中文中文中文中文中文中";
    t.advance(format!("{cjk} y").as_bytes(), Instant::now());
    for at in [(0, 0), (0, 19), (1, 0)] {
        assert_eq!(select(&mut t, at, at, Word).as_deref(), Some(cjk), "{at:?}");
    }

    // 硬换行不接。
    let mut t = term();
    t.advance(b"abcdefghijklmnopqrst\r\nuvw", Instant::now());
    assert_eq!(select(&mut t, (1, 0), (1, 0), Word).as_deref(), Some("uvw"));
}

/// 很长的折行上选词，往前最多扫 `WORD_MAX_CELLS` 格那么多行。
#[test]
fn word_selection_stops_after_max_cells() {
    use super::selection::WORD_MAX_CELLS;
    // scrollback 要放得下整个词，页大小换了（`SOTTY_VT_SMALL_PAGES`）也一样。
    let mut t = Terminal::new(TermConfig {
        scrollback_bytes: 100 << 20,
        ..config()
    });
    let max_rows = WORD_MAX_CELLS / 20;
    let word: String = (0..(max_rows + 50) * 20)
        .map(|i| (b'a' + (i % 26) as u8) as char)
        .collect();
    t.advance(format!("{word}\r\n$ ").as_bytes(), Instant::now());
    // 视口第 3 行是词的最后一行。
    let text = select(&mut t, (3, 5), (3, 5), sotty_core::SelectionKind::Word).unwrap();
    assert_eq!(text.len(), (max_rows + 1) * 20);
    assert!(word.ends_with(&text));
}

/// 往后也最多扫 `WORD_MAX_CELLS` 格那么多行；屏幕很宽、这些格子不到一屏时，至少扫一整屏。
#[test]
fn word_selection_scans_forward_and_at_least_a_screen() {
    use super::selection::WORD_MAX_CELLS;
    use sotty_core::{SelectionKind::Word, ViewportScroll};
    let letters =
        |n: usize| -> String { (0..n).map(|i| (b'a' + (i % 26) as u8) as char).collect() };
    let mut t = Terminal::new(TermConfig {
        scrollback_bytes: 100 << 20,
        ..config()
    });
    let max_rows = WORD_MAX_CELLS / 20;
    let word = letters((max_rows + 50) * 20);
    t.advance(format!("{word}\r\n$ ").as_bytes(), Instant::now());
    // 视口第 0 行是词的第一行。
    t.scroll_viewport(ViewportScroll::Top);
    let text = select(&mut t, (0, 5), (0, 5), Word).unwrap();
    assert_eq!(text.len(), (max_rows + 1) * 20);
    assert!(word.starts_with(&text));

    // 1000x100：64Ki 格只有 65 行，不到一屏。
    let (cols, rows) = (1000, 100);
    assert!(WORD_MAX_CELLS / cols < rows);
    let mut t = Terminal::new(TermConfig {
        size: GridSize {
            cols: cols as u16,
            rows: rows as u16,
            ..config().size
        },
        ..config()
    });
    let word = letters((rows + 50) * cols);
    t.advance(format!("{word}\r\n$ ").as_bytes(), Instant::now());
    // 视口倒数第 2 行是词的最后一行。
    let at = (rows as u16 - 2, 5);
    let text = select(&mut t, at, at, Word).unwrap();
    assert_eq!(text.len(), (rows + 1) * cols);
    assert!(word.ends_with(&text));
}

/// 同一个分隔符连在一起算一个词，不同的分隔符不连。
#[test]
fn word_selection_joins_runs_of_one_separator() {
    use sotty_core::SelectionKind::Word;
    let mut t = term();
    t.advance(b"a ((( b ,,;", Instant::now());
    assert_eq!(select(&mut t, (0, 3), (0, 3), Word).as_deref(), Some("((("));
    assert_eq!(select(&mut t, (0, 8), (0, 8), Word).as_deref(), Some(",,"));
}

/// 点在空白上选中的是一段空白（差异清单 word-select-blank），没写过的格子也算；复制时行尾的空白去掉，
/// 不会带出一串空格。
#[test]
fn blank_word_selection_copies_no_trailing_blanks() {
    use sotty_core::SelectionKind::Word;
    let mut t = term();
    t.advance(b"a\tb   \r\nc", Instant::now());
    assert_eq!(select(&mut t, (0, 3), (0, 3), Word).as_deref(), Some(""));
    assert_eq!(select(&mut t, (0, 15), (0, 15), Word).as_deref(), Some(""));
    assert_eq!(
        select(&mut t, (0, 3), (1, 0), Word).as_deref(),
        Some("       b\nc"),
        "从 tab 留下的空白拖到下一行：b 前面没写过的格子按空格复制（和按字选一样），行尾的去掉"
    );
}

#[test]
fn selection_follows_content_and_expires() {
    use sotty_core::{SelectOp, SelectionKind, ViewPoint};
    let mut t = term();
    t.advance(b"first\r\nsecond", Instant::now());
    assert_eq!(
        select(&mut t, (0, 0), (0, 4), SelectionKind::Char).as_deref(),
        Some("first")
    );
    // 滚动之后选区还是那几个字，视口坐标跟着上移。
    t.advance(b"\r\n3\r\n4\r\n5\r\n6", Instant::now());
    assert_eq!(t.selection_text().as_deref(), Some("first"));
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    assert!(snap.selection.is_none(), "选区已经滚出视口");
    t.advance(b"\x1b[3J", Instant::now());
    // 所在的行被清掉：和 libghostty 一样，两头都夹到最早一行（现在是活动区第一行）的行首，剩一格。
    assert_eq!(t.selection_text().as_deref(), Some("s"));
    t.select(SelectOp::Start {
        point: ViewPoint { row: 4, col: 0 },
        kind: SelectionKind::Char,
    });
    t.advance(b"\x1b[?1049h", Instant::now());
    assert_eq!(t.selection_text(), None, "切屏后作废");
}

/// 选词的两端选的时候就定下，和 anchor、head 一样跟着局部滚动走；被挤出滚动区时作废。
#[test]
fn word_selection_follows_scroll_region() {
    use sotty_core::{SelectionKind, SelectionSpan, ViewPoint};
    let url = "https://example.com/a/very/long/path?q=1";
    let mut t = term();
    // 20 列：URL 占第 1、2 行。
    t.advance(format!("x\r\n{url}").as_bytes(), Instant::now());
    assert_eq!(
        select(&mut t, (1, 3), (1, 3), SelectionKind::Word).as_deref(),
        Some(url)
    );
    // 滚动区是第 1–4 行，在第 1 行插一行、两行：URL 下移。只看两端：IL 之后这几行的软换行标记都没了
    // （libghostty 也是，difftest 看过），复制出来的文字中间会多一个换行，和这里无关。
    let span = |t: &mut Terminal| {
        let mut snap = RenderSnapshot::default();
        t.snapshot(&mut snap);
        snap.selection
    };
    let rows = |a, b| {
        Some(SelectionSpan {
            start: ViewPoint { row: a, col: 0 },
            end: ViewPoint { row: b, col: 19 },
            rectangular: false,
        })
    };
    t.advance(b"\x1b[2;5r\x1b[2;1H\x1b[L", Instant::now());
    assert_eq!(span(&mut t), rows(2, 3));
    t.advance(b"\x1b[L", Instant::now());
    assert_eq!(span(&mut t), rows(3, 4));
    t.advance(b"\x1b[L", Instant::now());
    assert_eq!(span(&mut t), None, "最后一行挤出滚动区");
}

/// 有左右边距时滚动、IL、DL 只搬边距之间的格子：选区有格子在被搬的那块里就清掉，没有的留着
/// （差异清单 decslrm-selection）。
#[test]
fn selection_is_dropped_when_margins_move_its_cells() {
    use sotty_core::SelectionKind::{self, *};
    // 选区的两端、选法、搬动的操作、搬完选区还在不在。
    type Case = ((u16, u16), (u16, u16), SelectionKind, &'static str, bool);
    let cases: [Case; 9] = [
        ((1, 0), (3, 4), Block, "\x1b[L", true),
        ((1, 15), (3, 19), Block, "\x1b[L", true),
        ((0, 0), (0, 19), Block, "\x1b[L", true),
        ((1, 4), (2, 5), Block, "\x1b[L", false),
        ((1, 16), (2, 2), Char, "\x1b[L", true),
        ((1, 16), (3, 2), Char, "\x1b[L", false),
        ((4, 0), (4, 0), Line, "\x1b[M", false),
        ((3, 14), (3, 14), Block, "\x1b[S", false),
        ((0, 5), (0, 14), Block, "\x1b[S", true),
    ];
    for (a, b, kind, op, kept) in cases {
        let mut t = term();
        let text = ["ABCDEFGHIJKLMNOPQRST"; 5].join("\r\n");
        t.advance(text.as_bytes(), Instant::now());
        assert!(select(&mut t, a, b, kind).is_some());
        // 边距是第 5–14 列，光标在第 1 行第 6 列；SU 搬第 1–4 行（滚动区从第 1 行开始）。
        t.advance(
            format!("\x1b[2;5r\x1b[?69h\x1b[6;15s\x1b[2;7H{op}").as_bytes(),
            Instant::now(),
        );
        assert_eq!(
            t.selection_text().is_some(),
            kept,
            "{a:?}-{b:?} {kind:?} {op:?}"
        );
    }
}

/// 选词、选行的两端选的时候就定下：之后旁边的格子被改写、行接上了软换行，选区不变大。resize 以后选词的
/// 两端照样跟着内容走，选行按新的折行重算。
#[test]
fn selection_ends_are_fixed_when_selected() {
    use sotty_core::SelectionKind::{Line, Word};
    let resize = |t: &mut Terminal, cols| {
        t.resize(GridSize {
            cols,
            ..config().size
        })
    };
    let mut t = term();
    t.advance(b"0123456789 abc def", Instant::now());
    assert_eq!(
        select(&mut t, (0, 12), (0, 12), Word).as_deref(),
        Some("abc")
    );
    // 后面的空格改成 x：重新扩展的话是 "abcxdef"。
    t.advance(b"\x1b[1;15Hx", Instant::now());
    assert_eq!(t.selection_text().as_deref(), Some("abc"));
    // 10 列：abc 折到第 1 行的第 1–3 列，两端跟着走，也不重新扩展。
    resize(&mut t, 10);
    assert_eq!(t.selection_text().as_deref(), Some("abc"));

    let mut t = term();
    t.advance(b"one\r\ntwo", Instant::now());
    assert_eq!(select(&mut t, (0, 1), (0, 1), Line).as_deref(), Some("one"));
    // 第 0 行接上软换行：在最后一列写两个字，第二个折到第 1 行。
    t.advance(b"\x1b[1;20Hxy", Instant::now());
    assert_eq!(t.selection_text(), Some(format!("one{}x", " ".repeat(16))));

    // 30 个字的逻辑行，20 列时折成两行。
    let line = "a".repeat(30);
    let mut t = term();
    t.advance(format!("{line}\r\nnext").as_bytes(), Instant::now());
    assert_eq!(select(&mut t, (1, 1), (1, 1), Line), Some(line.clone()));
    for cols in [10, 40, 7] {
        resize(&mut t, cols);
        assert_eq!(t.selection_text(), Some(line.clone()), "{cols} 列");
    }
}

/// 选行沿着软换行往上、往下各最多扫 `LINE_MAX_ROWS` 行。
#[test]
fn line_selection_stops_after_max_rows() {
    use super::selection::LINE_MAX_ROWS;
    use sotty_core::{SelectionKind::Line, ViewportScroll};
    let mut t = Terminal::new(TermConfig {
        scrollback_bytes: 100 << 20,
        ..config()
    });
    let line: String = (0..(LINE_MAX_ROWS + 50) * 20)
        .map(|i| (b'a' + (i % 26) as u8) as char)
        .collect();
    t.advance(format!("{line}\r\n$ ").as_bytes(), Instant::now());
    // 视口第 3 行是逻辑行的最后一行。
    let text = select(&mut t, (3, 5), (3, 5), Line).unwrap();
    assert_eq!(text.len(), (LINE_MAX_ROWS + 1) * 20);
    assert!(line.ends_with(&text));
    t.scroll_viewport(ViewportScroll::Top);
    let text = select(&mut t, (0, 5), (0, 5), Line).unwrap();
    assert_eq!(text.len(), (LINE_MAX_ROWS + 1) * 20);
    assert!(line.starts_with(&text));
}

/// 选区在另一个屏上时，`Update` 发来的是这个屏的点，不动选区。
#[test]
fn update_ignores_a_selection_on_the_other_screen() {
    use sotty_core::{SelectOp, SelectionKind};
    let mut t = term();
    t.advance(b"abc def", Instant::now());
    select(&mut t, (0, 0), (0, 1), SelectionKind::Word);
    let before = t.st.selection;
    t.advance(b"\x1b[?1049hxyz", Instant::now());
    t.select(SelectOp::Update {
        point: ViewPoint { row: 2, col: 2 },
    });
    assert_eq!(t.st.selection, before);
}

#[test]
fn selection_span_in_snapshot() {
    use sotty_core::{SelectionKind, SelectionSpan, ViewPoint};
    let mut t = term();
    t.advance(b"aaaa\r\nbbbb\r\ncccc", Instant::now());
    select(&mut t, (2, 3), (1, 1), SelectionKind::Char);
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    assert_eq!(
        snap.selection,
        Some(SelectionSpan {
            start: ViewPoint { row: 1, col: 1 },
            end: ViewPoint { row: 2, col: 3 },
            rectangular: false
        })
    );
}

#[test]
fn viewport_stays_on_content_and_jumps_to_prompts() {
    use sotty_core::ViewportScroll;
    let mut t = term();
    let mut text = String::new();
    for i in 0..12 {
        if i % 4 == 0 {
            text.push_str("\x1b]133;A\x07");
        }
        text.push_str(&format!("line{i}\r\n"));
    }
    t.advance(text.as_bytes(), Instant::now());
    let top = |t: &mut Terminal| {
        let mut snap = RenderSnapshot::default();
        t.snapshot(&mut snap);
        snap.rows[0]
            .cells
            .iter()
            .map(|c| c.ch)
            .collect::<String>()
            .trim_end()
            .to_string()
    };
    assert_eq!(top(&mut t), "line8");
    t.scroll_viewport(ViewportScroll::Lines(3));
    assert_eq!(top(&mut t), "line5");
    // 回看时来了新输出：视口不动。
    t.advance(b"more\r\n", Instant::now());
    assert_eq!(top(&mut t), "line5");
    t.scroll_viewport(ViewportScroll::PrevPrompt);
    assert_eq!(top(&mut t), "line4");
    t.scroll_viewport(ViewportScroll::PrevPrompt);
    assert_eq!(top(&mut t), "line0");
    t.scroll_viewport(ViewportScroll::NextPrompt);
    assert_eq!(top(&mut t), "line4");
    t.scroll_viewport(ViewportScroll::NextPrompt);
    assert_eq!(top(&mut t), "line8");
    t.scroll_viewport(ViewportScroll::NextPrompt);
    t.scroll_viewport(ViewportScroll::Bottom);
    assert_eq!(top(&mut t), "line9");
}

#[test]
fn rep_is_capped_and_batched() {
    let mut t = term();
    // 5 行 × 20 列：一次最多重复 100 个。
    let start = Instant::now();
    let mut input = Vec::new();
    for _ in 0..2000 {
        input.extend_from_slice(b"a\x1b[65535b");
    }
    t.advance(&input, Instant::now());
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "REP 不能长时间占锁：{:?}",
        start.elapsed()
    );
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    assert!(
        snap.rows
            .iter()
            .all(|r| r.cells.iter().all(|c| c.ch == 'a'))
    );
}

#[test]
fn unimplemented_modes_report_unrecognized() {
    let mut t = term();
    assert_eq!(replies(&mut t, "\x1b[?3h\x1b[?3$p"), "\x1b[?3;0$y");
    assert_eq!(
        replies(&mut t, "\x1b[?1016h\x1b[?1016$p"),
        "\x1b[?1016;1$y",
        "SGR-Pixels 已经实现"
    );
}

#[test]
fn grid_size_is_capped() {
    let mut t = Terminal::new(TermConfig {
        size: GridSize {
            cols: u16::MAX,
            rows: u16::MAX,
            cell_width_px: 1,
            cell_height_px: 1,
        },
        ..config()
    });
    assert_eq!(
        replies(&mut t, "\x1b[18t"),
        format!("\x1b[8;{};{}t", super::MAX_ROWS, super::MAX_COLS)
    );
    t.resize(GridSize {
        cols: 0,
        rows: 0,
        cell_width_px: 1,
        cell_height_px: 1,
    });
    assert_eq!(replies(&mut t, "\x1b[18t"), "\x1b[8;1;2t");
}

#[test]
fn sync_hold_covers_fresh_snapshots_and_ends_on_resize() {
    let mut t = term();
    let now = Instant::now();
    t.advance(b"before\x1b[?2026hhalf-drawn", now);
    // 新快照（source 对不上）在同步期间也不写。
    let mut fresh = RenderSnapshot::default();
    t.snapshot(&mut fresh);
    assert!(fresh.sync_held);
    assert!(fresh.rows.is_empty(), "同步期间不写入画了一半的画面");
    // resize 结束同步，接下来的快照按新尺寸整份写入。
    t.resize(GridSize {
        cols: 30,
        rows: 6,
        cell_width_px: 9,
        cell_height_px: 18,
    });
    assert_eq!(replies(&mut t, "\x1b[?2026$p"), "\x1b[?2026;2$y");
    t.snapshot(&mut fresh);
    assert!(!fresh.sync_held);
    assert_eq!((fresh.cols, fresh.rows_count), (30, 6));
}

/// 回归（M2 审查阻塞问题 1）：超长的 OSC 8 id 参数不进表；表的回收是摊还的，
/// scrollback 里有大量不同链接时不会每来一个新链接都扫一遍所有页。
#[test]
fn hyperlink_table_is_bounded_and_gc_is_amortised() {
    let mut t = Terminal::new(TermConfig {
        scrollback_bytes: 50 << 20,
        ..config()
    });
    let id = "a".repeat(512 << 10);
    for i in 0..20 {
        t.advance(
            format!("\x1b]8;id={id}{i};u\x1b\\x\x1b]8;;\x1b\\").as_bytes(),
            Instant::now(),
        );
    }
    assert_eq!(t.st.links.uri(1), None, "id 参数超过 256 字节的链接被忽略");
    let mut b = Vec::new();
    for i in 0..60_000 {
        b.extend_from_slice(format!("\x1b]8;;u{i}\x1b\\x\x1b]8;;\x1b\\").as_bytes());
        if i % 18 == 17 {
            b.extend_from_slice(b"\r\n");
        }
    }
    for c in b.chunks(65536) {
        t.advance(c, Instant::now());
    }
    // 每次回收后要等表长到存活数的 2 倍：6 万个链接只回收十来次，而不是上万次。
    assert!(
        t.st.links.collections < 20,
        "回收了 {} 次",
        t.st.links.collections
    );
}

/// 200×50、主屏里铺满约 16 MiB 仍在使用的链接（2100 行 8000 字节的 URI，再加 300 行短链接），表已满。
/// 链接测试用的终端：200×50，scrollback 50 MiB，表是空的（也拿来当量占锁时的基准）。
fn link_term() -> Terminal {
    Terminal::new(TermConfig {
        size: GridSize {
            cols: 200,
            rows: 50,
            cell_width_px: 9,
            cell_height_px: 18,
        },
        scrollback_bytes: 50 << 20,
        ..config()
    })
}

fn full_link_table() -> Terminal {
    let mut t = link_term();
    let big = "u".repeat(8000);
    let row = "x".repeat(200);
    let mut b = Vec::new();
    for i in 0..2100 {
        b.extend_from_slice(format!("\x1b]8;;{big}{i}\x1b\\{row}\x1b]8;;\x1b\\\r\n").as_bytes());
    }
    for i in 0..300 {
        b.extend_from_slice(format!("\x1b]8;;s{i}\x1b\\{row}\x1b]8;;\x1b\\\r\n").as_bytes());
    }
    for c in b.chunks(65536) {
        t.advance(c, Instant::now());
    }
    t
}

/// 把 `unit(0)`、`unit(1)`…… 拼成一块 64 KiB 的输入。
fn chunk(unit: impl Fn(usize) -> String) -> (Vec<u8>, usize) {
    let mut b = Vec::new();
    let mut i = 0;
    while b.len() < 65000 {
        b.extend_from_slice(unit(i).as_bytes());
        i += 1;
    }
    (b, i)
}

/// 同一块 64 KiB 输入，交替喂给 `t`（表满、摆满上限这类状态）和基准终端 `base`（同样配置的
/// 空状态）各 5 次，比较两边耗时的中位数。只看比值：机器负载高时两边一起变慢，比值基本不变，不会
/// 像绝对阈值那样误报（M2 复查：负载约 29 时 debug 下 300 ms 的阈值失败过）。要防的退化（每条命令、
/// 每个链接都扫一遍全表）比值是几百到几千。
fn assert_chunks_cheap(
    t: &mut Terminal,
    base: Terminal,
    what: &str,
    unit: impl Fn(usize) -> String + Copy,
) {
    assert_chunks_cheap_vs(t, base, what, |_, i| unit(i), unit);
}

/// 同 [`assert_chunks_cheap`]，但基准终端喂 `base_unit`：两边的命令一样长，做的事一样，只是基准
/// 终端里状态始终很小（比如反复替换同一个摆放）。`unit(round, i)` 每一轮可以给不同的输入，免得
/// 只有第一轮真正碰到要测的路径（比如每次都要淘汰），后面几轮都走了别的捷径。
///
/// 上限还是 30，不能因为两边的活一样多就收紧：负载高时，上限状态的数据放不进被抢着用的缓存，
/// 基准终端的放得进，比值会系统性地变大（32 份 debug 并行时，平时 1.5–1.9 的比值到了 8–12，
/// 取最小值也一样，不是调度造成的）。
fn assert_chunks_cheap_vs(
    t: &mut Terminal,
    mut base: Terminal,
    what: &str,
    unit: impl Fn(usize, usize) -> String,
    base_unit: impl Fn(usize) -> String,
) {
    const MAX_RATIO: f64 = 30.0;
    let (bb, n) = chunk(base_unit);
    let blocks: Vec<Vec<u8>> = (0..5)
        .map(|round| {
            let (b, bn) = chunk(|i| unit(round, i));
            assert_eq!(n, bn, "两边的命令要一样长");
            b
        })
        .collect();
    let (mut full, mut empty) = (Vec::new(), Vec::new());
    for b in &blocks {
        let start = Instant::now();
        t.advance(b, Instant::now());
        full.push(start.elapsed());
        let start = Instant::now();
        base.advance(&bb, Instant::now());
        empty.push(start.elapsed());
    }
    full.sort();
    empty.sort();
    let ratio = full[2].as_secs_f64() / empty[2].as_secs_f64().max(1e-6);
    assert!(
        ratio < MAX_RATIO,
        "{what}（每块 {n} 条）：上限下 {:?}，基准终端 {:?}，慢了 {ratio:.1} 倍",
        full[2],
        empty[2]
    );
}

/// 回归（M2 修复复查）：表里的链接都还在用、表满时，新链接不能每个都触发一次扫遍所有页的回收，
/// 不管输入怎么构造（alt screen 里每行一次 ED 3 让修剪行数不停变化，也不行）。
#[test]
fn full_hyperlink_table_does_not_rescan_per_link() {
    let mut t = full_link_table();
    let before = t.st.links.collections;
    assert_chunks_cheap(&mut t, link_term(), "主屏短链接", |i| {
        format!("\x1b]8;;v{i}\x1b\\y\x1b]8;;\x1b\\")
    });
    let scans = t.st.links.collections - before;
    assert!(scans <= 3, "回收了 {scans} 次");

    let mut t = full_link_table();
    let alt = b"\x1b[?1049h\x1b[50;1H";
    t.advance(alt, Instant::now());
    let base = || {
        let mut b = link_term();
        b.advance(alt, Instant::now());
        b
    };
    let mid = "u".repeat(2000);
    assert_chunks_cheap(&mut t, base(), "alt 每行 ED 3", |i| {
        format!("\n\x1b[3J\x1b]8;;v{i}\x1b\\y\x1b]8;;\x1b\\")
    });
    assert_chunks_cheap(&mut t, base(), "alt 每行 ED 3、2000 字节 URI", |i| {
        format!("\n\x1b[3J\x1b]8;;{mid}{i}\x1b\\y\x1b]8;;\x1b\\")
    });
    assert_chunks_cheap(&mut t, base(), "alt 滚动", |i| {
        format!("\n\x1b]8;;z{i}\x1b\\y\x1b]8;;\x1b\\")
    });
}

/// 在第 0 行写一个链接，返回 (0, 0) 那一格的 URI（点得到就是 Some）。
fn link_at_origin(t: &mut Terminal, uri: &str) -> Option<String> {
    t.advance(
        format!("\x1b[1;1H\x1b]8;;{uri}\x1b\\y\x1b]8;;\x1b\\").as_bytes(),
        Instant::now(),
    );
    t.hit_test(ViewPoint { row: 0, col: 0 })
        .hyperlink
        .map(|l| l.uri.to_string())
}

/// 回收超链接 id 时，光标上开着、还没写进格子的链接要留着（ac7 的变异 S4）。主屏光标开着 A 时用 1049
/// 切到 alt screen，登记一批新链接触发回收；切回主屏时恢复光标不动链接（restore_cursor），主屏光标上
/// 还是 A，再写的字也带着 A。47、1047 切回时拷的是 alt screen 的光标，碰不到这条路径。
#[test]
fn link_gc_keeps_the_link_open_on_the_other_screens_cursor() {
    let mut t = link_term();
    let mut b = String::from("\x1b]8;;http://a\x1b\\\x1b[?1049h");
    for i in 0..5000 {
        b.push_str(&format!("\x1b]8;;http://b/{i}\x1b\\"));
    }
    b.push_str("\x1b]8;;\x1b\\\x1b[?1049l\x1b[Hx");
    t.advance(b.as_bytes(), Instant::now());
    t.check_invariants(true);
    let link = t.hit_test(ViewPoint { row: 0, col: 0 }).hyperlink;
    assert_eq!(link.map(|l| l.uri.to_string()).as_deref(), Some("http://a"));
}

/// 同上，alt screen 那一侧：在 alt screen 里开着链接用 1049 退出，alt screen 的光标留着它；在主屏登记
/// 一批新链接触发回收，它也要留着。用户看不到（再进 alt screen 时光标从主屏拷过去），但内部约定要成立。
#[test]
fn link_gc_keeps_the_link_open_on_the_alt_screens_cursor() {
    let mut t = link_term();
    let mut b = String::from("\x1b[?1049h\x1b]8;;http://alt\x1b\\\x1b[?1049l");
    for i in 0..5000 {
        b.push_str(&format!("\x1b]8;;http://p/{i}\x1b\\"));
    }
    t.advance(b.as_bytes(), Instant::now());
    t.check_invariants(true);
}

/// 回归（M2 修复复查，审查方的 steady 探针）：表被 scrollback 里还在用的链接占满时，放弃最老的那一半
/// 的可点性，屏幕上的新链接马上能点。
#[test]
fn new_links_stay_clickable_when_history_fills_the_table() {
    let mut t = full_link_table();
    for i in 0..50 {
        let uri = format!("https://new/{i}");
        assert_eq!(link_at_origin(&mut t, &uri).as_deref(), Some(uri.as_str()));
    }
    t.st.primary.pages.check();
}

/// 表满、要放弃旧链接的可点性时，用户往回翻着正在看的那一屏里的链接保住。
#[test]
fn links_in_the_scrolled_back_viewport_stay_clickable() {
    use sotty_core::ViewportScroll;
    let mut t = full_link_table();
    // 视口往回翻到还有链接的地方（填表的时候最老的那些已经被放弃了）。
    t.scroll_viewport(ViewportScroll::Top);
    let link0 = |t: &Terminal| {
        t.hit_test(ViewPoint { row: 0, col: 0 })
            .hyperlink
            .map(|l| l.uri.to_string())
    };
    let mut steps = 0;
    while link0(&t).is_none() {
        t.scroll_viewport(ViewportScroll::Lines(-50));
        steps += 1;
        assert!(steps < 100, "scrollback 里找不到链接");
    }
    let before = link0(&t);
    // 继续输出大链接，把表再填满几轮，逼着表一次次放弃旧链接。
    let big = "n".repeat(8000);
    let mut b = Vec::new();
    for i in 0..1500 {
        b.extend_from_slice(format!("\r\n\x1b]8;;{big}{i}\x1b\\n\x1b]8;;\x1b\\").as_bytes());
    }
    for c in b.chunks(65536) {
        t.advance(c, Instant::now());
    }
    assert_eq!(link0(&t), before, "视口里的旧链接被放弃了");
    t.st.primary.pages.check();
}

/// 回归（M2 修复复查，审查方的 starve 探针）：链接都在屏幕上、放弃不了的时候进入退避；清屏把它们
/// 擦掉以后，新链接很快就能重新登记（以前要再拒掉"存活数"那么多个）。
#[test]
fn links_register_again_soon_after_the_screen_is_cleared() {
    let mut t = Terminal::new(TermConfig {
        size: GridSize {
            cols: 200,
            rows: 50,
            cell_width_px: 9,
            cell_height_px: 18,
        },
        scrollback_bytes: 50 << 20,
        ..config()
    });
    // 屏幕上 2500 个 8000 字节的链接，每个 3 格，超过 16 MiB 的表上限；没有 scrollback。
    let big = "u".repeat(8000);
    let mut b = Vec::new();
    for i in 0..2500 {
        b.extend_from_slice(format!("\x1b]8;;{big}{i}\x1b\\xyz\x1b]8;;\x1b\\").as_bytes());
    }
    t.advance(&b, Instant::now());
    assert_eq!(t.history(), 0);
    // 剩下的空间放不下一个大链接。
    assert_eq!(
        link_at_origin(&mut t, &format!("{big}full")),
        None,
        "表满了"
    );
    t.advance(b"\x1b[H\x1b[2J\x1b[3J", Instant::now());
    let mut rejected = 0;
    while link_at_origin(&mut t, &format!("{big}b{rejected}")).is_none() {
        rejected += 1;
        assert!(rejected < 8, "清屏之后拒了 {rejected} 个还没恢复");
    }
    t.st.primary.pages.check();
}

/// OSC 99：分段拼起来；base64 解出来的换行、制表符换成空格；`s=silent` 带出去；清理和别的通知
/// 一样；清理完是空的不发；RIS 清掉挂着的分段。
#[test]
fn osc_99_notifications() {
    use sotty_core::NotifySource;
    let mut t = term();
    let notify = |title: Option<&str>, body: &str, silent| TermEvent::Notify {
        title: title.map(Into::into),
        body: body.into(),
        source: NotifySource::Osc99,
        silent,
    };
    let body = crate::base64::encode("line one\nline\ttwo\r".as_bytes());
    let input = format!("\x1b]99;i=a:d=0;Hello\x1b\\\x1b]99;i=a:e=1:p=body:s=silent;{body}\x07");
    assert_eq!(
        events(&mut t, input.as_bytes()),
        [notify(Some("Hello"), "line one line two ", true)]
    );
    assert_eq!(
        events(&mut t, "\x1b]99;p=body;a\u{202e}b\x07".as_bytes()),
        [notify(None, "ab", false)]
    );
    assert!(events(&mut t, "\x1b]99;;\u{202e}\x07".as_bytes()).is_empty());
    assert!(events(&mut t, b"\x1b]99\x07").is_empty(), "no metadata");

    events(&mut t, b"\x1b]99;i=r:d=0;old\x07\x1bc");
    assert_eq!(
        events(&mut t, b"\x1b]99;i=r;new\x07"),
        [notify(Some("new"), "", false)]
    );
}

/// 没收完的 OSC 99 分段算进内存账目，收完就退回去。
#[test]
fn osc_99_pending_chunks_count_in_memory() {
    let mut t = term();
    let before = t.memory_stats().other;
    let chunk = "x".repeat(900);
    events(&mut t, format!("\x1b]99;i=m:d=0;{chunk}\x07").as_bytes());
    let pending = t.memory_stats().other;
    assert!(pending >= before + 900, "{before} -> {pending}");
    events(&mut t, b"\x1b]99;i=m;end\x07");
    let after = t.memory_stats().other;
    assert!(after + 900 <= pending, "{pending} -> {after}");
}

#[test]
fn osc_99_query_matches_terminator_and_precedes_da1() {
    let mut t = term();
    let q = "\x1b]99;i=q:p=?;a=focus:o=unfocused:p=?,title,body:s=system,silent";
    assert_eq!(
        replies(&mut t, "\x1b]99;i=q:p=?;\x07\x1b[c"),
        format!("{q}\x07\x1b[?62;22;52c")
    );
    assert_eq!(
        replies(&mut t, "\x1b]99;i=q:p=?;\x1b\\"),
        format!("{q}\x1b\\")
    );
    assert!(events(&mut t, b"\x1b]99;i=q:p=?;\x07").is_empty());
}

/// OSC 9 的子命令（9;1 到 9;12，9;4 除外）不当通知；9;4;1 没有百分比或者解不出时是
/// Indeterminate；RIS 时把发出过的进度清掉。
#[test]
fn osc_9_subcommands_and_progress() {
    use sotty_core::{NotifySource, ProgressState};
    let mut t = term();
    for sub in ["9;9;/tmp", "9;12", "9;1;10", "9;5"] {
        let input = format!("\x1b]{sub}\x07");
        assert!(events(&mut t, input.as_bytes()).is_empty(), "{sub}");
    }
    for (body, input) in [("13;x", "9;13;x"), ("01;x", "9;01;x"), ("0;x", "9;0;x")] {
        assert_eq!(
            events(&mut t, format!("\x1b]{input}\x07").as_bytes()),
            [TermEvent::Notify {
                title: None,
                body: body.into(),
                source: NotifySource::Osc9,
                silent: false,
            }],
            "{input}"
        );
    }
    for (input, want) in [
        ("9;4;1;-1", ProgressState::Indeterminate),
        ("9;4;1", ProgressState::Indeterminate),
        ("9;4;1;", ProgressState::Indeterminate),
        ("9;4;1;150", ProgressState::Set(100)),
        ("9;4;1;0", ProgressState::Set(0)),
    ] {
        assert_eq!(
            events(&mut t, format!("\x1b]{input}\x07").as_bytes()),
            [TermEvent::Progress(want)],
            "{input}"
        );
    }

    let progress = |t: &mut Terminal, input: &[u8]| {
        let mut ev = events(t, input);
        ev.retain(|e| matches!(e, TermEvent::Progress(_)));
        ev
    };
    assert_eq!(
        progress(&mut t, b"\x1bc"),
        [TermEvent::Progress(ProgressState::Clear)],
        "RIS clears a shown progress"
    );
    assert!(progress(&mut t, b"\x1bc").is_empty(), "nothing to clear");
    progress(&mut t, b"\x1b]9;4;3\x07\x1b]9;4;0\x07");
    assert!(progress(&mut t, b"\x1bc").is_empty(), "already cleared");
}

/// 回归（M2 审查问题 3）：标题和通知去掉控制字符和 bidi 字符，并限制长度。
#[test]
fn titles_and_notifications_are_sanitised() {
    use sotty_core::NotifySource;
    let mut t = term();
    assert_eq!(
        events(&mut t, "\x1b]9;safe\u{202e}txt.exe\u{85}\x07".as_bytes()),
        [TermEvent::Notify {
            title: None,
            body: "safetxt.exe".into(),
            source: NotifySource::Osc9,
            silent: false
        }]
    );
    let long = "标".repeat(1000);
    let ev = events(
        &mut t,
        format!("\x1b]2;a\u{2066}b\u{9b}{long}\x07").as_bytes(),
    );
    let [TermEvent::Title(title)] = &ev[..] else {
        panic!("{ev:?}")
    };
    assert!(title.starts_with("ab标") && title.len() <= 1024);
    let ev = events(
        &mut t,
        "\x1b]777;notify;\u{202e}T;b\u{7f}ody\x07".as_bytes(),
    );
    assert_eq!(
        ev,
        [TermEvent::Notify {
            title: Some("T".into()),
            body: "body".into(),
            source: NotifySource::Osc777,
            silent: false
        }]
    );
}

// ---------------------------------------------------------------- kitty graphics

fn b64(data: &[u8]) -> String {
    crate::base64::encode(data)
}

fn apc(control: &str, payload: &[u8]) -> String {
    format!("\x1b_G{control};{}\x1b\\", b64(payload))
}

fn snap(t: &mut Terminal) -> RenderSnapshot {
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    s
}

#[test]
fn transmit_display_and_cursor() {
    let mut t = term();
    // 2×1 RGBA，传输并显示；每格 9×18 像素，2 像素宽 → 占 1 列 1 行。
    let r = replies(
        &mut t,
        &format!("\x1b[2;3H{}", apc("a=T,f=32,s=2,v=1,i=5", &[1; 8])),
    );
    assert_eq!(r, "\x1b_Gi=5;OK\x1b\\");
    let s = snap(&mut t);
    assert_eq!(s.images.len(), 1);
    let p = &s.images[0];
    assert_eq!(
        (p.row, p.col, p.cols, p.rows, p.size_px),
        (1, 2, 1, 1, (2, 1))
    );
    assert_eq!(
        (p.image.width, p.image.height, p.image.format),
        (2, 1, sotty_core::ImageFormat::Rgba)
    );
    assert!(s.damage.images);
    // 光标移到图片右边。
    assert_eq!(t.cursor_state(), (3, 1, false));
    // C=1 不移动；c/r 指定格数，size_px 按格子算。
    replies(
        &mut t,
        &format!("\x1b[1;1H{}", "\x1b_Ga=p,i=5,c=4,r=2,C=1\x1b\\"),
    );
    assert_eq!(t.cursor_state(), (0, 0, false));
    let s = snap(&mut t);
    let p = s.images.iter().find(|p| p.row == 0).unwrap();
    assert_eq!((p.cols, p.rows, p.size_px), (4, 2, (36, 36)));
}

#[test]
fn chunked_zlib_and_png() {
    let mut t = term();
    // 分块传输，每块各自 base64 编码并带填充。
    let pixels = [7u8; 3 * 4 * 2];
    let (a, b) = pixels.split_at(10);
    let r = replies(
        &mut t,
        &format!(
            "\x1b_Ga=t,f=24,s=4,v=2,i=1,m=1;{}\x1b\\\x1b_Gm=0;{}\x1b\\",
            b64(a),
            b64(b)
        ),
    );
    assert_eq!(r, "\x1b_Gi=1;OK\x1b\\");
    // zlib 压缩。
    let packed = miniz_oxide::deflate::compress_to_vec_zlib(&[9u8; 4 * 3 * 3], 6);
    assert_eq!(
        replies(&mut t, &apc("a=t,f=32,s=3,v=3,o=z,i=2", &packed)),
        "\x1b_Gi=2;OK\x1b\\"
    );
    // 解压后超出声明的尺寸：拒收。
    let big = miniz_oxide::deflate::compress_to_vec_zlib(&[9u8; 1000], 6);
    assert_eq!(
        replies(&mut t, &apc("a=t,f=32,s=3,v=3,o=z,i=3", &big)),
        "\x1b_Gi=3;EINVAL: decompression failed\x1b\\"
    );
    // PNG：只读文件头。
    let mut png = vec![
        0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 0, 0, 0, 13,
    ];
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&64u32.to_be_bytes());
    png.extend_from_slice(&32u32.to_be_bytes());
    png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(
        replies(&mut t, &apc("a=T,f=100,i=4", &png)),
        "\x1b_Gi=4;OK\x1b\\"
    );
    let s = snap(&mut t);
    let p = s
        .images
        .iter()
        .find(|p| p.image.format == sotty_core::ImageFormat::Png)
        .unwrap();
    assert_eq!(
        (p.image.width, p.image.height, p.cols, p.rows),
        (64, 32, 8, 2)
    );
    assert_eq!(&p.image.data[..], &png[..], "PNG 数据原样保存");
}

#[test]
fn transmission_errors_and_quiet() {
    let mut t = term();
    let r = |t: &mut Terminal, s: &str| replies(t, s);
    assert_eq!(
        r(&mut t, &apc("a=t,f=32,i=1", &[0; 4])),
        "\x1b_Gi=1;EINVAL: dimensions required\x1b\\"
    );
    assert_eq!(
        r(&mut t, &apc("a=t,f=32,s=2,v=2,i=1", &[0; 4])),
        "\x1b_Gi=1;EINVAL: invalid data\x1b\\"
    );
    assert_eq!(
        r(&mut t, &apc("a=t,f=32,s=1,v=1,i=1", &[0; 8])),
        "\x1b_Gi=1;EINVAL: invalid data\x1b\\"
    );
    assert_eq!(
        r(&mut t, &apc("a=t,f=77,s=1,v=1,i=1", &[0; 4])),
        "\x1b_Gi=1;EINVAL: unsupported format\x1b\\"
    );
    assert_eq!(
        r(&mut t, &apc("a=t,f=100,i=1", b"not a png")),
        "\x1b_Gi=1;EINVAL: invalid data\x1b\\"
    );
    assert_eq!(
        r(&mut t, &apc("a=t,f=32,s=20000,v=1,i=1", &[])),
        "\x1b_Gi=1;EINVAL: dimensions too large\x1b\\"
    );
    // 读本地文件、共享内存默认拒绝。
    assert_eq!(
        r(&mut t, &apc("a=t,t=f,f=100,i=1", b"/etc/passwd")),
        "\x1b_Gi=1;EINVAL: unsupported medium\x1b\\"
    );
    assert_eq!(
        r(&mut t, &apc("a=t,t=s,f=100,i=1", b"/shm")),
        "\x1b_Gi=1;EINVAL: unsupported medium\x1b\\"
    );
    assert_eq!(
        r(&mut t, "\x1b_Ga=p,i=99\x1b\\"),
        "\x1b_Gi=99;ENOENT: image not found\x1b\\"
    );
    assert_eq!(
        r(&mut t, "\x1b_Ga=t,i=1,I=2\x1b\\"),
        "\x1b_Gi=1,I=2;EINVAL: image ID and number are mutually exclusive\x1b\\"
    );
    // q=1 只报错，q=2 什么都不报；没有 i、I 时不应答。
    assert_eq!(r(&mut t, &apc("a=t,f=32,s=1,v=1,i=1,q=1", &[0; 4])), "");
    assert_eq!(
        r(&mut t, &apc("a=t,f=32,i=1,q=1", &[0; 4])),
        "\x1b_Gi=1;EINVAL: dimensions required\x1b\\"
    );
    assert_eq!(r(&mut t, &apc("a=t,f=32,i=1,q=2", &[0; 4])), "");
    assert_eq!(r(&mut t, &apc("a=t,f=32,s=1,v=1", &[0; 4])), "");
    // 坏的控制数据、不认识的 action、别的 APC：都不 panic、不应答。
    assert_eq!(r(&mut t, "\x1b_Gi=x\x1b\\\x1b_Xjunk\x1b\\\x1b_G\x1b\\"), "");
    assert_eq!(r(&mut t, "\x1b_Ga=Q,i=1\x1b\\"), "");
}

#[test]
fn image_numbers_get_lowest_free_ids() {
    let mut t = term();
    replies(&mut t, &apc("a=t,f=32,s=1,v=1,i=2,q=2", &[0; 4]));
    // 只给 I 时取最小的空闲 id（和 kitty、libghostty 一样）；只给 i 也没有时才用隐式 id。
    let r = replies(&mut t, &apc("a=t,f=32,s=1,v=1,I=13", &[0; 4]));
    assert_eq!(r, "\x1b_Gi=1,I=13;OK\x1b\\");
    let r = replies(&mut t, &apc("a=t,f=32,s=1,v=1,I=13", &[0; 4]));
    assert_eq!(r, "\x1b_Gi=3,I=13;OK\x1b\\");
    // 按号码显示取最新的一张。
    assert_eq!(
        replies(&mut t, "\x1b_Ga=p,I=13\x1b\\"),
        "\x1b_Gi=3,I=13;OK\x1b\\"
    );
}

#[test]
fn placements_follow_scrolling_and_get_deleted() {
    let mut t = term();
    // 1×40 像素，每格 18 像素高 → 占 3 行，滚出去两行后还剩一行可见。
    replies(&mut t, &apc("a=t,f=32,s=1,v=40,i=1,q=2", &[0; 160]));
    replies(&mut t, "\x1b[2;1H\x1b_Ga=p,i=1,p=7,q=2\x1b\\");
    let first = snap(&mut t).images[0].row;
    assert_eq!(first, 1);
    // 滚两行：摆放跟着上移，damage.images 置位。
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    s.damage.clear();
    t.advance(b"\x1b[5;1H\n\n", Instant::now());
    t.snapshot(&mut s);
    assert!(s.damage.images);
    assert_eq!(s.images[0].row, -1);
    // 同一个 (i, p) 再摆一次是替换，不是新增。
    replies(&mut t, "\x1b[1;1H\x1b_Ga=p,i=1,p=7,q=2\x1b\\");
    assert_eq!(snap(&mut t).images.len(), 1);
    // 按光标所在格删。
    replies(&mut t, "\x1b[1;1H\x1b_Ga=d,d=c\x1b\\");
    assert!(snap(&mut t).images.is_empty());
    // d=I 连图片数据一起删。
    replies(&mut t, "\x1b_Ga=p,i=1,q=2\x1b\\");
    replies(&mut t, "\x1b_Ga=d,d=I,i=1\x1b\\");
    assert!(snap(&mut t).images.is_empty());
    assert_eq!(t.st.graphics.image_count(), 0);
    // ED 2 清掉屏幕上的摆放，再删掉没有摆放的图片；只有虚拟摆放的图片保留。
    replies(&mut t, &apc("a=t,f=32,s=1,v=1,i=1,q=2", &[0; 4]));
    replies(&mut t, &apc("a=t,f=32,s=1,v=1,i=2,q=2", &[0; 4]));
    replies(&mut t, &apc("a=t,f=32,s=1,v=1,i=3,q=2", &[0; 4]));
    replies(
        &mut t,
        "\x1b_Ga=p,i=1,q=2\x1b\\\x1b_Ga=p,U=1,i=3,q=2\x1b\\\x1b[2J",
    );
    assert!(snap(&mut t).images.is_empty());
    assert_eq!(t.st.graphics.image_count(), 1);
}

/// 同一个 id 重传替换图片，旧图的摆放按协议一起删掉。
#[test]
fn retransmit_drops_placements() {
    let mut t = term();
    let tx = apc("a=t,f=32,s=1,v=1,i=1,q=2", &[0; 4]);
    replies(&mut t, &format!("{tx}\x1b_Ga=p,i=1,q=2\x1b\\"));
    assert_eq!(snap(&mut t).images.len(), 1);
    replies(&mut t, &tx);
    assert!(snap(&mut t).images.is_empty());
    assert_eq!(t.st.graphics.image_count(), 1);
}

#[test]
fn delete_variants() {
    let mut t = term();
    replies(&mut t, &apc("a=t,f=32,s=1,v=1,i=1,q=2", &[0; 4]));
    replies(&mut t, &apc("a=t,f=32,s=1,v=1,i=2,q=2", &[0; 4]));
    let place = |t: &mut Terminal, at: &str, extra: &str| {
        replies(t, &format!("{at}\x1b_Ga=p,q=2,C=1,{extra}\x1b\\"));
    };
    let count = |t: &mut Terminal| snap(t).images.len();
    place(&mut t, "\x1b[1;1H", "i=1,z=5");
    place(&mut t, "\x1b[2;4H", "i=1,z=-3");
    place(&mut t, "\x1b[3;6H", "i=2");
    assert_eq!(count(&mut t), 3);
    replies(&mut t, "\x1b_Ga=d,d=z,z=-3\x1b\\");
    assert_eq!(count(&mut t), 2);
    replies(&mut t, "\x1b_Ga=d,d=x,x=6\x1b\\");
    assert_eq!(count(&mut t), 1);
    place(&mut t, "\x1b[4;1H", "i=2");
    replies(&mut t, "\x1b_Ga=d,d=y,y=4\x1b\\");
    assert_eq!(count(&mut t), 1);
    replies(&mut t, "\x1b_Ga=d,d=p,x=1,y=1\x1b\\");
    assert_eq!(count(&mut t), 0);
    place(&mut t, "\x1b[1;1H", "i=1");
    place(&mut t, "\x1b[1;5H", "i=2");
    replies(&mut t, "\x1b_Ga=d,d=r,x=2,y=2\x1b\\");
    assert_eq!(count(&mut t), 1);
    replies(&mut t, "\x1b_Ga=d\x1b\\");
    assert_eq!(count(&mut t), 0);
    assert_eq!(t.st.graphics.image_count(), 2, "小写只删摆放");
    // d=A 只删因为这次删了摆放而不再有摆放的图片：两张图已经没有摆放了，不动（和 libghostty 一样）。
    replies(&mut t, "\x1b_Ga=d,d=A\x1b\\");
    assert_eq!(t.st.graphics.image_count(), 2);
    place(&mut t, "\x1b[1;1H", "i=1");
    replies(&mut t, "\x1b_Ga=d,d=A\x1b\\");
    assert_eq!(
        t.st.graphics.image_count(),
        1,
        "第 1 张的摆放被删了，图跟着删"
    );
}

#[test]
fn scrollback_pruning_removes_placements() {
    let mut t = Terminal::new(TermConfig {
        scrollback_bytes: 1,
        ..config()
    });
    replies(&mut t, &apc("a=T,f=32,s=1,v=1,i=1,q=2,C=1", &[0; 4]));
    assert_eq!(t.st.graphics.placement_count(), 1);
    // 滚动很多行，锚点所在的行被修剪掉。
    let lines = "x\r\n".repeat(5000);
    t.advance(lines.as_bytes(), Instant::now());
    snap(&mut t);
    assert_eq!(t.st.graphics.placement_count(), 0);
}

/// RIS 之后，被修剪掉的行上的摆放照样删掉。复查发现：dfd817c 记下"上次修剪到哪一行"来跳过重复修剪，
/// RIS 时图片表是空的就不重置它，RIS 后行号从头开始，修剪一直提前返回，留下锚点已经不在的死摆放。
#[test]
fn pruning_after_ris_removes_placements() {
    let mut t = Terminal::new(TermConfig {
        scrollback_bytes: 4096,
        ..config()
    });
    let lines = |n: usize| (0..n).map(|i| format!("line {i}\r\n")).collect::<String>();
    let query = apc("a=q,i=1,f=32,s=1,v=1", &[0; 4]);
    t.advance(lines(5000).as_bytes(), Instant::now());
    // 任意一条图片命令都会先修剪。
    replies(&mut t, &query);
    t.advance(b"\x1bc", Instant::now());
    replies(&mut t, &apc("a=T,f=32,s=1,v=1,i=5,q=2,C=1", &[0; 4]));
    assert_eq!(t.st.graphics.placement_count(), 1);
    t.advance(lines(4500).as_bytes(), Instant::now());
    replies(&mut t, &query);
    assert_eq!(
        t.st.graphics.placement_count(),
        0,
        "锚点所在的行已经被修剪掉"
    );
}

/// 回归（M2 复查）：图片和摆放都在上限时，清屏、清 scrollback、各种删除和反复摆放，每块 64 KiB 的
/// 占锁都不能随摆放数增长。原先每条命令都扫全部摆放和图片，在上限下一块要 0.2–5 s。
#[test]
fn graphics_commands_at_the_caps_stay_fast() {
    // 4096 张 1×1 的图，每张摆两次（C=1，都在左上角）。
    let fill = |t: &mut Terminal, virt: bool| {
        let u = if virt { ",U=1" } else { "" };
        for i in 1..=4096 {
            replies(
                t,
                &apc(&format!("a=T,f=32,s=1,v=1,i={i},C=1,q=2{u}"), &[0; 4]),
            );
            replies(t, &format!("\x1b_Ga=p,i={i},p=2,C=1,q=2{u}\x1b\\"));
        }
        assert_eq!(t.st.graphics.placement_count(), 8192);
    };
    let fixed = |s: &'static str| move |_| s.to_string();

    // 虚拟摆放：清屏、清 scrollback、删除都删不掉它们，每条命令都得在不扫全表的前提下判断出来。
    let mut t = term();
    fill(&mut t, true);
    assert_chunks_cheap(&mut t, term(), "ED 2", fixed("\x1b[2J"));
    assert_chunks_cheap(&mut t, term(), "换行加 ED 3", fixed("\n\x1b[3J"));
    assert_chunks_cheap(&mut t, term(), "d=a", fixed("\x1b_Ga=d,d=a,q=2\x1b\\"));
    assert_chunks_cheap(
        &mut t,
        term(),
        "d=p",
        fixed("\x1b_Ga=d,d=p,x=1,y=1,q=2\x1b\\"),
    );
    assert_chunks_cheap(&mut t, term(), "d=Z", fixed("\x1b_Ga=d,d=Z,z=5,q=2\x1b\\"));
    assert_eq!(t.st.graphics.placement_count(), 8192);

    // 直接摆放都在左上角：在 alt screen 里清屏不能去看主屏的摆放；在别处按行、按格删，两个有序
    // 索引一看就知道这一行没有摆放，不用扫。
    let mut t = term();
    fill(&mut t, false);
    t.advance(b"\x1b[?1049h", Instant::now());
    assert_chunks_cheap(&mut t, term(), "alt 里 ED 2", fixed("\x1b[2J"));
    t.advance(b"\x1b[?1049l\x1b[3;10H", Instant::now());
    assert_chunks_cheap(&mut t, term(), "d=c", fixed("\x1b_Ga=d,d=c,q=2\x1b\\"));
    assert_chunks_cheap(
        &mut t,
        term(),
        "d=p",
        fixed("\x1b_Ga=d,d=p,x=9,y=3,q=2\x1b\\"),
    );
    assert_chunks_cheap(
        &mut t,
        term(),
        "d=q",
        fixed("\x1b_Ga=d,d=q,x=9,y=3,z=1,q=2\x1b\\"),
    );
    assert_chunks_cheap(&mut t, term(), "d=y", fixed("\x1b_Ga=d,d=y,y=3,q=2\x1b\\"));
    assert_chunks_cheap(
        &mut t,
        term(),
        "d=R",
        fixed("\x1b_Ga=d,d=R,x=9000,y=9999,q=2\x1b\\"),
    );
    // 按列、按 z 删没有索引，每条都扫一遍紧凑数组（release 下 8192 个摆放每块约 3–4 ms）。和空终端的
    // 耗时比值本来就有 debug 50–120、release 11–13 倍，比值判据分不清它和要防的退化，所以数扫过的项数：
    // 每条命令至多扫两遍（先数一遍，有命中才收集）。原来按墙钟判（debug 下 10 s），负载高时偶尔失败。
    let placements = t.st.graphics.placement_count() as u64;
    for (what, cmd) in [
        ("d=x", "\x1b_Ga=d,d=x,x=9,q=2\x1b\\"),
        ("d=z", "\x1b_Ga=d,d=z,z=5,q=2\x1b\\"),
    ] {
        let (b, n) = chunk(|_| cmd.to_string());
        let scanned = || crate::graphics::DENSE_SCANNED.with(|c| c.get());
        let before = scanned();
        t.advance(&b, Instant::now());
        let per_cmd = (scanned() - before) / n as u64;
        assert!(
            (placements..=2 * placements).contains(&per_cmd),
            "{what}：每条命令扫了 {per_cmd} 项，摆放 {placements} 个"
        );
    }
    assert_eq!(t.st.graphics.placement_count(), 8192);
    // 同一张图每次都换一个没用过的 p 摆放：摆放数一直在上限，每条都要淘汰最早的一个。每一轮的 p 都是
    // 新的（第 r 轮从 10000 + 3000r 起，每块约 2300 条），不然只有第一轮真的淘汰，后面几轮都是原地
    // 替换（复查：把淘汰改成线性扫描，原先的写法比值还是 2.0）。基准终端里也有这张图，命令一样长，
    // 但 p 不变，始终只有一个摆放：两边做的事一样，比值只反映摆放数是 8192 还是 1。原先的基准是空
    // 终端，a=p 找不到图直接返回，比值平时就有 20 多，debug、并行跑时超过过上限（64 次里 3 次 ≥30）。
    let mut base = term();
    replies(&mut base, &apc("a=t,f=32,s=1,v=1,i=1,q=2", &[0; 4]));
    assert_chunks_cheap_vs(
        &mut t,
        base,
        "每次换新 p 摆放（每次都淘汰）",
        |round, i| format!("\x1b_Ga=p,i=1,p={},C=1,q=2\x1b\\", 10000 + 3000 * round + i),
        |_| "\x1b_Ga=p,i=1,p=10000,C=1,q=2\x1b\\".to_string(),
    );
    assert_eq!(t.st.graphics.placement_count(), 8192);
    // 最后清屏，摆放连同没有摆放的图片一起删掉。
    t.advance(b"\x1b[2J", Instant::now());
    assert_eq!(t.st.graphics.placement_count(), 0);
    assert_eq!(t.st.graphics.image_count(), 0);
}

#[test]
fn unicode_placeholders() {
    use sotty_core::CellFlags;
    let mut t = term();
    // 40×18 的图做成虚拟摆放：4 列 × 1 行。
    replies(
        &mut t,
        &apc("a=t,f=32,s=40,v=18,i=42,q=2", &[0; 40 * 18 * 4]),
    );
    replies(&mut t, "\x1b_Ga=p,U=1,i=42,c=4,r=1,q=2\x1b\\");
    assert!(snap(&mut t).images.is_empty(), "虚拟摆放本身不显示");
    // 前景色 42（256 色）就是图片 id；第一格带行列变音符，后面三格靠推断。
    let row0 = '\u{0305}';
    let ph = "\u{10EEEE}";
    t.advance(
        format!("\x1b[38;5;42m{ph}{row0}{row0}{ph}{ph}{ph}\x1b[m").as_bytes(),
        Instant::now(),
    );
    let s = snap(&mut t);
    assert_eq!(s.images.len(), 1, "四格连成一段");
    let p = &s.images[0];
    assert_eq!(
        (p.row, p.col, p.cols, p.size_px, p.src.width),
        (0, 0, 4, (36, 16), 40)
    );
    assert!(
        s.rows[0].cells[..4]
            .iter()
            .all(|c| c.flags.contains(CellFlags::IMAGE_PLACEHOLDER))
    );
    assert!(
        !s.rows[0].cells[4]
            .flags
            .contains(CellFlags::IMAGE_PLACEHOLDER)
    );
    // 改列数会重写每一行：快照只在带 PLACEHOLDER 标记的行上找占位符，reflow 要把标记带过去。
    t.resize(GridSize {
        cols: 10,
        rows: 5,
        cell_width_px: 9,
        cell_height_px: 18,
    });
    let s = snap(&mut t);
    assert_eq!(s.images.len(), 1, "reflow 之后图片还在");
    assert_eq!(
        (s.images[0].row, s.images[0].col, s.images[0].cols),
        (0, 0, 4)
    );
}

#[test]
fn limits_evict_and_cap() {
    use sotty_core::ImagePolicy;
    let mut t = term();
    t.set_image_policy(ImagePolicy {
        max_total_bytes: 100,
        max_dimension: 50,
        ..ImagePolicy::default()
    });
    // 每张 64 字节：第二张进来时淘汰第一张。
    replies(&mut t, &apc("a=t,f=32,s=4,v=4,i=1,q=2", &[0; 64]));
    replies(&mut t, &apc("a=t,f=32,s=4,v=4,i=2,q=2", &[0; 64]));
    assert_eq!(t.st.graphics.image_count(), 1);
    assert_eq!(
        replies(&mut t, "\x1b_Ga=p,i=1\x1b\\"),
        "\x1b_Gi=1;ENOENT: image not found\x1b\\"
    );
    // 单张超过总上限。
    assert_eq!(
        replies(&mut t, &apc("a=t,f=32,s=6,v=6,i=3", &[0; 144])),
        "\x1b_Gi=3;EFBIG: image too large\x1b\\"
    );
    // 分块传输的累计大小在中途就截住。
    let chunk = format!("\x1b_Gm=1;{}\x1b\\", b64(&[0; 60]));
    let r = replies(
        &mut t,
        &format!(
            "\x1b_Ga=t,f=32,s=10,v=10,i=4,m=1;\x1b\\{}",
            chunk.repeat(10)
        ),
    );
    assert_eq!(r, "\x1b_Gi=4;EFBIG: image too large\x1b\\");
    // 同时进行的分块传输最多 4 个，多出来的挤掉最老的。
    for i in 10..20 {
        replies(&mut t, &format!("\x1b_Ga=t,f=32,s=1,v=1,i={i},m=1;\x1b\\"));
    }
    assert_eq!(
        replies(&mut t, &format!("\x1b_Gi=10,m=0;{}\x1b\\", b64(&[0; 4]))),
        "\x1b_Gi=10;EINVAL: dimensions required\x1b\\",
        "被挤掉的传输：最后一块当成一条新的、没有宽高的传输"
    );
    assert_eq!(
        replies(&mut t, &format!("\x1b_Gi=19,m=0;{}\x1b\\", b64(&[0; 4]))),
        "\x1b_Gi=19;OK\x1b\\"
    );
    // 关掉图片功能后什么都不做。
    t.set_image_policy(ImagePolicy {
        enabled: false,
        ..ImagePolicy::default()
    });
    assert_eq!(replies(&mut t, &apc("a=q,f=24,s=1,v=1,i=31", b"AAA")), "");
}

/// 回归（M2 审查问题 6）：端点落在宽字符右半格上不丢字；选区跟着 IL、DL、局部滚动走。
#[test]
fn selection_wide_edges_and_region_scrolls() {
    use sotty_core::{SelectOp, SelectionKind};
    let sel = |input: &str, a: (u16, u16), b: (u16, u16), kind, extra: &str| {
        let mut t = term();
        t.advance(input.as_bytes(), Instant::now());
        t.select(SelectOp::Start {
            point: ViewPoint { row: a.0, col: a.1 },
            kind,
        });
        t.select(SelectOp::Update {
            point: ViewPoint { row: b.0, col: b.1 },
        });
        t.advance(extra.as_bytes(), Instant::now());
        t.selection_text()
    };
    use SelectionKind::*;
    assert_eq!(
        sel("a中b", (0, 2), (0, 3), Char, "").as_deref(),
        Some("中b")
    );
    assert_eq!(sel("a中b", (0, 1), (0, 1), Char, "").as_deref(), Some("中"));
    assert_eq!(
        sel("a中b", (0, 0), (0, 1), Char, "").as_deref(),
        Some("a中")
    );
    assert_eq!(
        sel("a中b", (0, 2), (0, 2), Word, "").as_deref(),
        Some("a中b")
    );
    assert_eq!(
        sel("a中b\r\nx中y", (0, 2), (1, 2), Block, "").as_deref(),
        Some("中\n中")
    );
    let rows = "1\r\n2\r\n3\r\n4\r\n5";
    // 滚动区是第 2–4 行，内容上移一行：选中的 "3" 跟着到第 1 行。
    assert_eq!(
        sel(rows, (2, 0), (2, 0), Line, "\x1b[2;4r\x1b[4;1H\n").as_deref(),
        Some("3")
    );
    // 再多滚一行就移出了滚动区，选区作废。
    assert_eq!(
        sel(rows, (2, 0), (2, 0), Line, "\x1b[2;4r\x1b[4;1H\n\n"),
        None
    );
    // 滚动区从第 1 行开始时移出去的行进 scrollback，选区跟着进去，和整屏滚动一样。
    assert_eq!(
        sel(rows, (1, 0), (1, 0), Line, "\x1b[1;4r\x1b[4;1H\n\n").as_deref(),
        Some("2")
    );
    // IL 在 "2" 上面插一行：选区跟着下移。
    assert_eq!(
        sel(rows, (1, 0), (1, 0), Line, "\x1b[2;1H\x1b[L").as_deref(),
        Some("2")
    );
    // DL 删掉 "2" 上面一行：选区跟着上移。
    assert_eq!(
        sel(rows, (2, 0), (2, 0), Line, "\x1b[2;1H\x1b[M").as_deref(),
        Some("3")
    );
    // DL 删掉的正是选中的行：被推出滚动区，作废。
    assert_eq!(sel(rows, (4, 0), (4, 0), Line, "\x1b[1;1H\x1b[5M"), None);
    // 选区只有一头在动的那一段里：作废。
    assert_eq!(sel(rows, (0, 0), (3, 0), Line, "\x1b[3;1H\x1b[L"), None);
    // 动的那一段和选区不相交：不受影响。
    assert_eq!(
        sel(rows, (0, 0), (1, 0), Line, "\x1b[4;1H\x1b[L").as_deref(),
        Some("1\n2")
    );
}

/// 回归（M2 审查，kitty graphics）：持续发 1×1 的小图（每张 4 字节，字节上限拦不住），每批 64 KiB 的
/// 占锁时间不能随图片数增长；图片和摆放的个数也有上限。
#[test]
fn many_tiny_images_stay_fast() {
    let mut t = term();
    let one = apc("a=T,f=32,s=1,v=1,q=2", &[0; 4]);
    let mut batch = String::new();
    while batch.len() < 65000 {
        batch += &one;
    }
    let per_batch = batch.matches("\x1b_G").count();
    let feed = |t: &mut Terminal| {
        let start = Instant::now();
        t.advance(batch.as_bytes(), Instant::now());
        start.elapsed()
    };
    let mut sent = 0;
    while sent < 100_000 {
        feed(&mut t);
        sent += per_batch;
    }
    // 另一个终端刚到图片数上限，代表开头的批。
    let mut early_t = term();
    while early_t.st.graphics.image_count() < 4096 {
        feed(&mut early_t);
    }
    // 三个终端轮流各喂一批，取中位数：负载高时三边一起变慢，比值基本不变（原来先后量开头和最后的批，
    // 再加一个绝对上限，负载高时偶尔失败）。看两件事：发了 10 万张以后不比刚到上限时慢很多（原先是
    // O(n²)：开头几 ms，后面上秒）；到了上限也不比空终端慢很多，上限 30 同 `assert_chunks_cheap`。
    let (mut late, mut early, mut empty) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..10 {
        late.push(feed(&mut t));
        early.push(feed(&mut early_t));
        empty.push(feed(&mut term()));
        sent += per_batch;
    }
    let median = |mut v: Vec<Duration>| {
        v.sort();
        v[v.len() / 2]
    };
    let (late, early, empty) = (median(late), median(early), median(empty));
    assert!(
        late < early * 4 + Duration::from_millis(2),
        "占锁随图片数增长：刚到上限时 {early:?}，发了 {sent} 张以后 {late:?}"
    );
    let ratio = late.as_secs_f64() / empty.as_secs_f64().max(1e-6);
    assert!(
        ratio < 30.0,
        "上限下 {late:?}，空终端 {empty:?}，慢了 {ratio:.1} 倍"
    );
    assert!(t.st.graphics.image_count() <= 4096);
    assert!(t.st.graphics.placement_count() <= 8192);
    // 按号码、按 id 找图和最小空闲 id 在淘汰之后仍然对。
    let r = replies(&mut t, &apc("a=t,f=32,s=1,v=1,I=5", &[0; 4]));
    assert!(r.starts_with("\x1b_Gi="), "{r:?}");
    assert_eq!(replies(&mut t, "\x1b_Ga=p,I=5,C=1\x1b\\"), r);
}

/// 回归（M2 审查，kitty graphics）：进行中的分块传输合起来也受总上限约束，几个并发传输不能各攒一份。
#[test]
fn in_flight_chunks_share_the_byte_limit() {
    use sotty_core::ImagePolicy;
    let mut t = term();
    t.set_image_policy(ImagePolicy {
        max_total_bytes: 3000,
        ..ImagePolicy::default()
    });
    let text = "A".repeat(3000);
    for i in 1..=4 {
        replies(
            &mut t,
            &format!("\x1b_Ga=t,f=32,s=25,v=30,i={i},m=1,q=2;{text}\x1b\\"),
        );
        let (in_flight, limit) = t.st.graphics.in_flight_bytes();
        assert!(in_flight <= limit, "{in_flight} > {limit}");
    }
    // 还在的那个传输继续收、收完能用。
    let rest = "A".repeat(1000);
    let r = replies(&mut t, &format!("\x1b_Gi=4,m=0;{rest}\x1b\\"));
    assert_eq!(r, "", "q=2");
    assert_eq!(t.st.graphics.image_count(), 1);
}

/// 回归（A3 复查）：o=z 的分块传输边收边解，没收完的传输占着的是解压后的数据。几个传输合起来也不能超过
/// 总上限（原先只算 base64 文本，几 KB 的压缩数据就能让每个传输各占一份上限）。
#[test]
fn in_flight_zlib_transfers_share_the_byte_limit() {
    use sotty_core::ImagePolicy;
    let mut t = term();
    let max = 1 << 20;
    t.set_image_policy(ImagePolicy {
        max_total_bytes: max,
        ..ImagePolicy::default()
    });
    // 512×512 RGBA 正好是上限，全 0，压缩以后约 1 KB。
    let z = b64(&miniz_oxide::deflate::compress_to_vec_zlib(
        &vec![0; max],
        6,
    ));
    crate::graphics::OVERSHOOT.with(|o| o.set(0));
    for i in 1..=6 {
        let r = replies(
            &mut t,
            &format!("\x1b_Ga=t,f=32,s=512,v=512,o=z,i={i},m=1;{z}\x1b\\"),
        );
        assert_eq!(r, "");
        let (held, limit) = t.st.graphics.in_flight_bytes();
        assert!(held <= limit, "第 {i} 个：{held} > {limit}");
    }
    // 中途也不多占：放不下时解完一个输出缓冲就停下，挤掉别的传输再接着解。
    let over = crate::graphics::OVERSHOOT.with(|o| o.get());
    assert!(over <= crate::graphics::INFLATE_STEP, "多占了 {over}");
    // 最后开始的那个还在，收完能用。
    let r = replies(&mut t, "\x1b_Gi=6,m=0;\x1b\\");
    assert_eq!(r, "\x1b_Gi=6;OK\x1b\\");
    assert_eq!(t.st.graphics.image_bytes(6).map(|d| d.len()), Some(max));
}

/// 一张 1×1 的 PNG 头，后面补 0 到 `len` 字节（f=100 不看后面的内容）。
fn png_of_len(len: usize) -> Vec<u8> {
    let mut png = vec![
        0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 0, 0, 0, 13,
    ];
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0]);
    png.resize(len, 0);
    png
}

/// 分块传输解出来的累计正好等于总上限时收下，多一个字节时那一块报 EFBIG；文本累计（算上空白）正好等于
/// 文本上限时收下，多一个字节时报 EFBIG。第一块走一条 APC 边收边解时也一样。
#[test]
fn chunked_transfer_limits_are_inclusive() {
    use sotty_core::ImagePolicy;
    let policy = |max| ImagePolicy {
        max_total_bytes: max,
        ..ImagePolicy::default()
    };
    // 后续块（`feed_pending`）：解出来的累计。
    for (len, want) in [(3000, "OK"), (3001, "EFBIG: image too large")] {
        let mut t = term();
        t.set_image_policy(policy(3000));
        let png = png_of_len(len);
        let (a, b) = png.split_at(1500);
        replies(&mut t, &format!("\x1b_Ga=t,f=100,i=1,m=1;{}\x1b\\", b64(a)));
        let r = replies(&mut t, &format!("\x1b_Gi=1,m=0;{}\x1b\\", b64(b)));
        assert_eq!(r, format!("\x1b_Gi=1;{want}\x1b\\"), "{len} 字节");
    }
    // 第一块（`start_chunk`）解出来就超过总上限：当场报 EFBIG，不等收完。
    for (len, want) in [(3000, ""), (3001, "\x1b_Gi=1;EFBIG: image too large\x1b\\")] {
        let mut t = term();
        t.set_image_policy(policy(3000));
        let text = b64(&png_of_len(len));
        let r = replies(&mut t, &format!("\x1b_Ga=t,f=100,i=1,m=1;{text}\x1b\\"));
        assert_eq!(r, want, "第一块 {len} 字节");
    }
    // 后续块：文本累计（3000 字节的 base64 是 4000 个字符，文本上限 4008）。
    for (pad, want) in [(8, "OK"), (9, "EFBIG: image too large")] {
        let mut t = term();
        t.set_image_policy(policy(3000));
        let text = b64(&png_of_len(3000));
        let (a, b) = text.split_at(2000);
        replies(&mut t, &format!("\x1b_Ga=t,f=100,i=1,m=1;{a}\x1b\\"));
        let b = format!("{b}{}", " ".repeat(pad));
        let r = replies(&mut t, &format!("\x1b_Gi=1,m=0;{b}\x1b\\"));
        assert_eq!(r, format!("\x1b_Gi=1;{want}\x1b\\"), "补 {pad} 个空白");
    }
    // 第一块是一条超过 64 KiB 的 APC（`Stream::New` 的文本上限）：96 KiB 的 base64 是 131072 个字符，
    // 文本上限 131080。
    let max = 96 << 10;
    let png = png_of_len(max);
    for (pad, want) in [(8, "OK"), (9, "EFBIG: image too large")] {
        let mut t = term();
        t.set_image_policy(policy(max));
        let text = format!("{}{}", b64(&png), " ".repeat(pad));
        let mut r = replies(&mut t, &format!("\x1b_Ga=t,f=100,i=1,m=1;{text}\x1b\\"));
        r += &replies(&mut t, "\x1b_Gi=1,m=0;\x1b\\");
        let want = if want == "OK" {
            "\x1b_Gi=1;OK\x1b\\".to_string()
        } else {
            // 第一块报 EFBIG，最后那块当成新的、没有宽高的传输。
            format!("\x1b_Gi=1;{want}\x1b\\\x1b_Gi=1;EINVAL: dimensions required\x1b\\")
        };
        assert_eq!(r, want, "补 {pad} 个空白");
        let stored = t.st.graphics.image_bytes(1);
        assert_eq!(stored, (pad == 8).then_some(&png[..]));
    }
}

/// 解出来的超过总上限、数据已经丢掉以后，后面的 base64 照样检查：有非法字符时报的是 base64 非法，和整段
/// 一次解码时的先后一样。一条 APC 边收边解，每 64 KiB 交一次：控制数据加 `;` 15 字节，前两段交出
/// 131057 个字符（解出 98292 字节，超过 98000 的上限），非法字符在最后一段里。
#[test]
fn invalid_base64_after_the_limit_is_still_reported() {
    use sotty_core::ImagePolicy;
    for (tail, want) in [
        ("", "EFBIG: image too large"),
        ("!", "EINVAL: invalid data"),
    ] {
        let mut t = term();
        t.set_image_policy(ImagePolicy {
            max_total_bytes: 98_000,
            ..ImagePolicy::default()
        });
        let text = format!("{}{tail}AAA", "A".repeat(131_057));
        let r = replies(&mut t, &format!("\x1b_Ga=t,f=100,i=1;{text}\x1b\\"));
        assert_eq!(r, format!("\x1b_Gi=1;{want}\x1b\\"), "{tail:?}");
    }
}

/// 进行中的传输合起来超过总上限：后续块（一条超过 64 KiB、边收边解的 APC）让它超过的那个传输当场报
/// EFBIG 并作废，不挤别的；新开始的传输放不下时挤掉最老的。
#[test]
fn in_flight_limit_drops_the_growing_transfer_and_new_ones_evict() {
    use sotty_core::ImagePolicy;
    let mut t = term();
    t.set_image_policy(ImagePolicy {
        max_total_bytes: 100 << 10,
        ..ImagePolicy::default()
    });
    let start = |t: &mut Terminal, i: u32, n: usize| {
        let r = replies(
            t,
            &format!("\x1b_Ga=t,f=100,i={i},m=1;{}\x1b\\", b64(&png_of_len(n))),
        );
        assert_eq!(r, "", "开始第 {i} 个");
    };
    start(&mut t, 1, 40 << 10);
    start(&mut t, 2, 30 << 10);
    assert_eq!(t.st.graphics.in_flight_bytes().0, 70 << 10);
    // 第 1 个再收 60 KiB：和第 2 个合起来超过 100 KiB。
    let more = b64(&[0; 60 << 10]);
    assert_eq!(
        replies(&mut t, &format!("\x1b_Gi=1,m=1;{more}\x1b\\")),
        "\x1b_Gi=1;EFBIG: image too large\x1b\\"
    );
    assert_eq!(t.st.graphics.in_flight_bytes().0, 30 << 10, "只剩第 2 个");
    // 新开始的 80 KiB 放不下：挤掉第 2 个。
    start(&mut t, 3, 80 << 10);
    assert_eq!(t.st.graphics.in_flight_bytes().0, 80 << 10);
    assert_eq!(
        replies(&mut t, "\x1b_Gi=2,m=0;\x1b\\"),
        "\x1b_Gi=2;EINVAL: dimensions required\x1b\\",
        "第 2 个被挤掉了"
    );
    assert_eq!(
        replies(&mut t, "\x1b_Gi=3,m=0;\x1b\\"),
        "\x1b_Gi=3;OK\x1b\\"
    );
}

/// 上限 3000 字节时开始一个分块传输（第一块就是整张 `len` 字节的 PNG）。
fn start_png(t: &mut Terminal, i: u32, len: usize) {
    let r = replies(
        t,
        &format!("\x1b_Ga=t,f=100,i={i},m=1;{}\x1b\\", b64(&png_of_len(len))),
    );
    assert_eq!(r, "", "开始第 {i} 个");
}

/// 第 `i` 个分块传输收尾的应答：还在时是 OK，被挤掉了就当成没有宽高的新传输。
fn finish_png(t: &mut Terminal, i: u32) -> String {
    match replies(t, &format!("\x1b_Gi={i},m=0;\x1b\\")) {
        r if r == format!("\x1b_Gi={i};OK\x1b\\") => "OK".into(),
        r if r == format!("\x1b_Gi={i};EINVAL: dimensions required\x1b\\") => "挤掉了".into(),
        r => r,
    }
}

fn small_image_limit() -> Terminal {
    let mut t = term();
    t.set_image_policy(sotty_core::ImagePolicy {
        max_total_bytes: 3000,
        ..sotty_core::ImagePolicy::default()
    });
    t
}

/// 新传输放不下时从最老的挤起，挤到放得下为止。
#[test]
fn new_transfers_evict_the_oldest_until_they_fit() {
    let mut t = small_image_limit();
    start_png(&mut t, 1, 1000);
    start_png(&mut t, 2, 1000);
    start_png(&mut t, 3, 500);
    // 合起来 4500：挤掉第 1 个还有 3500，再挤掉第 2 个。
    start_png(&mut t, 4, 2000);
    assert_eq!(t.st.graphics.in_flight_bytes().0, 2500);
    let left: Vec<_> = (1..=4).map(|i| finish_png(&mut t, i)).collect();
    assert_eq!(left, ["挤掉了", "挤掉了", "OK", "OK"]);
}

/// 同一张图重新开始分块传输：旧的那个收完本来就要被替换，放不下时先挤它，不挤别的。
#[test]
fn restarting_a_transfer_evicts_its_old_one_first() {
    let mut t = small_image_limit();
    start_png(&mut t, 1, 1800);
    start_png(&mut t, 2, 900);
    // 合起来 3750：挤掉旧的第 2 个就放得下（2850），第 1 个留着。
    start_png(&mut t, 2, 1050);
    assert_eq!(t.st.graphics.in_flight_bytes().0, 2850);
    assert_eq!(finish_png(&mut t, 1), "OK");
    assert_eq!(finish_png(&mut t, 2), "OK");
    assert_eq!(t.st.graphics.image_bytes(2).map(|d| d.len()), Some(1050));
}

/// 新传输自己就超过总上限时，挤掉别的也放不下：直接报 EFBIG，进行中的传输不动。一条命令发完的和分块
/// 传输的第一块一样。
#[test]
fn a_transfer_over_the_limit_by_itself_evicts_nothing() {
    for more in [false, true] {
        let mut t = small_image_limit();
        start_png(&mut t, 1, 1000);
        let m = if more { ",m=1" } else { "" };
        let r = replies(
            &mut t,
            &format!("\x1b_Ga=t,f=100,i=2{m};{}\x1b\\", b64(&png_of_len(3001))),
        );
        assert_eq!(r, "\x1b_Gi=2;EFBIG: image too large\x1b\\", "m={more}");
        assert_eq!(finish_png(&mut t, 1), "OK", "m={more}");
    }
}

/// `o=z` 的新传输解压停在一块中途时，解出来的加上这一块还留着的压缩输入会超过总上限，但解出来的正好放得
/// 下：挤掉别的以后照样解完，不报 EFBIG（A3 复审，ac7 的探针）。长 APC 每 64 KiB 文本交一次（48 KiB 压缩
/// 输入），别的传输比这小时才碰得到，所以取 ac7 报错的那一段大小。数据压到一半左右，一块解不完一步。
#[test]
fn a_zlib_transfer_stopped_midway_evicts_and_fits() {
    // 512×512 RGBA 正好 1 MiB，每个字节只有 16 种值。
    let mut x = 1u32;
    let rgba: Vec<u8> = (0..1u32 << 20)
        .map(|_| {
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            (x >> 16) as u8 & 15
        })
        .collect();
    let z = b64(&miniz_oxide::deflate::compress_to_vec_zlib(&rgba, 6));
    for other in [34 << 10, 40 << 10, 46 << 10] {
        let mut t = term();
        t.set_image_policy(sotty_core::ImagePolicy {
            max_total_bytes: 1 << 20,
            ..sotty_core::ImagePolicy::default()
        });
        start_png(&mut t, 1, other);
        assert_eq!(
            replies(
                &mut t,
                &format!("\x1b_Ga=t,f=32,s=512,v=512,o=z,i=2;{z}\x1b\\")
            ),
            "\x1b_Gi=2;OK\x1b\\",
            "别的传输 {other} 字节"
        );
        assert_eq!(t.st.graphics.image_bytes(2), Some(&rgba[..]));
        assert_eq!(finish_png(&mut t, 1), "挤掉了");
    }
}

/// 不带编号的分块传输开始时，`pending_for` 会指向最后一个进行中的传输，但它不是要替换的旧传输：照常从
/// 最老的挤起。
#[test]
fn a_new_transfer_without_an_id_evicts_the_oldest() {
    let mut t = small_image_limit();
    start_png(&mut t, 1, 1000);
    start_png(&mut t, 2, 1000);
    let r = replies(
        &mut t,
        &format!("\x1b_Ga=t,f=100,m=1;{}\x1b\\", b64(&png_of_len(1500))),
    );
    assert_eq!(r, "");
    assert_eq!(finish_png(&mut t, 1), "挤掉了");
    assert_eq!(finish_png(&mut t, 2), "OK");
}

/// 一条命令发完的同一张图（m=0）不会替换进行中的旧传输，所以也不先挤它，照常从最老的挤起。
#[test]
fn a_whole_transfer_does_not_evict_its_chunked_namesake_first() {
    let mut t = small_image_limit();
    start_png(&mut t, 1, 1800);
    start_png(&mut t, 2, 900);
    let r = replies(
        &mut t,
        &format!("\x1b_Ga=t,f=100,i=2;{}\x1b\\", b64(&png_of_len(1050))),
    );
    assert_eq!(r, "\x1b_Gi=2;OK\x1b\\");
    assert_eq!(finish_png(&mut t, 1), "挤掉了");
    assert_eq!(finish_png(&mut t, 2), "OK");
}

/// 一条 APC 超过 `max_apc_bytes` 时整条静默丢掉，已经开始边收边解的也一样，之后的命令照常。分块传输的
/// 中间一块超长时，前面收到的那部分已经解进去、退不回来，整个传输作废。
#[test]
fn oversized_streamed_apc_is_dropped() {
    use sotty_core::ImagePolicy;
    let mut t = term();
    t.set_image_policy(ImagePolicy {
        max_total_bytes: 100 << 10,
        ..ImagePolicy::default()
    });
    let long = b64(&[0; 150 << 10]);
    assert_eq!(
        replies(
            &mut t,
            &format!("\x1b_Ga=t,f=32,s=160,v=240,i=1;{long}\x1b\\")
        ),
        ""
    );
    assert_eq!(t.st.graphics.image_count(), 0);
    assert_eq!(
        replies(&mut t, &apc("a=t,f=32,s=1,v=1,i=2", &[0; 4])),
        "\x1b_Gi=2;OK\x1b\\"
    );

    let first = b64(&[0; 3 << 10]);
    let r = replies(
        &mut t,
        &format!("\x1b_Ga=t,f=32,s=32,v=32,i=3,m=1;{first}\x1b\\"),
    );
    assert_eq!(r, "");
    assert_eq!(replies(&mut t, &format!("\x1b_Gi=3,m=1;{long}\x1b\\")), "");
    assert_eq!(
        replies(&mut t, &format!("\x1b_Gi=3,m=0;{first}\x1b\\")),
        "\x1b_Gi=3;EINVAL: dimensions required\x1b\\",
        "前面的传输作废：最后一块当成一条新的、没有宽高的传输"
    );
    assert_eq!(t.st.graphics.image_count(), 1);
}

/// 改成边收边解（`graphics/payload.rs`）之前 `load` 的做法：整段 base64 一次宽松解码，再
/// `decompress_to_vec_zlib_with_limit`，然后同样的校验。当参照，返回数据或应答里的错误。`max` 是图片
/// 总上限。
fn one_shot_load(
    medium: u8,
    format: u32,
    (w, h): (u32, u32),
    zlib: bool,
    text: &[u8],
    max: usize,
) -> Result<Vec<u8>, &'static str> {
    let policy = sotty_core::ImagePolicy::default();
    if medium != b'd' {
        return Err("EINVAL: unsupported medium");
    }
    let raw = crate::base64::lenient_reference(text).ok_or("EINVAL: invalid data")?;
    let channels = match format {
        24 => 3,
        32 => 4,
        100 => 0,
        _ => return Err("EINVAL: unsupported format"),
    };
    let expected = if channels > 0 {
        if w == 0 || h == 0 {
            return Err("EINVAL: dimensions required");
        }
        if w > policy.max_dimension || h > policy.max_dimension {
            return Err("EINVAL: dimensions too large");
        }
        Some(w as usize * h as usize * channels)
    } else {
        None
    };
    let bytes = if zlib {
        let limit = expected.unwrap_or(max).min(max);
        miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&raw, limit)
            .map_err(|_| "EINVAL: decompression failed")?
    } else {
        raw
    };
    if bytes.len() > max {
        return Err("EFBIG: image too large");
    }
    match expected {
        Some(n) if bytes.len() != n => Err("EINVAL: invalid data"),
        Some(_) => Ok(bytes),
        None => {
            let (pw, ph) =
                crate::graphics::Graphics::png_dimensions(&bytes).ok_or("EINVAL: invalid data")?;
            if pw > policy.max_dimension || ph > policy.max_dimension {
                return Err("EINVAL: dimensions too large");
            }
            Ok(bytes)
        }
    }
}

/// 边收边解和原来整段一次解的结果相同：随机的格式、尺寸、zlib（正常、截断、改坏、解出来超过声明的
/// 大小）、base64（夹着空白、`=`，偶尔有非法字符），一条 APC 发完或随机分块，再随机切开交给终端（有的
/// payload 超过 64 KiB，走一条 APC 边收边解的路径）。比应答和存下的数据。
///
/// 后 400 例把总上限调小（几 KB 到 150 KB），走到上限的几条路：一条 APC 超过 `max_apc_bytes` 整条
/// 静默丢掉；分块传输按原来 `start_chunk`、`continue_chunk` 的规则，文本累计超过上限、或者（不压缩时）
/// 解出来的累计超过总上限的那一块报 EFBIG，之后的块当成新的传输。
#[test]
fn incremental_image_decoding_matches_one_shot() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut rng = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n.max(1)
    };
    let (mut ok, mut streamed, mut dropped, mut efbig) = (0, 0, 0, 0);
    for case in 0..1000 {
        let small = case >= 600;
        let max = if small {
            [6_000, 20_000, 60_000, 150_000][rng(4) as usize]
        } else {
            sotty_core::ImagePolicy::default().max_total_bytes
        };
        // 和 `Graphics::max_apc_bytes`、`max_payload_text` 相同。
        let max_apc = max * 4 / 3 + 4096;
        let max_text = max.div_ceil(3) * 4 + 8;
        let format = [24, 32, 32, 100, 77][rng(5) as usize];
        let big = rng(if small { 2 } else { 5 }) == 0;
        let side = |r: u64| {
            if big {
                120 + r as u32 % 60
            } else {
                r as u32 % 40
            }
        };
        let (w, h) = match rng(20) {
            0 => (0, side(rng(100))),
            1 => (9000, 1),
            _ => (1 + side(rng(100)), 1 + side(rng(100))),
        };
        let channels = if format == 24 { 3 } else { 4 };
        let mut data: Vec<u8> = if format == 100 {
            let mut png = vec![
                0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 0, 0, 0, 13,
            ];
            png.extend_from_slice(b"IHDR");
            png.extend_from_slice(&w.to_be_bytes());
            png.extend_from_slice(&h.to_be_bytes());
            png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
            png
        } else {
            let n = w as usize * h as usize * channels;
            let n = (n.min(200_000) as i64 + [0, 0, 0, -1, 1][rng(5) as usize]).max(0);
            (0..n).map(|_| rng(4) as u8 * 60).collect()
        };
        let zlib = rng(3) == 0;
        if zlib {
            data = miniz_oxide::deflate::compress_to_vec_zlib(&data, 6);
            match rng(8) {
                0 if data.len() > 2 => {
                    data.truncate(data.len() - 1 - rng(data.len() as u64 / 2) as usize)
                }
                1 if !data.is_empty() => {
                    let i = rng(data.len() as u64) as usize;
                    data[i] ^= 1 << rng(8);
                }
                _ => {}
            }
        }
        let medium = if rng(30) == 0 { b'f' } else { b'd' };
        let mut text = crate::base64::encode(&data).into_bytes();
        for _ in 0..rng(4) {
            let at = rng(text.len() as u64 + 1) as usize;
            let c = match rng(20) {
                0 => b'!',
                1..=6 => b'=',
                _ => b"\n \r\t"[rng(4) as usize],
            };
            text.insert(at, c);
        }
        let id = 1 + case;
        let mut control = format!("a=t,f={format},s={w},v={h},i={id},t={}", medium as char);
        if zlib {
            control.push_str(",o=z");
        }
        let mut input = Vec::new();
        // 原来的规则下，分块传输在哪一块报 EFBIG。
        let mut efbig_at = None;
        let single = rng(2) == 0;
        if single {
            input.extend_from_slice(format!("\x1b_G{control};").as_bytes());
            input.extend_from_slice(&text);
            input.extend_from_slice(b"\x1b\\");
            streamed += usize::from(text.len() >= 64 << 10);
        } else {
            let mut rest = &text[..];
            let mut first = true;
            let mut sent = 0;
            let mut decodes = medium == b'd' && !zlib;
            loop {
                let most = if big { 90_000 } else { 300 }.min(max_apc - 100);
                let n = (1 + rng(most as u64) as usize).min(rest.len());
                sent += n;
                if efbig_at.is_none() && sent > max_text {
                    efbig_at = Some(sent);
                }
                // 解出来的不会超过文本的 3/4：接近上限时才拿参照解一次。前缀里有非法字符时不再解。
                if efbig_at.is_none() && decodes && sent * 3 / 4 > max {
                    match crate::base64::lenient_reference(&text[..sent]) {
                        Some(d) if d.len() > max => efbig_at = Some(sent),
                        Some(_) => {}
                        None => decodes = false,
                    }
                }
                let (part, tail) = rest.split_at(n);
                rest = tail;
                let more = u8::from(!rest.is_empty());
                let head = if first {
                    format!("\x1b_G{control},m={more};")
                } else {
                    format!("\x1b_Gi={id},m={more};")
                };
                first = false;
                input.extend_from_slice(head.as_bytes());
                input.extend_from_slice(part);
                input.extend_from_slice(b"\x1b\\");
                streamed += usize::from(part.len() >= 64 << 10);
                if rest.is_empty() {
                    break;
                }
            }
        }
        let mut t = term();
        if small {
            t.set_image_policy(sotty_core::ImagePolicy {
                max_total_bytes: max,
                ..sotty_core::ImagePolicy::default()
            });
        }
        let mut at = &input[..];
        while !at.is_empty() {
            let most = if rng(2) == 0 { 50 } else { 100_000 };
            let n = (1 + rng(most) as usize).min(at.len());
            t.advance(&at[..n], Instant::now());
            at = &at[n..];
        }
        let mut out = Vec::new();
        t.take_replies(&mut out);
        let what = format!(
            "第 {case} 例：上限 {max}，{control}，{} 字节 base64",
            text.len()
        );
        let out = String::from_utf8_lossy(&out);
        let stored = t.st.graphics.image_bytes(id as u32);
        if single && 2 + control.len() + text.len() > max_apc {
            assert_eq!(out, "", "{what}");
            assert_eq!(stored, None, "{what}");
            dropped += 1;
            continue;
        }
        if efbig_at.is_some() {
            // 之后的块当成新的传输：没有宽高，或者也超过上限，或者 base64 非法，都存不下来。
            let head = format!("\x1b_Gi={id};EFBIG: image too large\x1b\\");
            assert!(out.starts_with(&head), "{what}：{out:?}");
            for r in out[head.len()..].split_terminator("\x1b\\") {
                let msg = r.strip_prefix(&format!("\x1b_Gi={id};")).unwrap_or(r);
                assert!(
                    [
                        "EINVAL: dimensions required",
                        "EINVAL: invalid data",
                        "EFBIG: image too large"
                    ]
                    .contains(&msg),
                    "{what}：{out:?}"
                );
            }
            assert_eq!(stored, None, "{what}");
            efbig += 1;
            continue;
        }
        let want = one_shot_load(medium, format, (w, h), zlib, &text, max);
        let msg = match &want {
            Ok(_) => "OK",
            Err(e) => e,
        };
        assert_eq!(out, format!("\x1b_Gi={id};{msg}\x1b\\"), "{what}");
        assert_eq!(stored, want.as_deref().ok(), "{what}");
        ok += usize::from(want.is_ok());
        efbig += usize::from(msg.starts_with("EFBIG"));
    }
    assert!(ok > 200, "成功的只有 {ok} 例");
    assert!(streamed > 20, "边收边解的长 payload 只有 {streamed} 段");
    assert!(dropped > 10, "超过 APC 上限的只有 {dropped} 例");
    assert!(efbig > 40, "EFBIG 只有 {efbig} 例");
}

/// OSC 7 的主机名和路径一起更新：裸路径、空主机名时主机名清掉；被拒的 OSC 7 两个都不动。
#[test]
fn cwd_host_follows_accepted_osc7() {
    let mut t = term();
    let osc7 = |t: &mut Terminal, url: &str| {
        t.advance(format!("\x1b]7;{url}\x07").as_bytes(), Instant::now())
    };
    assert_eq!((t.cwd(), t.cwd_host()), (None, None));
    osc7(&mut t, "file://mac.local/Users/a");
    assert_eq!(
        (t.cwd(), t.cwd_host()),
        (Some("/Users/a"), Some("mac.local"))
    );
    osc7(&mut t, "/tmp/plain");
    assert_eq!(
        (t.cwd(), t.cwd_host()),
        (Some("/tmp/plain"), None),
        "裸路径清掉主机名"
    );
    osc7(&mut t, "kitty-shell-cwd://remote/srv");
    assert_eq!((t.cwd(), t.cwd_host()), (Some("/srv"), Some("remote")));
    osc7(&mut t, "file://bad\x1bhost/etc");
    assert_eq!(
        (t.cwd(), t.cwd_host()),
        (Some("/srv"), Some("remote")),
        "主机名带控制字符：整条拒收，原值保留"
    );
    osc7(&mut t, "file:///home/b");
    assert_eq!((t.cwd(), t.cwd_host()), (Some("/home/b"), None), "空主机名");
}

/// 选区的起点被 scrollback 修剪掉以后，选区还在：起点夹到最早一行的行首（libghostty 的做法）。
/// 两头都被修剪掉时剩下左上角一格。
#[test]
fn selection_survives_pruning_of_its_start() {
    use sotty_core::ViewportScroll;
    use sotty_core::{SelectOp, SelectionKind, ViewPoint};
    let mut t = Terminal::new(TermConfig {
        // 20 列时一页约 3000 行、480 KB：scrollback 留得下几页，起点和终点才会在不同的页上。
        scrollback_bytes: 2 << 20,
        ..config()
    });
    t.advance("old\r\n".repeat(20_000).as_bytes(), Instant::now());
    for i in 0..5 {
        t.advance(format!("\r\nrow{i}").as_bytes(), Instant::now());
    }
    // 起点选在最老的一行（视口滚到顶），终点在屏幕最后一行。
    t.scroll_viewport(ViewportScroll::Top);
    t.select(SelectOp::Start {
        point: ViewPoint { row: 0, col: 2 },
        kind: SelectionKind::Char,
    });
    t.scroll_viewport(ViewportScroll::Bottom);
    t.select(SelectOp::Update {
        point: ViewPoint { row: 4, col: 3 },
    });
    let (anchor, head) = {
        let sel = t.st.selection.unwrap();
        (sel.anchor.0, sel.head.0)
    };
    // 一行一行地输出，直到起点所在的行被修剪掉、终点还在。
    let mut n = 0;
    while t.st.screen().pages.first_stable() <= anchor {
        t.advance(format!("\r\nnew{n}").as_bytes(), Instant::now());
        n += 1;
        assert!(n < 10_000);
    }
    assert!(
        t.st.screen().pages.first_stable() <= head,
        "终点也被修剪了，换个尺寸"
    );
    assert!(t.has_selection());
    let text = t.selection_text().expect("选区还在");
    let first_row = |t: &Terminal| -> String {
        let first = t.st.screen().pages.first_stable();
        let text: String =
            t.st.with_row(first, |page, row| {
                page.cells(row)
                    .iter()
                    .map(|c| c.codepoint().unwrap_or(' '))
                    .collect()
            })
            .unwrap();
        text.trim_end().to_string()
    };
    let oldest = first_row(&t);
    assert!(
        text.starts_with(&oldest),
        "{text:?} 应该从最早一行 {oldest:?} 的行首开始"
    );
    assert!(text.ends_with("row4"), "{text:?}");

    // 终点也被修剪掉：两头都夹到最早一行的行首。
    while t.st.screen().pages.first_stable() <= head {
        t.advance("x\r\n".repeat(1000).as_bytes(), Instant::now());
    }
    assert!(t.has_selection());
    let first_char = first_row(&t).chars().next().map(String::from);
    assert_eq!(t.selection_text(), first_char, "剩下最早一行行首那一格");
}

/// 选词、选行的两端选的时候就定下，整个选区都被 scrollback 修剪掉以后两端都夹到最早一行的行首，只剩
/// 那一格，和 libghostty 一样（不再按最早一行重新扩展）。
#[test]
fn selection_pruned_away_keeps_one_cell() {
    use sotty_core::{SelectOp, SelectionKind, ViewPoint, ViewportScroll};
    for kind in [SelectionKind::Word, SelectionKind::Line] {
        let mut t = Terminal::new(TermConfig {
            scrollback_bytes: 2 << 20,
            ..config()
        });
        t.advance("old\r\n".repeat(20_000).as_bytes(), Instant::now());
        t.scroll_viewport(ViewportScroll::Top);
        t.select(SelectOp::Start {
            point: ViewPoint { row: 0, col: 1 },
            kind,
        });
        let row = t.st.selection.unwrap().anchor.0;
        while t.st.screen().pages.first_stable() <= row {
            t.advance("xyz\r\n".repeat(1000).as_bytes(), Instant::now());
        }
        // 最早一行可能还是 old，也可能是 xyz，看修剪到哪里。
        let first = t.st.screen().pages.first_stable();
        let oldest =
            t.st.with_row(first, |page, r| {
                page.cells(r)[0].codepoint().map(String::from)
            })
            .unwrap();
        assert!(oldest.is_some());
        assert_eq!(t.selection_text(), oldest, "{kind:?}");
    }
}

/// has_selection 不拼字符串，但每个阶段都要和 selection_text().is_some() 一致。
#[test]
fn has_selection_agrees_with_selection_text() {
    use sotty_core::{SelectOp, SelectionKind, ViewPoint};
    let mut t = Terminal::new(TermConfig {
        scrollback_bytes: 1,
        ..config()
    });
    let agree = |t: &Terminal, what: &str| {
        assert_eq!(
            t.has_selection(),
            t.selection_text().is_some(),
            "{what}: {:?}",
            t.selection_text()
        );
        t.has_selection()
    };
    let start = |t: &mut Terminal, row, col, kind| {
        t.select(SelectOp::Start {
            point: ViewPoint { row, col },
            kind,
        })
    };
    let update = |t: &mut Terminal, row, col| {
        t.select(SelectOp::Update {
            point: ViewPoint { row, col },
        })
    };
    t.advance(
        b"hello world\r\nsecond line that wraps around",
        Instant::now(),
    );
    assert!(!agree(&t, "没有选区"));
    start(&mut t, 0, 0, SelectionKind::Char);
    agree(&t, "只按下");
    update(&mut t, 1, 4);
    assert!(agree(&t, "拖出选区"));
    start(&mut t, 1, 3, SelectionKind::Line);
    assert!(agree(&t, "按行选，跨软换行"));
    start(&mut t, 0, 2, SelectionKind::Block);
    update(&mut t, 2, 6);
    assert!(agree(&t, "块选区"));
    t.advance(b"\x1b[?1049h", Instant::now());
    assert!(!agree(&t, "alt screen 里看主屏的选区"));
    start(&mut t, 0, 0, SelectionKind::Char);
    update(&mut t, 0, 3);
    agree(&t, "alt screen 里的选区");
    t.advance(b"\x1b[?1049l", Instant::now());
    agree(&t, "回到主屏");
    start(&mut t, 0, 0, SelectionKind::Char);
    update(&mut t, 4, 3);
    t.advance("x\r\n".repeat(5000).as_bytes(), Instant::now());
    agree(&t, "选区的行被修剪掉");
    start(&mut t, 1, 0, SelectionKind::Char);
    t.select(SelectOp::Clear);
    assert!(!agree(&t, "清掉"));
    start(&mut t, 1, 0, SelectionKind::Char);
    t.advance(b"\x1bc", Instant::now());
    agree(&t, "RIS");
}

/// 取走排队的事件，含 `Damage`。
fn drain(t: &mut Terminal) -> Vec<TermEvent> {
    let mut ev = Vec::new();
    t.drain_events(&mut ev);
    ev
}

/// 视口里每一行的文本（去掉行尾空白）。
fn screen_lines(t: &mut Terminal) -> Vec<String> {
    let s = snap(t);
    s.rows
        .iter()
        .map(|r| {
            let line: String = r.cells.iter().map(|c| c.ch).collect();
            line.trim_end().to_owned()
        })
        .collect()
}

#[test]
fn clear_to_start_keeps_the_cursor_row_on_top() {
    use sotty_core::{ClearOutcome, Color, SelectionKind};
    let mut t = term();
    t.advance(b"a\r\nb\r\nc\r\nd\r\ne\r\nf\r\ng", Instant::now());
    // 图片摆在第 0 行，光标停在 "e" 那一行（第 2 行）的第 1 列，画笔带背景色。
    replies(
        &mut t,
        &format!("\x1b[1;5H{}", apc("a=T,f=32,s=1,v=1,i=7", &[1; 4])),
    );
    // 第 8 张图只传输、没摆放：和 d=A 一样不删。
    replies(&mut t, &apc("a=t,f=32,s=1,v=1,i=8,q=2", &[1; 4]));
    t.advance(b"\x1b[3;2H\x1b[41m", Instant::now());
    select(&mut t, (0, 0), (4, 0), SelectionKind::Char);
    assert_eq!(t.history(), 2);
    snap(&mut t);
    drain(&mut t);

    assert_eq!(t.clear_to_start(), ClearOutcome::Cleared);
    assert_eq!(
        t.history(),
        0,
        "scrollback 清掉，光标行以上的行也不进 scrollback"
    );
    assert_eq!(t.cursor_state(), (1, 0, false), "光标行挪到第 0 行，列不变");
    assert_eq!(t.selection_text(), None);
    let ids: Vec<u32> = t.kitty_images().iter().map(|i| i.id).collect();
    assert_eq!(ids, [8], "摆放过的图片删掉，没摆放过的留着");
    assert!(drain(&mut t).contains(&TermEvent::Damage));
    let s = snap(&mut t);
    assert!(s.damage.full);
    assert!(s.images.is_empty());
    assert_eq!(screen_lines(&mut t), ["e", "f", "g", "", ""]);
    // 底部补的是默认空行，不带画笔的背景色。
    assert!(s.rows[4].cells.iter().all(|c| c.bg == Color::DEFAULT));
    // 之后的输出接着光标往下写。
    t.advance(b"\r\n\r\n\r\n\r\nh", Instant::now());
    assert_eq!(screen_lines(&mut t), ["e", "f", "g", "", "h"]);
    assert_eq!(t.history(), 0);
}

#[test]
fn clear_to_start_on_the_top_row_only_drops_scrollback() {
    use sotty_core::ClearOutcome;
    let mut t = term();
    t.advance(b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\x1b[Hx", Instant::now());
    assert_eq!(t.clear_to_start(), ClearOutcome::Cleared);
    assert_eq!(t.history(), 0);
    assert_eq!(t.cursor_state(), (1, 0, false));
    assert_eq!(screen_lines(&mut t), ["x", "4", "5", "6", "7"]);
}

#[test]
fn clear_to_start_at_a_prompt_clears_the_screen() {
    use sotty_core::ClearOutcome;
    // 输入区（133;B 之后）、提示符区（133;A 之后），以及提示符行上已经 133;C 进了输出：
    // 都算在提示符上。光标不在 133;A 那一行时（输入折到下一行、两行的提示符）只能靠光标的语义区
    // 判断；提示符正好写满一行时还处在 pending wrap，清屏后要去掉。
    let wrapped_input = format!("\x1b]133;A\x07$ \x1b]133;B\x07{}", "x".repeat(25));
    let full_prompt = format!("\x1b]133;A\x07{}", "p".repeat(20));
    for tail in [
        "\x1b]133;A\x07$ \x1b]133;B\x07ls",
        "\x1b]133;A\x07$ ",
        "\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]133;C\x07",
        &wrapped_input,
        "\x1b]133;A\x07line1\r\n> ",
        "\x1b]133;A\x07line1\r\n> \x1b]133;B\x07ls",
        &full_prompt,
    ] {
        let mut t = term();
        t.advance(b"1\r\n2\r\n3\r\n4\r\n5\r\nout\r\n", Instant::now());
        t.advance(tail.as_bytes(), Instant::now());
        let cursor = t.cursor_state();
        if tail == full_prompt {
            assert!(cursor.2, "写满一行的提示符应该停在 pending wrap");
        }
        assert_eq!(
            t.clear_to_start(),
            ClearOutcome::ClearedAtPrompt,
            "{tail:?}"
        );
        assert_eq!(screen_lines(&mut t), ["", "", "", "", ""], "{tail:?}");
        // 不像 ED 2 那样把提示符所在的屏幕推进 scrollback。
        assert_eq!(t.history(), 0, "{tail:?}");
        assert_eq!(t.cursor_state(), (cursor.0, cursor.1, false), "{tail:?}");
    }
    // 命令输出里（133;C 之后换了行）不算。
    let mut t = term();
    t.advance(
        b"\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]133;C\x07\r\nout",
        Instant::now(),
    );
    assert_eq!(t.clear_to_start(), ClearOutcome::Cleared);
    assert_eq!(screen_lines(&mut t), ["out", "", "", "", ""]);
}

/// 判断"在不在提示符上"的行标记，规则照 libghostty：在提示符或输入区里换行、折行到的行算续行；
/// 133;C 落在第 0 列时，这一行不再算提示符。
#[test]
fn prompt_rows_follow_libghostty() {
    use sotty_core::ClearOutcome;
    let outcome = |input: &str| {
        let mut t = term();
        t.advance(input.as_bytes(), Instant::now());
        t.clear_to_start()
    };
    // 续行：光标已经进了输出（133;C 不在第 0 列），但还停在两行提示符的第二行、或者折到下一行的
    // 输入上，这一行是提示符的续行。
    let wrapped = format!(
        "\x1b]133;A\x07$ \x1b]133;B\x07{}\x1b]133;C\x07",
        "x".repeat(25)
    );
    for input in [
        "\x1b]133;A\x07line1\r\n> \x1b]133;B\x07ls\x1b]133;C\x07",
        wrapped.as_str(),
    ] {
        assert_eq!(outcome(input), ClearOutcome::ClearedAtPrompt, "{input:?}");
    }
    // 133;C 落在第 0 列：fish 回车换行之后才发 133;C，那一行先被标成续行，要清掉；回到提示符行的
    // 第 0 列再发 133;C，提示符行的标记也清掉。不然宿主会往正在跑的命令里写 ^L。
    for input in [
        "\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07",
        "\x1b]133;A\x07$ ls\r\x1b]133;C\x07",
    ] {
        assert_eq!(outcome(input), ClearOutcome::Cleared, "{input:?}");
    }
    // 输出里换行不标续行。
    assert_eq!(
        outcome("\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]133;C\x07\r\nout\r\n"),
        ClearOutcome::Cleared
    );
    // 光标所在的行没有任何标记，只靠光标的语义区：只发 133;B 不发 A；在提示符区或输入区里用 CUP
    // 挪到别的行。上面的用例里光标行都带着续行标记，只看行标记、或者不算输入区，都测不出来。
    for input in [
        "out\r\n\x1b]133;B\x07ls",
        "\x1b]133;A\x07$ \x1b[4;3H",
        "\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b[4;3H",
    ] {
        let mut t = term();
        t.advance(input.as_bytes(), Instant::now());
        let (_, y, _) = t.cursor_state();
        let row = t.st.screen().row_index(y);
        assert!(
            !t.st.screen().pages.tail().rows[row]
                .flags
                .intersects(crate::storage::RowFlags::PROMPT_ROWS),
            "{input:?}：光标行不该有标记"
        );
        assert_eq!(
            t.clear_to_start(),
            ClearOutcome::ClearedAtPrompt,
            "{input:?}"
        );
    }
    // 续行不是提示符的起点：快照不报 PROMPT，跳转提示符也不停在这里。
    let mut t = term();
    t.advance(b"\x1b]133;A\x07line1\r\n> ", Instant::now());
    let s = snap(&mut t);
    assert!(s.rows[0].flags.contains(sotty_core::RowFlags::PROMPT));
    assert!(!s.rows[1].flags.contains(sotty_core::RowFlags::PROMPT));
}

/// 133;I 开始的输入区到行尾就结束：回车换行后光标回到输出区，⌘K 不再当成在提示符上；输入长到
/// 软折行不算行尾。
#[test]
fn input_ending_at_eol_returns_to_output() {
    use sotty_core::ClearOutcome;
    let long = "x".repeat(25);
    for (input, at_prompt) in [
        ("\x1b]133;A\x07$ \x1b]133;I\x07ls".to_string(), true),
        ("\x1b]133;A\x07$ \x1b]133;I\x07ls\r\n".to_string(), false),
        (
            "\x1b]133;A\x07$ \x1b]133;I\x07ls\r\nout\r\n".to_string(),
            false,
        ),
        (format!("\x1b]133;A\x07$ \x1b]133;I\x07{long}"), true),
        (format!("\x1b]133;A\x07$ \x1b]133;I\x07{long}\r\n"), false),
        // B 换成到 133;C 才结束的输入区。
        (
            "\x1b]133;A\x07$ \x1b]133;I\x07\x1b]133;B\x07ls\r\n".to_string(),
            true,
        ),
    ] {
        let mut t = term();
        t.advance(input.as_bytes(), Instant::now());
        assert_eq!(t.cursor_at_prompt(), at_prompt, "{input:?}");
        let expect = if at_prompt {
            ClearOutcome::ClearedAtPrompt
        } else {
            ClearOutcome::Cleared
        };
        assert_eq!(t.clear_to_start(), expect, "{input:?}");
    }
}

/// DECRC 不恢复 OSC 133 的语义区（libghostty 的 SavedCursor 里没有它）。
#[test]
fn restore_cursor_keeps_the_semantic_area() {
    let mut t = term();
    t.advance(
        b"out\x1b7\r\n\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b8",
        Instant::now(),
    );
    assert_eq!(t.cursor_state(), (3, 0, false));
    assert!(t.cursor_at_prompt(), "回到第 0 行，但还在输入区里");
    // 在 133;B 的输入区里保存，换成 133;I 以后恢复：恢复后仍然到行尾结束。
    let mut t = term();
    t.advance(
        b"\x1b]133;A\x07$ \x1b]133;B\x07\x1b7\x1b]133;I\x07\x1b[3;1H\x1b8ls\r\n",
        Instant::now(),
    );
    assert!(!t.cursor_at_prompt(), "133;I 的到行尾结束也不随 DECRC 变");
}

/// 133;A 先 fresh-line：光标不在第 0 列就回车换行，提示符从新的一行开始；pending wrap 时是硬换行。
#[test]
fn prompt_start_begins_a_fresh_line() {
    for (input, lines, cursor) in [
        ("out\x1b]133;A\x07$ ", ["out", "$"], (2, 1)),
        ("out\r\n\x1b]133;A\x07$ ", ["out", "$"], (2, 1)),
        ("\x1b]133;A\x07$ ", ["$", ""], (2, 0)),
    ] {
        let mut t = term();
        t.advance(input.as_bytes(), Instant::now());
        assert_eq!(screen_lines(&mut t)[..2], lines, "{input:?}");
        let (x, y, _) = t.cursor_state();
        assert_eq!((x, y), cursor, "{input:?}");
    }
    let mut t = term();
    let full = "x".repeat(20);
    t.advance(format!("{full}\x1b]133;A\x07$").as_bytes(), Instant::now());
    let s = snap(&mut t);
    assert!(!s.rows[0].flags.contains(sotty_core::RowFlags::WRAPPED));
    assert!(s.rows[1].flags.contains(sotty_core::RowFlags::PROMPT));
}

#[test]
fn clear_to_start_ignores_the_alt_screen() {
    use sotty_core::{ClearOutcome, SelectionKind};
    let mut t = term();
    t.advance(
        b"1\r\n2\r\n3\r\n4\r\n5\r\n6\x1b[?1049h\x1b[Hfull\r\nscreen",
        Instant::now(),
    );
    select(&mut t, (0, 0), (0, 3), SelectionKind::Char);
    snap(&mut t);
    drain(&mut t);
    assert_eq!(t.clear_to_start(), ClearOutcome::Ignored);
    assert_eq!(t.selection_text().as_deref(), Some("full"));
    assert_eq!(screen_lines(&mut t)[..2], ["full", "screen"]);
    assert!(drain(&mut t).is_empty());
    t.advance(b"\x1b[?1049l", Instant::now());
    assert_eq!(t.history(), 1, "主屏的 scrollback 也没动");
}

/// alt screen 没有 scrollback：滚出屏幕、还没删掉的行对选区不存在，选区的起点照修剪处理，夹到第 0 行
/// 行首（复查发现原先这些行最多留一页，选区还能选到看不见的内容）。
#[test]
fn alt_screen_selection_does_not_reach_scrolled_off_rows() {
    use sotty_core::SelectionKind;
    let mut t = term();
    t.advance(b"\x1b[?1049h\x1b[Ha\r\nb\r\nc\r\nd\r\ne", Instant::now());
    assert_eq!(
        select(&mut t, (0, 0), (1, 0), SelectionKind::Char).as_deref(),
        Some("a\nb")
    );
    t.advance(b"\r\nf", Instant::now());
    assert_eq!(t.selection_text().as_deref(), Some("b"));
    assert_eq!(t.history(), 0);
}

/// 有 scrollback 的主屏上，图片按锚点修剪：锚点所在的行被修剪掉，下半截还在 scrollback 里，也整张删掉，
/// 翻回顶部时不画，prune 之前的整份快照和摆放列表也不报它（复查员 ac7 指出的测试缺口：原先只测了
/// 没有 scrollback 的屏幕）。
#[test]
fn image_is_removed_once_its_anchor_row_is_pruned() {
    use sotty_core::{TerminalCore, ViewportScroll};
    let mut t = Terminal::new(TermConfig {
        scrollback_bytes: 1,
        ..config()
    });
    // 1×1 像素，用 r= 拉成 4000 行高（一页约 3000 行，按页修剪），锚在第 0 行。
    const H: u64 = 4000;
    replies(
        &mut t,
        &apc("a=T,f=32,s=1,v=1,c=1,r=4000,i=1,C=1,q=2", &[1; 4]),
    );
    assert_eq!(t.kitty_placements().len(), 1);
    // 逐行滚，直到第 0 行被修剪掉。
    let first = |t: &Terminal| t.st.primary.pages.first_stable();
    while first(&t) == 0 {
        t.advance(b"\x1b[5;1H\n", Instant::now());
    }
    assert!(first(&t) < H, "图的下半截还在 scrollback 里：{}", first(&t));
    t.scroll_viewport(ViewportScroll::Top);
    // 还没 prune：整份快照不改状态，也不能画出锚点已经修剪掉的图（复查员 ac7 的 review21 探针）。
    let mut full = RenderSnapshot::default();
    t.snapshot_full(&mut full);
    assert!(full.images.is_empty(), "prune 之前的整份快照");
    assert!(t.kitty_placements().is_empty(), "prune 之前的摆放列表");
    assert!(snap(&mut t).images.is_empty(), "翻回顶部也不画");
    assert_eq!(t.st.graphics.placement_count(), 0, "快照 prune 时删掉了");
}

/// 虚拟摆放（Unicode placeholder，U=1）不按锚点修剪：它画在哪里由 placeholder 字符决定，和锚点行无关
/// （复查员 ac7 的 review22 探针：原先把虚拟摆放也过滤掉，测试照样全过）。
#[test]
fn virtual_placement_survives_pruning_of_its_anchor_row() {
    let mut t = Terminal::new(TermConfig {
        scrollback_bytes: 1,
        ..config()
    });
    replies(
        &mut t,
        &apc("a=T,f=32,s=1,v=1,c=1,r=1,i=7,U=1,q=2", &[1; 4]),
    );
    let virt =
        |t: &Terminal| -> Vec<bool> { t.kitty_placements().iter().map(|p| p.is_virtual).collect() };
    assert_eq!(virt(&t), [true]);
    let first = |t: &Terminal| t.st.primary.pages.first_stable();
    while first(&t) == 0 {
        t.advance(b"\x1b[5;1H\n", Instant::now());
    }
    assert_eq!(virt(&t), [true], "锚点行修剪掉、prune 之前");
    let _ = snap(&mut t);
    assert_eq!(virt(&t), [true], "快照 prune 之后");
    assert_eq!(t.st.graphics.placement_count(), 1);
}

/// 只改格子像素（行列数不变）时，摆放的几何要马上按新尺寸重算，不能等下一次 prune：否则 prune 之前的
/// 整份快照还按旧的结束行查，和增量快照不一致（复查员 ac7 的 review22 探针）。
#[test]
fn cell_px_change_applies_to_images_before_prune() {
    use sotty_core::TerminalCore;
    let mut t = term();
    // 1×36 像素，不给 c/r：格高 18 时占 2 行，格高 3 时占 12 行。
    replies(&mut t, &apc("a=T,f=32,s=1,v=36,i=3,C=1,q=2", &[1; 144]));
    // 滚 6 行：按旧格高整张图已经滚出屏幕，按新格高下半截还在屏幕上。
    t.advance(b"\x1b[5;1H\n\n\n\n\n\n", Instant::now());
    assert!(snap(&mut t).images.is_empty());
    t.resize(GridSize {
        cols: 20,
        rows: 5,
        cell_width_px: 9,
        cell_height_px: 3,
    });
    let mut full = RenderSnapshot::default();
    t.snapshot_full(&mut full);
    let rows =
        |s: &RenderSnapshot| -> Vec<_> { s.images.iter().map(|p| (p.row, p.rows)).collect() };
    let inc = snap(&mut t);
    assert_eq!(rows(&full), rows(&inc), "整份快照和增量快照");
    assert_eq!(rows(&inc).len(), 1, "下半截还在屏幕上");
}

/// 没有 scrollback 的屏幕上（alt screen，或者主屏的 scrollback 设成 0），图片要整张滚出屏幕才删，
/// 还在屏幕上的下半截照画（差异清单 alt-image-scrolled-off）。修剪的三个入口都要按这个规则：快照、
/// 图片命令、ED 3（复查发现主屏 scrollback 为 0 时仍按锚点修剪，图的上沿一滚出去整张就没了）。
#[test]
fn image_without_scrollback_stays_until_fully_scrolled_off() {
    let alt = term();
    let no_scrollback = Terminal::new(TermConfig {
        scrollback_bytes: 0,
        ..config()
    });
    for (name, mut t, enter) in [
        ("alt screen", alt, "\x1b[?1049h\x1b[H"),
        ("主屏 scrollback 0", no_scrollback, "\x1b[H"),
    ] {
        // 1×54 像素，每格 9×18：占 1 列 3 行，锚在第 0 行。
        t.advance(enter.as_bytes(), Instant::now());
        replies(&mut t, &apc("a=T,f=32,s=1,v=54,i=9,C=1,q=2", &[1; 216]));
        let rows = |t: &mut Terminal| snap(t).images.iter().map(|p| p.row).collect::<Vec<_>>();
        assert_eq!(rows(&mut t), [0], "{name}");
        t.advance(b"\x1b[5;1H\n", Instant::now());
        assert_eq!(rows(&mut t), [-1], "{name}：滚出 1 行，下面 2 行还在屏幕上");
        // 图片命令和 ED 3 也会修剪，同样不能删。
        replies(&mut t, &apc("a=t,f=32,s=1,v=1,i=10,q=2", &[0; 4]));
        t.advance(b"\x1b[3J", Instant::now());
        assert_eq!(t.kitty_placements().len(), 1, "{name}");
        t.advance(b"\n", Instant::now());
        assert_eq!(rows(&mut t), [-2], "{name}");
        t.advance(b"\n", Instant::now());
        assert!(rows(&mut t).is_empty(), "{name}：整张滚出去了");
        assert!(t.kitty_placements().is_empty(), "{name}");
    }
}

/// reflow 随机差分顺带修掉的 VT 老问题（1a000bba），每处一条确定性用例：差分框架的 dump 看不到 spacer
/// head、续行标记这些细节，改回去时差分不一定报。
mod wrap_and_wide_fixes {
    use sotty_core::{CellFlags, Color};

    use super::*;

    fn sized(cols: u16, rows: u16) -> Terminal {
        let mut c = config();
        c.size.cols = cols;
        c.size.rows = rows;
        Terminal::new(c)
    }

    fn run(cols: u16, rows: u16, input: &str) -> Terminal {
        let mut t = sized(cols, rows);
        t.advance(input.as_bytes(), Instant::now());
        t
    }

    fn cell(t: &mut Terminal, y: usize, x: usize) -> sotty_core::Cell {
        let mut s = RenderSnapshot::default();
        t.snapshot_full(&mut s);
        s.rows[y].cells[x]
    }

    const BLUE: Color = Color::indexed(4);

    #[test]
    fn ascii_over_half_a_wide_char_clears_the_other_half_with_the_pen_bg() {
        // 盖掉后半格：前半格清成当前背景色。
        let mut t = run(20, 3, "中\x1b[1;2H\x1b[44mab");
        assert_eq!(cell(&mut t, 0, 0).bg, BLUE);
        // 写到宽字符前面一格为止、下一格是后半格：后半格清成当前背景色。
        let mut t = run(20, 3, "a中\x1b[1;2H\x1b[44mb");
        assert_eq!(cell(&mut t, 0, 2).bg, BLUE);
    }

    #[test]
    fn wide_over_half_a_wide_char_clears_the_other_half_with_the_pen_bg() {
        let mut t = run(20, 3, "中\x1b[1;2H\x1b[44m文");
        assert_eq!(cell(&mut t, 0, 0).bg, BLUE);
    }

    #[test]
    fn spacer_head_takes_the_pen() {
        let mut t = run(20, 3, &format!("\x1b[44m{}中", "a".repeat(19)));
        let c = cell(&mut t, 0, 19);
        assert!(c.flags.contains(CellFlags::LEADING_WIDE_SPACER));
        assert_eq!(c.bg, BLUE);
    }

    #[test]
    fn vs16_widening_at_the_edge_leaves_a_spacer_head_with_the_pen() {
        let mut t = run(
            20,
            3,
            &format!("\x1b[44m{}\u{2764}\u{fe0f}", "a".repeat(19)),
        );
        let c = cell(&mut t, 0, 19);
        assert!(c.flags.contains(CellFlags::LEADING_WIDE_SPACER));
        assert_eq!(c.bg, BLUE);
    }

    #[test]
    fn vs16_widening_over_a_wide_char_clears_it_with_the_pen_bg() {
        let mut t = run(20, 3, "a中\x1b[1;1H\x1b[44m\u{2764}\u{fe0f}");
        assert_eq!(cell(&mut t, 0, 2).bg, BLUE);
    }

    #[test]
    fn wide_at_the_edge_of_two_columns_unwraps_the_row_above() {
        // 2 列：中折到第 1 行，第 0 行行尾留 spacer head。在第 1 行最后一列写宽字符，盖掉了折下来的
        // 中的后半格，上一行的 spacer head 要清掉。
        let mut t = run(2, 3, "a中\x1b[2;2H文");
        assert!(
            !cell(&mut t, 0, 1)
                .flags
                .contains(CellFlags::LEADING_WIDE_SPACER)
        );
    }

    #[test]
    fn ech_at_a_wrapped_wide_char_clears_the_spacer_head_above() {
        let mut t = run(3, 3, "ab中\x1b[2;1H\x1b[X");
        assert!(
            !cell(&mut t, 0, 2)
                .flags
                .contains(CellFlags::LEADING_WIDE_SPACER)
        );
    }

    #[test]
    fn dch_at_a_wrapped_wide_char_clears_the_spacer_head_above() {
        let mut t = run(3, 3, "ab中\x1b[2;1H\x1b[P");
        assert!(
            !cell(&mut t, 0, 2)
                .flags
                .contains(CellFlags::LEADING_WIDE_SPACER)
        );
    }

    #[test]
    fn printing_past_the_edge_marks_the_continuation() {
        let t = run(5, 3, "abcdefg");
        assert!(!t.row_wrap_continuation(0));
        assert!(t.row_wrap_continuation(1));
    }

    #[test]
    fn el_ech_dch_end_the_wrap() {
        for erase in ["\x1b[K", "\x1b[2K", "\x1b[X", "\x1b[P"] {
            let t = run(5, 3, &format!("abcdefg\x1b[1;3H{erase}"));
            assert!(!t.row_wrap_continuation(1), "{erase:?}");
        }
        // 行尾的 spacer head 跟着清掉（EL 本身就清整段，这里只有 ECH、DCH 要靠它）。
        for erase in ["\x1b[X", "\x1b[P"] {
            let mut t = run(3, 3, &format!("ab中\x1b[1;1H{erase}"));
            assert!(
                !cell(&mut t, 0, 2)
                    .flags
                    .contains(CellFlags::LEADING_WIDE_SPACER),
                "{erase:?}"
            );
        }
    }

    #[test]
    fn shifted_rows_lose_wrap_and_spacer_heads() {
        // IL 把第 0、1 行往下挪：都不再是软换行或续行。SU、SD、RI、DL 走同一个函数。
        let t = run(5, 4, "abcdefg\x1b[1;1H\x1b[L");
        assert!(!t.row_wrap_continuation(2));
        let mut t = run(3, 4, "ab中\x1b[1;1H\x1b[L");
        let c = cell(&mut t, 1, 2);
        assert!(!c.flags.contains(CellFlags::LEADING_WIDE_SPACER));
    }

    #[test]
    fn lf_at_the_region_bottom_keeps_wrap() {
        // 滚动区第 2–4 行，长行从第 2 行折到第 3 行；LF 让滚动区上移一行，续行标记跟着行走。
        let t = run(5, 5, "\x1b[2;4r\x1b[2;1Habcdefg\x1b[4;1H\n");
        assert!(t.row_wrap_continuation(1));
    }

    #[test]
    fn ed2_pushes_into_scrollback_below_an_empty_prompt_row() {
        // 最后一个有文字的行之下是带 133;A 标记的空行：在提示符下按 ^L，内容要进 scrollback。
        let t = run(20, 4, "out\r\n\x1b]133;A\x07\x1b[2J");
        assert!(t.history() > 0);
        // 提示符行本身有文字：先看标记，照样算在提示符下。
        let t = run(20, 4, "out\r\n\x1b]133;A\x07$ \x1b[2J");
        assert!(t.history() > 0);
    }

    #[test]
    fn newline_into_a_prompt_row_replaces_its_mark() {
        // 第 1 行原来是 133;A 的行；光标回到第 0 行的提示符里换行，第 1 行改成提示符续行。
        let t = run(20, 4, "\r\n\x1b]133;A\x07$ \x1b[1;1H\x1b]133;A\x07$ \r\n");
        assert_eq!(t.row_prompt_marks(1), (false, true));
    }

    #[test]
    fn decset_1049_in_the_target_screen_still_saves_and_restores() {
        // 已经在主屏时 1049l 照样恢复光标。
        let mut t = run(20, 5, "\x1b[2;2H\x1b7\x1b[4;4H\x1b[?1049l");
        assert_eq!(snap(&mut t).cursor.point, ViewPoint { row: 1, col: 1 });
        // 已经在 alt screen 时 1049h 照样保存光标。
        let mut t = run(20, 5, "\x1b[?1049h\x1b[2;2H\x1b[?1049h\x1b[4;4H\x1b8");
        assert_eq!(snap(&mut t).cursor.point, ViewPoint { row: 1, col: 1 });
    }

    #[test]
    fn decset_1049_clears_with_the_alt_screen_pen() {
        // 第二次进 alt screen：清屏用的是 alt screen 上次留下的样式（蓝底），之后才拷主屏的光标。
        let mut t = run(20, 3, "\x1b[?1049h\x1b[44m\x1b[?1049l\x1b[m\x1b[?1049h");
        assert_eq!(cell(&mut t, 0, 0).bg, BLUE);
    }
}

/// 不 reflow 的 resize 把视口 pin 的列夹到最后一列（libghostty 相同，PL:2837-2839）。之后的 reflow
/// 本来也会按源行宽度夹（reflow.rs 的 `Writer::row`），所以差分测试看不出来，这里直接查。
#[test]
fn viewport_pin_column_clamped_without_reflow() {
    use sotty_core::ViewportScroll;
    let mut t = term();
    let size = |cols| GridSize {
        cols,
        rows: 5,
        cell_width_px: 9,
        cell_height_px: 18,
    };
    // 每行 30 个字，20 列时折成两行。
    let text: String = (0..20)
        .map(|i| format!("{i:02}{}\r\n", "x".repeat(28)))
        .collect();
    t.advance(text.as_bytes(), Instant::now());
    // 视口顶行停在一个续行上，变宽后它并进上一行，pin 的列是 20。
    t.scroll_viewport(ViewportScroll::Lines(3));
    t.resize(size(40));
    let pin = t.st.primary.viewport_pin();
    assert_eq!(pin.col, 20);
    // 关掉 DECAWM 再变窄：不 reflow，列夹到 9。
    t.advance(b"\x1b[?7l", Instant::now());
    t.resize(size(10));
    let clamped = t.st.primary.viewport_pin();
    assert_eq!((clamped.row, clamped.col), (pin.row, 9));
}

#[test]
fn prompt_cleared_on_resize_by_default() {
    let mut t = term();
    let size = |cols| GridSize {
        cols,
        rows: 5,
        cell_width_px: 9,
        cell_height_px: 18,
    };
    let row = |t: &mut Terminal, y: usize| -> String {
        let s = snap(t);
        let text: String = s.rows[y].cells.iter().map(|c| c.ch).collect();
        text.trim_end_matches([' ', '\0']).to_owned()
    };
    // Sotty 的 zsh 集成发不带参数的 133;A：没声明 redraw=，缺省按会重画处理，清掉提示符和输入。
    t.advance(
        b"out\r\n\x1b]133;A\x07$ \x1b]133;B\x07echo hi",
        Instant::now(),
    );
    t.resize(size(40));
    assert_eq!(row(&mut t, 0), "out");
    assert_eq!(row(&mut t, 1), "");
    // 光标回到命令输出里，再 resize 就不清。
    t.advance(b"\x1b]133;C\x07\r\nresult", Instant::now());
    t.resize(size(30));
    assert_eq!(row(&mut t, 2), "result");
}

/// 起点所在的行已经修剪掉的选区参加 resize：起点先夹到最早一行的行首再换算，resize 之后还在最早
/// 一行的行首（和画选区时的夹法一样）。
#[test]
fn pruned_selection_start_clamped_through_resize() {
    use sotty_core::ViewportScroll;
    use sotty_core::{SelectOp, SelectionKind, ViewPoint};
    let mut t = Terminal::new(TermConfig {
        scrollback_bytes: 2 << 20,
        ..config()
    });
    t.advance("old\r\n".repeat(20_000).as_bytes(), Instant::now());
    t.scroll_viewport(ViewportScroll::Top);
    t.select(SelectOp::Start {
        point: ViewPoint { row: 0, col: 2 },
        kind: SelectionKind::Char,
    });
    t.scroll_viewport(ViewportScroll::Bottom);
    t.select(SelectOp::Update {
        point: ViewPoint { row: 4, col: 3 },
    });
    let anchor = t.st.selection.unwrap().anchor.0;
    let mut n = 0;
    while t.st.screen().pages.first_stable() <= anchor {
        t.advance(format!("\r\nnew{n}").as_bytes(), Instant::now());
        n += 1;
        assert!(n < 10_000);
    }
    // 只改行数（不 reflow）和变窄（reflow）。变宽时每行占的字节多，reflow 之后又会修剪，起点再次落在
    // 修剪掉的行上，这里不比。
    for (cols, rows) in [(20, 8), (12, 8)] {
        t.resize(GridSize {
            cols,
            rows,
            cell_width_px: 9,
            cell_height_px: 18,
        });
        let first = t.st.screen().pages.first_stable();
        assert_eq!(t.st.selection.unwrap().anchor, (first, 0), "{cols}x{rows}");
    }
}

/// 快照里的光标形状和闪烁。
fn cursor_style(t: &mut Terminal) -> (CursorShape, bool) {
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    (snap.cursor.shape, snap.cursor.blinking)
}

/// 改默认形状，返回推出来的事件（去掉 Damage）。
fn set_default_shape(t: &mut Terminal, shape: CursorShape) -> Vec<TermEvent> {
    t.set_default_cursor_shape(shape);
    let mut ev = Vec::new();
    t.drain_events(&mut ev);
    ev.retain(|e| !matches!(e, TermEvent::Damage));
    ev
}

#[test]
fn default_cursor_shape_applies_until_program_sets_one() {
    use CursorShape::{Bar, Block, Underline};
    let mut t = term();
    assert_eq!(cursor_style(&mut t), (Block, false));
    // 程序没设过：立刻生效，推一次 CursorShapeChanged；一样的值不推。
    assert_eq!(
        set_default_shape(&mut t, Bar),
        [TermEvent::CursorShapeChanged]
    );
    assert_eq!(cursor_style(&mut t), (Bar, false));
    assert_eq!(set_default_shape(&mut t, Bar), []);
    // 程序设了就以程序为准，之后改默认值不影响，也不推事件。
    assert_eq!(events(&mut t, b"\x1b[3 q"), [TermEvent::CursorShapeChanged]);
    assert_eq!(cursor_style(&mut t), (Underline, true));
    assert_eq!(set_default_shape(&mut t, Block), []);
    assert_eq!(cursor_style(&mut t), (Underline, true));
    // DECSCUSR 0 回到默认形状、不闪，之后默认值的变化又会生效。
    events(&mut t, b"\x1b[0 q");
    assert_eq!(cursor_style(&mut t), (Block, false));
    assert_eq!(
        set_default_shape(&mut t, Underline),
        [TermEvent::CursorShapeChanged]
    );
    assert_eq!(cursor_style(&mut t), (Underline, false));
    // 程序设成和默认一样的形状也算设过。
    events(&mut t, b"\x1b[4 q");
    set_default_shape(&mut t, Bar);
    assert_eq!(cursor_style(&mut t), (Underline, false));
}

/// DECSCUSR 0 之后和刚启动、RIS 之后一样：默认形状，不闪。两种默认形状都看，之前闪和不闪都看。
#[test]
fn decscusr_0_returns_to_the_startup_cursor() {
    use CursorShape::{Bar, Block};
    for default in [Block, Bar] {
        let mut fresh = term();
        set_default_shape(&mut fresh, default);
        let startup = cursor_style(&mut fresh);
        assert_eq!(startup, (default, false));
        for before in ["\x1b[1 q", "\x1b[2 q", "\x1b[5 q", "\x1b[4 q"] {
            let mut t = term();
            set_default_shape(&mut t, default);
            events(&mut t, before.as_bytes());
            events(&mut t, b"\x1b[0 q");
            assert_eq!(cursor_style(&mut t), startup, "{default:?} {before:?}");
            events(&mut t, before.as_bytes());
            events(&mut t, b"\x1bc");
            assert_eq!(cursor_style(&mut t), startup, "RIS {default:?} {before:?}");
        }
    }
}

#[test]
fn soft_and_full_reset_return_to_default_cursor_shape() {
    use CursorShape::{Bar, Underline};
    for reset in [&b"\x1b[!p"[..], b"\x1bc"] {
        let mut t = term();
        set_default_shape(&mut t, Bar);
        events(&mut t, b"\x1b[3 q");
        events(&mut t, reset);
        assert_eq!(cursor_style(&mut t), (Bar, false), "{reset:?}");
        // 复位以后默认值的变化照常生效。
        set_default_shape(&mut t, Underline);
        assert_eq!(cursor_style(&mut t), (Underline, false), "{reset:?}");
    }
}

/// `SelectOp::Arm` 记下的起点跟着内容走：按下以后来了输出、滚了视口、reflow，第一个 `Update` 选的
/// 仍是按下时指着的字。
#[test]
fn armed_anchor_follows_content() {
    use sotty_core::{SelectOp, SelectionKind, ViewportScroll};
    let p = |row, col| ViewPoint { row, col };
    let arm = |t: &mut Terminal, row, col| {
        t.select(SelectOp::Arm {
            point: p(row, col),
            kind: SelectionKind::Char,
        })
    };
    // 输出两行：dd 从第 3 行上移到第 1 行。
    let mut t = term();
    t.advance(b"aa\r\nbb\r\ncc\r\ndd\r\nee", Instant::now());
    arm(&mut t, 3, 0);
    t.advance(b"\r\nff\r\ngg", Instant::now());
    t.select(SelectOp::Update { point: p(1, 1) });
    assert_eq!(t.selection_text().as_deref(), Some("dd"), "输出");
    // 往回滚两行：l5 从视口第 0 行下移到第 2 行。
    let mut t = term();
    let lines: String = (0..10).map(|i| format!("l{i}\r\n")).collect();
    t.advance(lines.trim_end().as_bytes(), Instant::now());
    arm(&mut t, 0, 0);
    t.scroll_viewport(ViewportScroll::Lines(2));
    t.select(SelectOp::Update { point: p(2, 1) });
    assert_eq!(t.selection_text().as_deref(), Some("l5"), "滚动");
    // 20 → 10 列：第 14 列的 e 折到第 1 行第 4 列。
    let mut t = term();
    t.advance(b"0123456789abcdef", Instant::now());
    arm(&mut t, 0, 14);
    t.resize(GridSize {
        cols: 10,
        ..config().size
    });
    t.select(SelectOp::Update { point: p(1, 5) });
    assert_eq!(t.selection_text().as_deref(), Some("ef"), "reflow");
}

/// 只 `Arm` 不 `Update`：不画、不能复制。`Clear` 和 `Start` 丢掉没生效的起点；Block 起点遇到列数
/// 变化丢掉，只改行数时留着。
#[test]
fn armed_anchor_is_not_a_selection_until_update() {
    use sotty_core::{SelectOp, SelectionKind};
    let p = |row, col| ViewPoint { row, col };
    let armed = |kind| {
        let mut t = term();
        t.advance(b"aa\r\nbb\r\ncc", Instant::now());
        t.select(SelectOp::Arm {
            point: p(0, 0),
            kind,
        });
        t
    };
    let mut t = armed(SelectionKind::Char);
    assert_eq!(snap(&mut t).selection, None);
    assert_eq!(t.selection_text(), None);
    assert!(!t.has_selection());
    t.select(SelectOp::Update { point: p(1, 1) });
    assert!(snap(&mut t).selection.is_some());
    assert_eq!(t.selection_text().as_deref(), Some("aa\nbb"));
    assert!(t.has_selection());

    let mut t = armed(SelectionKind::Char);
    t.select(SelectOp::Clear);
    t.select(SelectOp::Update { point: p(1, 1) });
    assert!(!t.has_selection(), "Clear 之后");

    let mut t = armed(SelectionKind::Char);
    t.select(SelectOp::Start {
        point: p(2, 0),
        kind: SelectionKind::Char,
    });
    t.select(SelectOp::Update { point: p(2, 1) });
    assert_eq!(t.selection_text().as_deref(), Some("cc"), "Start 换掉起点");

    let mut t = armed(SelectionKind::Block);
    t.resize(GridSize {
        rows: 6,
        ..config().size
    });
    t.select(SelectOp::Update { point: p(1, 1) });
    assert_eq!(t.selection_text().as_deref(), Some("aa\nbb"), "只改行数");
    let mut t = armed(SelectionKind::Block);
    t.resize(GridSize {
        cols: 15,
        ..config().size
    });
    t.select(SelectOp::Update { point: p(1, 1) });
    assert!(!t.has_selection(), "Block 遇到列数变化");
}

/// 宿主在 resize 之前算的点行号可能出界（5 行变 3 行后发来第 4 行）：夹到最后一行，快照和复制一致。
#[test]
fn select_point_past_last_row_is_clamped() {
    use sotty_core::{SelectOp, SelectionKind};
    let p = |row, col| ViewPoint { row, col };
    let mut t = term();
    t.advance(b"a\r\nb\r\nc\r\nd\r\ne", Instant::now());
    t.resize(GridSize {
        rows: 3,
        ..config().size
    });
    t.select(SelectOp::Start {
        point: p(0, 0),
        kind: SelectionKind::Char,
    });
    t.select(SelectOp::Update { point: p(4, 0) });
    let span = snap(&mut t).selection.expect("快照里有选区");
    assert_eq!(span.end, p(2, 0));
    assert_eq!(t.selection_text().as_deref(), Some("c\nd\ne"));
}

/// 没生效的起点所在的行被修剪掉、或被 ED 3 清掉时跟不住：之后的 `Update` 什么也不做（已生效的选区
/// 这时夹到最早一行，见 `selection.rs` 的 `selection_bounds`）。
#[test]
fn armed_anchor_dropped_when_its_row_is_gone() {
    use sotty_core::{SelectOp, SelectionKind};
    let p = |row, col| ViewPoint { row, col };
    let lines: String = (0..3100).map(|i| format!("\r\nx{i}")).collect();
    for kind in [
        SelectionKind::Char,
        SelectionKind::Line,
        SelectionKind::Word,
    ] {
        let mut t = Terminal::new(TermConfig {
            scrollback_bytes: 1,
            ..config()
        });
        t.advance(b"START\r\nb\r\nc", Instant::now());
        t.select(SelectOp::Arm {
            point: p(0, 0),
            kind,
        });
        t.advance(lines.as_bytes(), Instant::now());
        t.select(SelectOp::Update { point: p(4, 1) });
        assert!(!t.has_selection(), "修剪，{kind:?}");
        assert_eq!(t.selection_text(), None, "修剪，{kind:?}");
    }
    let mut t = term();
    t.advance(b"START\r\nb\r\nc\r\nd\r\ne", Instant::now());
    t.select(SelectOp::Arm {
        point: p(0, 0),
        kind: SelectionKind::Char,
    });
    t.advance(b"\r\nf\r\ng\r\nh\r\n\x1b[3J", Instant::now());
    t.select(SelectOp::Update { point: p(4, 1) });
    assert!(!t.has_selection(), "ED 3");
    assert_eq!(snap(&mut t).selection, None, "ED 3");
}

/// 没生效的起点跟着 IL、DL、局部滚动区里的 LF 走，和已生效的选区一样：被挪出动的那一段就丢掉。
#[test]
fn armed_anchor_follows_region_scrolls() {
    use sotty_core::{SelectOp, SelectionKind};
    let p = |row, col| ViewPoint { row, col };
    let after = |row, extra: &str, to: (u16, u16)| {
        let mut t = term();
        t.advance(b"a\r\nb\r\nSTART\r\nd\r\ne", Instant::now());
        t.select(SelectOp::Arm {
            point: p(row, 0),
            kind: SelectionKind::Char,
        });
        t.advance(extra.as_bytes(), Instant::now());
        t.select(SelectOp::Update {
            point: p(to.0, to.1),
        });
        t.selection_text()
    };
    // 滚动区是第 2–4 行，LF 到底部：START 从第 2 行上移到第 1 行。
    assert_eq!(
        after(2, "\x1b[2;4r\x1b[4;1H\n", (1, 4)).as_deref(),
        Some("START"),
        "局部滚动"
    );
    // IL 在第 1 行插一行：START 下移到第 3 行。
    assert_eq!(
        after(2, "\x1b[2;1H\x1b[L", (3, 4)).as_deref(),
        Some("START"),
        "IL"
    );
    // DL 删掉 START 那一行：丢掉。
    assert_eq!(after(2, "\x1b[3;1H\x1b[M", (3, 1)), None, "DL");
    // IL 把最后一行的 e 推出屏幕：丢掉。
    assert_eq!(after(4, "\x1b[1;1H\x1b[L", (3, 1)), None, "IL 推出底部");
}

// ---------------------------------------------------------------- measure_text

/// 宽 1000 列的终端，`measure_text` 的文字不会写到行尾。
fn wide_term() -> Terminal {
    let mut c = config();
    c.size.cols = 1000;
    Terminal::new(c)
}

/// 在第 0 行行首写 `text`（第 0 列不和左边连成簇），返回光标走了几列。
fn grid_columns(t: &mut Terminal, text: &str) -> usize {
    t.advance(b"\r\x1b[2K", Instant::now());
    t.advance(text.as_bytes(), Instant::now());
    let c = t.st.screen().cursor;
    c.x as usize + usize::from(c.pending_wrap)
}

/// 第 0 行前 `cols` 列各格的文本（含挂上去的码点），宽字符的右半格跳过。空格不跳过。
fn row0_cells(t: &mut Terminal, cols: usize) -> Vec<String> {
    let s = snap(t);
    let row = &s.rows[0];
    row.cells[..cols]
        .iter()
        .filter(|c| !c.flags.contains(sotty_core::CellFlags::WIDE_SPACER))
        .map(|c| {
            row.grapheme(c)
                .map_or_else(|| c.ch.to_string(), str::to_owned)
        })
        .collect()
}

/// `measure_text` 和"喂进终端读光标列"一致：在每个簇的结尾比一次列数，再比格子数，以及每格以哪个码点
/// 开头（簇切得对）。2027 开、关各一套。码点从容易出错的一批里挑（含空格，拼音的预编辑常带空格；含 BEL，
/// 控制字符夹在簇中间时不打断簇），四分之一从整个码点空间随机取。
#[test]
fn measure_text_matches_the_grid() {
    const POOL: &[char] = &[
        'a',
        ' ',
        '\x07',
        '1',
        '#',
        '\u{e9}',
        '\u{a0}',
        '\u{ad}',
        '\u{301}',
        '\u{308}',
        '\u{200d}',
        '\u{200c}',
        '\u{200b}',
        '\u{fe0e}',
        '\u{fe0f}',
        '\u{20e3}',
        '\u{2764}',
        '\u{26a0}',
        '\u{231a}',
        '\u{1f44d}',
        '\u{1f3fd}',
        '\u{1f468}',
        '\u{1f469}',
        '\u{1f467}',
        '\u{1f4bb}',
        '\u{1f3f3}',
        '\u{1f308}',
        '\u{1f1e8}',
        '\u{1f1f3}',
        '中',
        '文',
        'あ',
        '。',
        '！',
        '\u{1100}',
        '\u{1161}',
        '\u{11a8}',
        '한',
        '\u{115f}',
        '\u{e01}',
        '\u{e33}',
        '\u{e34}',
        '\u{915}',
        '\u{93f}',
        '\u{94d}',
        '\u{937}',
        '\u{2e3a}',
        '\u{18cd6}',
        '\u{17a4}',
        '\u{17d8}',
        '\u{600}',
    ];
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut rng = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let mut t = wide_term();
    let mut out = Vec::new();
    for clusters in [true, false] {
        let mode: &[u8] = if clusters {
            b"\x1b[?2027h"
        } else {
            b"\x1b[?2027l"
        };
        t.advance(mode, Instant::now());
        for _ in 0..3000 {
            let n = 1 + rng(8);
            let text: String = (0..n)
                .map(|_| {
                    loop {
                        if rng(4) != 0 {
                            break POOL[rng(POOL.len() as u64) as usize];
                        }
                        match char::from_u32(0xa0 + rng(0x10_ff60) as u32) {
                            Some(c) if !c.is_control() => break c,
                            _ => {}
                        }
                    }
                })
                .collect();
            t.measure_text(&text, &mut out);
            let what = format!(
                "2027 {}：{text:?} → {out:?}",
                if clusters { "开" } else { "关" }
            );
            let (mut start, mut cols) = (0, 0);
            for (k, c) in out.iter().enumerate() {
                assert!(c.end > start && text.is_char_boundary(c.end), "{what}");
                assert!(c.width <= 2 && (c.width > 0 || k == 0), "{what}");
                cols += c.width as usize;
                assert_eq!(grid_columns(&mut t, &text[..c.end]), cols, "{what}");
                start = c.end;
            }
            assert_eq!(start, text.len(), "{what}");
            let cols = grid_columns(&mut t, &text);
            let cells = row0_cells(&mut t, cols);
            let firsts: Vec<_> = out
                .iter()
                .scan(0, |s, c| Some((std::mem::replace(s, c.end), c)))
                .filter(|(_, c)| c.width > 0)
                .map(|(s, _)| text[s..].chars().next())
                .collect();
            let cell_firsts: Vec<_> = cells.iter().map(|s| s.chars().next()).collect();
            assert_eq!(firsts, cell_firsts, "{what}");
        }
    }
}

/// `docs/research/preedit-width.md` 不一致表里的每一行，以及常见的输入法文字：总宽和网格一致，也和
/// 表里记的网格宽度一致。2027 开时每个 emoji 序列是一个簇。
#[test]
fn measure_text_rows_from_the_preedit_research() {
    // （文字，2027 开时的列数，关时的列数，开时的簇数）
    let rows: &[(&str, usize, usize, usize)] = &[
        ("nihao", 5, 5, 5),
        ("你好。", 6, 6, 3),
        ("かな", 4, 4, 2),
        ("한글", 4, 4, 2),
        ("\u{1112}\u{1161}\u{11ab}", 2, 2, 1),
        ("e\u{301}", 1, 1, 1),
        // VS16 跟在没有 emoji 变体序列的码点后面：丢掉，不变宽。
        ("a\u{fe0f}", 1, 1, 1),
        ("\u{2764}\u{fe0f}", 2, 1, 1),
        ("\u{26a0}\u{fe0f}", 2, 1, 1),
        ("\u{2714}\u{fe0f}", 2, 1, 1),
        ("\u{2733}\u{fe0f}", 2, 1, 1),
        ("1\u{fe0f}\u{20e3}", 2, 1, 1),
        ("#\u{fe0f}\u{20e3}", 2, 1, 1),
        ("\u{231a}\u{fe0e}", 1, 2, 1),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 2, 6, 1),
        ("\u{1f3f3}\u{fe0f}\u{200d}\u{1f308}", 2, 3, 1),
        ("\u{1f1e8}\u{1f1f3}", 2, 4, 1),
        ("\u{1f44d}\u{1f3fd}", 2, 4, 1),
        ("\u{1f469}\u{1f3fd}\u{200d}\u{1f4bb}", 2, 6, 1),
        ("\u{1f1e8}", 2, 2, 1),
        ("中\u{200d}文", 4, 4, 2),
        ("\u{2e3a}", 2, 2, 1),
        // 控制字符夹在簇中间：网格里它不写字，前后照样连成一个簇。
        ("\u{2764}\x07\u{fe0f}", 2, 1, 1),
        ("\u{1f1e8}\x07\u{1f1f3}", 2, 4, 1),
    ];
    let mut t = wide_term();
    let mut out = Vec::new();
    for &(text, on, off, n) in rows {
        t.advance(b"\x1b[?2027h", Instant::now());
        t.measure_text(text, &mut out);
        let total = |out: &[sotty_core::TextCluster]| out.iter().map(|c| c.width as usize).sum();
        assert_eq!((total(&out), out.len()), (on, n), "2027 开：{text:?}");
        assert_eq!(grid_columns(&mut t, text), on, "2027 开，网格：{text:?}");
        t.advance(b"\x1b[?2027l", Instant::now());
        t.measure_text(text, &mut out);
        assert_eq!(total(&out), off, "2027 关：{text:?}");
        assert_eq!(grid_columns(&mut t, text), off, "2027 关，网格：{text:?}");
    }
}

/// 不占格子的码点并进前一个簇，在开头时自成宽 0 的簇；空文字没有簇；`out` 先清空。
#[test]
fn measure_text_zero_width_and_controls() {
    use sotty_core::TextCluster as C;
    let c = |end, width| C { end, width };
    let t = wide_term();
    let mut out = vec![c(9, 9)];
    t.measure_text("", &mut out);
    assert_eq!(out, []);
    t.measure_text("\u{301}a", &mut out);
    assert_eq!(out, [c(2, 0), c(3, 1)]);
    t.measure_text("\u{301}\x07\u{200b}", &mut out);
    assert_eq!(out, [c(6, 0)]);
    t.measure_text("a\x07\u{85}b", &mut out);
    assert_eq!(out, [c(4, 1), c(5, 1)]);
    // 2027 开：接不上的零宽码点（ZWSP）网格丢掉，后面的组合符仍接在 a 上。
    t.measure_text("a\u{200b}\u{301}", &mut out);
    assert_eq!(out, [c(6, 1)]);
    // VS16 跟在没有 emoji 变体序列的码点后面：丢掉，不变宽。
    t.measure_text("中\u{fe0f}", &mut out);
    assert_eq!(out, [c(6, 2)]);
}

/// CUB、BS 不开反向折行时停在左边距（xterm 的 CursorBack）；光标本来在左边距左边时可以走到第 1 列。
/// libghostty 不看左边距（差异清单 cub-left-margin）。
#[test]
fn cub_and_bs_stop_at_the_left_margin() {
    let mut t = term();
    replies(&mut t, "\x1b[?69h\x1b[3;8s");
    assert_eq!(replies(&mut t, "\x1b[1;5H\x1b[9D\x1b[6n"), "\x1b[1;3R");
    assert_eq!(replies(&mut t, "\x1b[2;3H\x08\x1b[6n"), "\x1b[2;3R", "BS");
    assert_eq!(
        replies(&mut t, "\x1b[1;12H\x1b[20D\x1b[6n"),
        "\x1b[1;3R",
        "右边距右边"
    );
    assert_eq!(
        replies(&mut t, "\x1b[1;2H\x1b[9D\x1b[6n"),
        "\x1b[1;1R",
        "左边距左边"
    );
    assert_eq!(
        replies(&mut t, "\x1b[?69l\x1b[1;5H\x1b[9D\x1b[6n"),
        "\x1b[1;1R",
        "?69 关"
    );
}

/// 反向折行（DECAWM 开着才算）：?45 只退进软换行接过来的上一行，?1045 不管软换行、在滚动区顶行绕到
/// 底行。pending wrap 的光标先抵掉一步。和 libghostty 的对照在 sotty-vt-difftest 的 margins.rs。
#[test]
fn reverse_wrap() {
    let mut t = term();
    let a25 = "a".repeat(25);
    assert_eq!(
        replies(&mut t, &format!("\x1b[?45h{a25}\x1b[10D\x1b[6n")),
        "\x1b[1;16R",
        "?45 退进软换行的上一行"
    );
    assert_eq!(
        replies(&mut t, "\x1bc\x1b[?45hab\r\n\x08\x1b[6n"),
        "\x1b[2;1R",
        "?45 上一行没折行就停"
    );
    assert_eq!(
        replies(&mut t, "\x1bc\x1b[?1045hab\r\n\x08\x1b[6n"),
        "\x1b[1;20R",
        "?1045 不管软换行"
    );
    assert_eq!(
        replies(&mut t, "\x1bc\x1b[?1045h\x08\x1b[6n"),
        "\x1b[5;20R",
        "?1045 从顶行绕到底行"
    );
    assert_eq!(
        replies(
            &mut t,
            &format!("\x1bc\x1b[?45h{a25}\x1b[?7l\x1b[2;1H\x08\x1b[6n")
        ),
        "\x1b[2;1R",
        "DECAWM 关着不反向折行"
    );
    let a20 = "a".repeat(20);
    assert_eq!(
        replies(&mut t, &format!("\x1bc\x1b[?45h{a20}\x08\x1b[6n")),
        "\x1b[1;20R",
        "pending wrap 抵掉一步"
    );
    assert_eq!(
        replies(&mut t, &format!("\x1bc{a20}\x08\x1b[6n")),
        "\x1b[1;19R",
        "不开反向折行时 pending wrap 只是清掉"
    );
    assert_eq!(
        replies(&mut t, "\x1bc\x1b[?45h\x1b[!p\x1b[?45$p\x1b[?1045$p"),
        "\x1b[?45;2$y\x1b[?1045;2$y",
        "DECSTR 复位"
    );
    // DECSTR 关掉 ?1045 以后，BS 在左边距停住，不退到上一行的右边距。
    assert_eq!(
        replies(
            &mut t,
            "\x1bc\x1b[?1045h\x1b[!p\x1b[?69h\x1b[3;8s\x1b[3;3H\x08\x1b[6n"
        ),
        "\x1b[3;3R",
        "DECSTR 之后 BS 停在左边距"
    );
    // 滚动区顶行在第 0 行下面、光标在第 0 行时，?1045 退到第 0 列就停，不往上绕。
    assert_eq!(
        replies(&mut t, "\x1bc\x1b[?1045h\x1b[3;5r\x1b[1;6H\x1b[999D\x1b[6n"),
        "\x1b[1;1R",
        "?1045 在滚动区上面的第 0 行"
    );
}

/// DECKPAM、DECKPNM（ESC =、ESC >）和 DECNKM（?66）是同一个状态：哪个打开的，按键编码都用应用模式，
/// DECRQM ?66 都报 1；DECSTR、RIS 都复位它。
#[test]
fn keypad_application_is_one_state() {
    let mut t = term();
    assert!(!t.key_modes().keypad_app);
    replies(&mut t, "\x1b[?66h");
    assert!(t.key_modes().keypad_app, "?66h");
    replies(&mut t, "\x1b>");
    assert!(!t.key_modes().keypad_app, "ESC >");
    assert_eq!(replies(&mut t, "\x1b=\x1b[?66$p"), "\x1b[?66;1$y", "ESC =");
    assert!(t.key_modes().keypad_app);
    replies(&mut t, "\x1b[!p");
    assert!(!t.key_modes().keypad_app, "DECSTR");
    replies(&mut t, "\x1b=\x1bc");
    assert!(!t.key_modes().keypad_app, "RIS");
}

/// DECSTR 复位 ?12；?1048 记下开关，DECRQM 照它报。都和 libghostty 一样（sotty-vt-difftest 的
/// decrqm.rs 也比，但那要开 ghostty feature）。
#[test]
fn decstr_resets_12_and_1048_reports_its_state() {
    let mut t = term();
    assert_eq!(
        replies(&mut t, "\x1b[?12h\x1b[!p\x1b[?12$p"),
        "\x1b[?12;2$y"
    );
    assert_eq!(replies(&mut t, "\x1b[?1048h\x1b[?1048$p"), "\x1b[?1048;1$y");
    assert_eq!(replies(&mut t, "\x1b[?1048l\x1b[?1048$p"), "\x1b[?1048;2$y");
}

/// 活动区第 0 行的文字，没写过的格子算空格，去掉行尾空格。
fn row0_line(t: &mut Terminal) -> String {
    let s = snap(t);
    let line: String = s.rows[0]
        .cells
        .iter()
        .map(|c| if c.ch == '\0' { ' ' } else { c.ch })
        .collect();
    line.trim_end().to_owned()
}

/// 字符保护（DECSCA、SPA）：哪些擦除跳过受保护的格子，保护什么时候失效。屏幕内容由 difftest 对照
/// libghostty，这里不开 ghostty feature 也能跑。
#[test]
fn character_protection() {
    for (input, line, why) in [
        (
            "ab\x1b[1\"qcd\x1b[0\"qef\x1b[?2J",
            "  cd",
            "DECSED 跳过 DECSCA 保护的格子",
        ),
        ("ab\x1b[1\"qcd\x1b[0\"qef\x1b[2J", "", "ED 不看 DECSCA"),
        ("\x1b[1\"qab\x1b[0\"qcdef\x1b[1;2H\x1b[?K", "ab", "DECSEL"),
        (
            "ab\x1b[1\"qcd\x1b[0\"qef\x1b[H\x1b[9X",
            "",
            "ECH 不看 DECSCA",
        ),
        ("ab\x1bVcd\x1bWef\x1b[2J", "  cd", "SPA 之后 ED 也跳过"),
        (
            "ab\x1bVcd\x1bWef\x1b[1;2H\x1b[K",
            "a cd",
            "SPA 之后 EL 也跳过",
        ),
        (
            "ab\x1bVcd\x1bWef\x1b[H\x1b[9X",
            "  cd",
            "SPA 之后 ECH 也跳过",
        ),
        ("\x1bVab\x1bW\x1b[!p\x1b[2J", "", "DECSTR 关掉 SPA 的模式"),
        ("\x1b[1\"q\x1b[!pab\x1b[?2J", "", "DECSTR 关掉 DECSCA"),
        (
            "\x1bVab\x1bW\x1b[1\"qcd\x1b[0\"q\x1b[2J",
            "",
            "DECSCA 把模式换回 DEC，ED 不再跳过",
        ),
        (
            "\x1b[1\"q\x1b7\x1b[0\"q\x1b8ab\x1b[?2K",
            "ab",
            "DECSC 存保护属性",
        ),
        (
            "\x1b[3\"qab\x1b[1;1\"qcd\x1b[?2J",
            "",
            "DECSCA 的参数无效时忽略",
        ),
        (
            "\x1bV中\x1bW\x1b[1;2H\x1b[X",
            "",
            "ECH 从宽字符的右半格开始，受保护的宽字符也两格都清",
        ),
    ] {
        let mut t = term();
        replies(&mut t, input);
        assert_eq!(row0_line(&mut t), line, "{why}: {input:?}");
    }
    let mut t = term();
    replies(&mut t, "a\x1b[1\"qb\x1b[0\"qc\x1bVd\x1bWe");
    assert_eq!(t.row_protected(0)[..5], [false, true, false, true, false]);
    // DECSED 清光标下面的行时只清没受保护的格子，行的属性留着：第 1 行还是软换行，第 2 行还是续行
    // （libghostty 的 clearRows）。光标所在的第 0 行走 EL，软换行照常去掉。
    let mut t = term();
    replies(
        &mut t,
        &format!("\x1b[1\"q\n{}\x1b[H\x1b[?J", "x".repeat(25)),
    );
    assert!(
        snap(&mut t).rows[1]
            .flags
            .contains(sotty_core::RowFlags::WRAPPED)
    );
    let row = t.st.screen().row_index(2);
    assert!(
        t.st.screen().pages.tail().rows[row]
            .flags
            .contains(crate::storage::RowFlags::WRAP_CONT)
    );
}

/// XTSAVE、XTRESTORE（`CSI ? Pm s`、`CSI ? Pm r`），照 libghostty（sotty-vt-difftest 的 decrqm.rs 对照）。
#[test]
fn xtsave_xtrestore() {
    for (input, reply, why) in [
        (
            "\x1b[?7s\x1b[?7l\x1b[?7r\x1b[?7$p",
            "\x1b[?7;1$y",
            "恢复成存的开",
        ),
        (
            "\x1b[?7l\x1b[?7s\x1b[?7h\x1b[?7r\x1b[?7$p",
            "\x1b[?7;2$y",
            "恢复成存的关",
        ),
        (
            "\x1b[?25l\x1b[?25r\x1b[?25$p",
            "\x1b[?25;1$y",
            "没存过的恢复成默认值",
        ),
        (
            "\x1b[?2027l\x1b[?2027r\x1b[?2027$p",
            "\x1b[?2027;1$y",
            "?2027 的默认值是开",
        ),
        (
            "\x1b[?66h\x1b[?66s\x1b[!p\x1b[?66r\x1b[?66$p",
            "\x1b[?66;1$y",
            "DECSTR 不清存的值",
        ),
        (
            "\x1b[?66h\x1b[?66s\x1bc\x1b[?66r\x1b[?66$p",
            "\x1b[?66;2$y",
            "RIS 清掉存的值",
        ),
        (
            "\x1b[?7;4;25s\x1b[?7l\x1b[?25l\x1b[?8;7;25r\x1b[?25$p",
            "\x1b[?25;1$y",
            "多个参数，不认识的跳过",
        ),
        (
            "\x1b[?1049h\x1b[?1049s\x1b[?1049l\x1b[?1049r\x1b[?1049$p",
            "\x1b[?1049;1$y",
            "恢复 1049 回到 alt screen",
        ),
        (
            "\x1b[?1047h\x1b[?1049s\x1b[?1047l\x1b[?1049r\x1b[?1047$p",
            "\x1b[?1047;1$y",
            "47、1047、1049 存的是在不在 alt screen",
        ),
        (
            "\x1b[3;5H\x1b7\x1b[?1048s\x1b[H\x1b[?1048r\x1b[6n",
            "\x1b[3;5R",
            "恢复没存过的 1048（关）就是恢复光标",
        ),
        (
            "\x1b[2;4r\x1b[?6h\x1b[?6s\x1b[?6l\x1b[5;5H\x1b[?6r\x1b[6n",
            "\x1b[1;1R",
            "恢复 DECOM 也回原点",
        ),
    ] {
        let mut t = term();
        assert_eq!(replies(&mut t, input), reply, "{why}: {input:?}");
    }
}

/// BS 的快路径（没有左边距、没开反向折行）也要清 pending wrap：写满一行再 BS，下一个字写在倒数第二列，
/// 不折到下一行。以前只有 margins 的随机差分抓得到（ac7 的 F1）。
#[test]
fn backspace_clears_pending_wrap() {
    let mut t = term();
    let a20 = "a".repeat(20);
    assert_eq!(replies(&mut t, &format!("{a20}\x08X\x1b[6n")), "\x1b[1;20R");
    assert_eq!(row0_line(&mut t), format!("{}Xa", "a".repeat(18)));
}

/// 左右边距切开带超链接的宽字符：两半改成空的窄格，链接位和旁表里的项一起去掉（empty_half）。屏幕上
/// 看不出链接位有没有清掉，只有内部约定检查（格子的链接位和旁表一一对应）查得出来。
#[test]
fn margin_split_wide_link_keeps_side_tables_consistent() {
    let mut t = term();
    replies(
        &mut t,
        "\x1b]8;;http://a\x1b\\中中中中\x1b]8;;\x1b\\\x1b[?69h\x1b[4;7s\x1b[1;4H\x1b[L",
    );
    t.check_invariants(true);
    // 切开的两半成了空的窄格，链接也去掉（差异清单 margin-split-wide-drops-link）。
    let link = |t: &Terminal, row, col| t.hit_test(ViewPoint { row, col }).hyperlink.is_some();
    assert!(link(&t, 0, 0));
    for (row, col) in [(0, 2), (0, 7), (1, 3), (1, 6)] {
        assert!(!link(&t, row, col), "({row}, {col}) 还有链接");
    }
}
