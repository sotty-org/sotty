//! 各测试共用的手写用例。

#![allow(dead_code)]

pub const COLS: u16 = 20;
pub const ROWS: u16 = 6;

/// 手写的小用例：(名字, 字节)。
pub const CASES: &[(&str, &[u8])] = &[
    // DCH 的边界照 libghostty 的 splitCellBoundary：只拆开被切成两半的宽字符（复查发现，原先删掉
    // 宽字符前面的字符时宽字符跟着没了）。
    ("dch_before_cjk", "a中\r\x1b[P".as_bytes()),
    ("dch_before_cjk_cup", "a中x\x1b[H\x1b[P".as_bytes()),
    ("dch_two_before_cjk", "ab中\x1b[H\x1b[2P".as_bytes()),
    ("dch_before_emoji", "a\u{1f600}\x1b[H\x1b[P".as_bytes()),
    ("dch_end_on_tail", "a中b\r\x1b[2P".as_bytes()),
    ("dch_wide_head_one", "中a\r\x1b[P".as_bytes()),
    ("dch_on_tail", "中ab\r\x1b[C\x1b[P".as_bytes()),
    ("dch_several_wide", "中中中x\r\x1b[3P".as_bytes()),
    ("dch_with_bg", "\x1b[41ma中b\r\x1b[2P".as_bytes()),
    ("dch_wrapped_row_head", "\t\t\t叠\x1b[1;1H\x1b[P".as_bytes()),
    ("dch_row_after_head", "\t\t\t叠\x1b[2;1H\x1b[P".as_bytes()),
    (
        "dch_row_after_head_col1",
        "\t\t\t叠\x1b[2;2H\x1b[P".as_bytes(),
    ),
    ("plain", b"hello\r\nworld"),
    ("autowrap", b"0123456789abcdefghijKLM"),
    ("pending_wrap", b"0123456789abcdefghij"),
    ("cjk", "中文字符和ｶﾀｶﾅ".as_bytes()),
    ("wide_at_edge", "0123456789abcdefghi中".as_bytes()),
    ("combining", "e\u{301}a\u{308}".as_bytes()),
    // 插入模式下在宽字符首格上写字：宽字符整个往右挪，不清掉。
    ("irm_over_wide", "ab中cd\x1b[3G\x1b[4hx\x1b[4l".as_bytes()),
    // 光标在宽字符右半格上 ICH / 插入：宽字符拆掉。
    ("ich_tail", "ab中cd\x1b[4G\x1b[@".as_bytes()),
    (
        "irm_wide_on_tail",
        "ab中cd\x1b[4G\x1b[4h中\x1b[4l".as_bytes(),
    ),
    // 挪到行尾放不下的宽字符整个清掉，不留半个。
    ("trunc_18", "0123456789abcdefgh中\x1b[1G\x1b[@".as_bytes()),
    (
        "irm_row_end",
        "0123456789abcdefgh中\x1b[1G\x1b[4hZ\x1b[4l".as_bytes(),
    ),
    // 截断时留下的空格用光标当前的背景色（libghostty 的 clearCells）。
    (
        "trunc_17_bg",
        "0123456789abcdefg中\x1b[1G\x1b[41m\x1b[2@".as_bytes(),
    ),
    (
        "trunc_18_bg",
        "0123456789abcdefgh中\x1b[1G\x1b[41m\x1b[@".as_bytes(),
    ),
    // DCH 拆宽字符、清上一行行尾的 spacer head 时也用光标的背景色。
    (
        "dch_split_end_bg",
        "ab中cd\x1b[1G\x1b[41m\x1b[3P".as_bytes(),
    ),
    (
        "dch_wrapped_head_bg",
        "0123456789abcdefghi中x\x1b[2;1H\x1b[41m\x1b[P".as_bytes(),
    ),
    // grapheme cluster（DEC 2027）：sotty.rs 在 2027 开、关下各跑一遍。
    (
        "zwj_family",
        "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x".as_bytes(),
    ),
    ("skin_tone", "\u{1f44d}\u{1f3fd} \u{1f3fd}x".as_bytes()),
    (
        "vs15_vs16",
        "\u{2764}\u{fe0f}x \u{231a}\u{fe0e}y \u{2733}\u{fe0f}z".as_bytes(),
    ),
    ("flags", "\u{1f1fa}\u{1f1f8}\u{1f1ef} x".as_bytes()),
    ("keycap", "1\u{fe0f}\u{20e3}#\u{20e3}x".as_bytes()),
    // 批量写入里接上前一个字符：SpacingMark 并进 CJK 的簇，韩文字母拼成音节。
    ("spacing_mark_after_cjk", "a中\u{93f}x".as_bytes()),
    ("hangul_jamo", "\u{1100}\u{1161}\u{11a8}x".as_bytes()),
    // VS16 把最后一列的 ❤ 变宽：放不下，折到下一行。
    (
        "vs16_widen_at_edge",
        "0123456789abcdefghi\u{2764}\u{fe0f}x".as_bytes(),
    ),
    // 宽字符折到下一行行首以后被覆盖：窄字盖住首格、任何字盖住尾格时，上一行行尾的 spacer head
    // 改成窄格；换成另一个宽字符时结构没变，spacer head 保留（libghostty 的 printCell）。
    (
        "wrapped_wide_head_overwritten",
        "0123456789abcdefghiア\rx".as_bytes(),
    ),
    (
        "wrapped_wide_tail_overwritten",
        "0123456789abcdefghiア\x1b[2Gx".as_bytes(),
    ),
    // 同样的情况走非 ASCII 的批量写入（半角片假名）和逐字符写入（DEC 特殊图形字符集）。
    (
        "wrapped_wide_head_overwritten_unicode",
        "0123456789abcdefghiア\r\u{ff71}".as_bytes(),
    ),
    (
        "wrapped_wide_head_overwritten_dec",
        "0123456789abcdefghiア\r\x1b(0q\x1b(B".as_bytes(),
    ),
    // mode 2027：插入模式下 ✳ 插到第 0 列，把折下来的 ア 挤到第 1、2 列；ि 再让 ✳ 变宽，右半格
    // 盖住 ア 的首格。
    (
        "wrapped_wide_hit_by_widened_cluster",
        "0123456789abcdefghiア\r\x1b[4h\u{2733}\u{93f}\x1b[4l".as_bytes(),
    ),
    // mode 2027：最后一列的 ❤ 被 VS16 变宽，整簇折到下一行；那一行第 1 列原来是宽字符首格，被右半格
    // 盖住，libghostty 把刚写的 spacer head 也改成窄格。
    (
        "widened_cluster_wraps_onto_wide",
        "\r\na中\x1b[H0123456789abcdefghi\u{2764}\u{fe0f}".as_bytes(),
    ),
    (
        "wrapped_wide_replaced_by_wide",
        "0123456789abcdefghiア\r中".as_bytes(),
    ),
    // ICH 把折下来的 ア 挤到第 1、2 列，第 0 列写 x 没碰到它，第 1 列写 y 才盖住首格（复查发现：
    // 批量写入要看写到的每一格，不能只看第一格）。
    (
        "wrapped_wide_pushed_by_ich",
        "0123456789abcdefghiア\r\x1b[@xy".as_bytes(),
    ),
    // 宽字符盖住折下来的宽字符的尾格，同样拆开了它。
    (
        "wrapped_wide_tail_hit_by_wide",
        "0123456789abcdefghiア\x1b[2G中".as_bytes(),
    ),
    // 上一行行尾是一个放得下的宽字符（尾格不是 spacer head），盖住下一行的宽字符首格时不能动它。
    (
        "wide_at_edge_above_unwrapped",
        "0123456789abcdefgh中\r\n中\rx".as_bytes(),
    ),
    // mode 2027、DECAWM 关：宽字符写到倒数第二列，光标停在最后一列，那一格的 Prepend 是下一个码点的
    // 前一格，क 接上去（复查发现：批量写入原先拿刚写的 ⌚ 判断，把 क 写在了 Prepend 上）。
    (
        "nowrap_edge_cluster_after_batch",
        "\x1b[?7l0123456789abcdefghi\u{600}\x1b[2D\u{231a}\u{915}\x1b[?7h".as_bytes(),
    ),
    // 同样在 DECAWM 关的最后一列：ASCII 写到倒数第二列，光标停在最后一列，前一格是最后一列原来的
    // Prepend / Linker，不是刚写的空格。✳、क 接上去以后要变宽，放不下，丢掉（复查发现：ASCII 段
    // 之后跳过 cluster 查找的提示在这里不成立）。
    (
        "nowrap_edge_prepend_after_ascii",
        "\x1b[?7l0123456789abcdefghi\u{600}\x1b[19G \u{2733}\x1b[?7h".as_bytes(),
    ),
    (
        "nowrap_edge_linker_after_ascii",
        "\x1b[?7l0123456789abcdefghi\u{1cf5}\x1b[19G \u{915}\x1b[?7h".as_bytes(),
    ),
    // mode 2027 的断字上下文缓存（复查发现，现有测试抓不到）。DECAWM 关：ि 接上 ~ 原地变宽，光标到了
    // 最后一列，❤ 的前一格是最后一列的 Prepend，不是刚变宽的那一格；缓存记的格子对不上时不能用。
    (
        "cluster_tail_other_cell",
        "\x1b[?7l\x1b[20G\u{600}\x1b[18G~\u{93f}\u{2764}\x1b[?7h".as_bytes(),
    ),
    // DECAWM 关：FE0F 接不上最后一列的 Prepend，丢掉，缓存还记着那一格；é 接着盖掉了同一格，👍 要按
    // é 判断，不能用 Prepend 的旧状态。缓存在没接上码点时要清空。
    (
        "cluster_tail_overwritten_cell",
        "\x1b[?7l\x1b[99G\u{600}\x1b[18Gx\u{915}\u{fe0f}\u{e9}\u{1f44d}\x1b[?7h".as_bytes(),
    ),
    ("sgr_16", b"\x1b[1;31mred\x1b[0m \x1b[4;92mgreen\x1b[m"),
    (
        "sgr_256_rgb",
        b"\x1b[38;5;196ma\x1b[48;2;1;2;3mb\x1b[38:2::4:5:6mc\x1b[m",
    ),
    (
        "underline_styles",
        b"\x1b[4:3mcurly\x1b[4:2mdouble\x1b[58;5;4mcolored\x1b[m",
    ),
    ("erase_bce", b"\x1b[44mab\x1b[K\r\n\x1b[2J\x1b[m"),
    (
        "cursor_moves",
        b"\x1b[3;5Hx\x1b[2Ay\x1b[10Cz\x1b[1;1H\x1b[2Bw",
    ),
    (
        "scroll_region",
        b"1\r\n2\r\n3\r\n4\r\n5\r\n6\x1b[2;4r\x1b[4;1H\n\n\x1b[r",
    ),
    // 滚动区从第 1 行开始、不到最后一行（底部有状态栏）：LF 和 SU 推出去的行进 scrollback，下面的行
    // 不动，补出来的空行带当前背景色（libghostty 的 cursorScrollAbove）。
    (
        "top_region_lf_scrollback",
        b"1\r\n2\r\n3\r\n4\r\n5\r\nstatus\x1b[1;4r\x1b[4;1H\x1b[44m\n\nx\x1b[m\x1b[r",
    ),
    (
        "top_region_su_scrollback",
        b"1\r\n2\r\n3\r\nabcdefghijklmnopqrstuvw\r\nstatus\x1b[1;4r\x1b[2;2H\x1b[2Sx\x1b[r",
    ),
    (
        "insert_delete",
        b"abcdef\x1b[1;3H\x1b[2@\x1b[1P\r\nxyz\x1b[1L\x1b[1M",
    ),
    ("alt_screen", b"main\x1b[?1049halt\x1b[?1049lback"),
    ("hide_cursor", b"x\x1b[?25l"),
    (
        "scrollback",
        b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\r\n10",
    ),
    ("tabs", b"a\tb\tc\x1b[3g\r\x1b[5C\x1bH\rq\tr"),
    ("dec_special_graphics", b"\x1b(0lqqk\x1b(Bx"),
    ("sync_output", b"\x1b[?2026hframe\x1b[?2026l"),
    // M1 审查 3、6、13。
    ("bs_pending_wrap", b"0123456789abcdefghij\x08X"),
    ("cud_above_region", b"\x1b[3;5r\x1b[1;1H\x1b[9BX"),
    ("cuu_below_region", b"\x1b[2;4r\x1b[6;1H\x1b[9AX"),
    ("c1_utf8", b"a\xc2\x85b\xc2\x84c\xc2\x8dd"),
    ("c1_raw", b"a\x85b\x9bc"),
    ("rep_wraps", b"ab\x1b[45b"),
    // 133;A 先 fresh-line：光标不在第 0 列就回车换行（规范原文 "First do a fresh-line"，libghostty
    // 的 semanticPromptFreshLine）。在第 0 列不动；pending wrap 时光标在最后一列，也换行。
    ("prompt_fresh_line", b"out\x1b]133;A\x07$ "),
    ("prompt_fresh_line_col0", b"out\r\n\x1b]133;A\x07$ "),
    (
        "prompt_fresh_line_pending_wrap",
        b"0123456789abcdefghij\x1b]133;A\x07$ ",
    ),
    (
        "prompt_fresh_line_bottom",
        b"1\r\n2\r\n3\r\n4\r\n5\r\n6\x1b]133;A\x07$ ",
    ),
    (
        "ed2_at_prompt",
        b"\x1b]133;A\x07$ ls\r\nout1\r\nout2\r\n\x1b]133;A\x07$ \x1b[H\x1b[2J",
    ),
    (
        "ed2_not_at_prompt",
        b"\x1b]133;A\x07$ ls\r\nout1\r\nout2\x1b[H\x1b[2J",
    ),
    (
        "ed2_prompt_mid_screen",
        b"\x1b]133;A\x07$ x\r\n\x1b]133;C\x07out\r\n\x1b]133;A\x07$ \x1b[2J",
    ),
    // DECALN 清掉 SGR 属性、留下前景和背景色，并关掉 DECOM（xterm 的 resetRendition，libghostty 同样）。
    // E 用这个样式是照 libghostty，xterm 填的 E 是默认色。DECRQCRA 的差分测试发现。
    ("decaln_resets_pen", b"\x1b[1;4;7;31;42;58;5;3m\x1b#8x"),
    ("decaln_resets_origin", b"\x1b[2;4r\x1b[?6h\x1b#8\x1b[3;2Hx"),
    // REP 重复收到的字符，按当前的字符集重新转换。DECRQCRA 的差分测试发现。
    (
        "rep_after_charset_change",
        b"\x1b(0a\x1b(B\x1b[2b\x1b(0\x1b[b",
    ),
    ("rep_single_shift", b"\x1b*0\x1bNq\x1b[2b"),
    // 字符保护：DECSCA（`CSI 1 " q`）的格子只有 DECSED、DECSEL 跳过；SPA（`ESC V`）的格子 ED、EL、ECH
    // 也跳过。
    ("decsca_decsed", b"ab\x1b[1\"qcd\x1b[0\"qef\x1b[?2J"),
    ("decsca_ed_clears", b"ab\x1b[1\"qcd\x1b[0\"qef\x1b[2J"),
    (
        "decsca_ech_clears",
        b"ab\x1b[1\"qcd\x1b[2\"qef\x1b[H\x1b[9X",
    ),
    (
        "decsed_below",
        b"ab\x1b[1\"qcd\x1b[\"q\r\nxy\x1b[1;2H\x1b[?J",
    ),
    (
        "decsed_above",
        b"ab\x1b[1\"qcd\x1b[\"q\r\nxy\x1b[2;1H\x1b[?1J",
    ),
    ("decsel_right", b"\x1b[1\"qab\x1b[0\"qcdef\x1b[1;2H\x1b[?K"),
    ("decsel_left", b"ab\x1b[1\"qcd\x1b[0\"qef\x1b[1;6H\x1b[?1K"),
    ("decsel_all", b"a\x1b[1\"qb\x1b[0\"qc\x1b[?2K"),
    ("spa_ed", b"ab\x1bVcd\x1bWef\x1b[2J"),
    ("spa_el", b"ab\x1bVcd\x1bWef\x1b[1;2H\x1b[K"),
    ("spa_el_left", b"ab\x1bVcd\x1bWef\x1b[1;6H\x1b[1K"),
    ("spa_ech", b"ab\x1bVcd\x1bWef\x1b[H\x1b[9X"),
    ("spa_ed_with_bg", b"\x1b[44mab\x1bVcd\x1bWef\x1b[2J"),
    // DECSCA 打开以后再 SPA 关掉：ED 照最近一次打开用的 SPA 跳过。
    ("spa_after_decsca", b"\x1b[1\"qab\x1bVcd\x1bWef\x1b[2J"),
    // DECSTR 忘掉最近一次用的是 SPA，ED 不再跳过；DECSED 照样跳过。
    ("spa_decstr_ed", b"\x1bVab\x1bW\x1b[!p\x1b[2J"),
    ("spa_decstr_decsed", b"\x1bVab\x1bW\x1b[!p\x1b[?2J"),
    ("decsca_invalid", b"\x1b[3\"qab\x1b[1;1\"qcd\x1b[?2J"),
    ("decsca_saved", b"\x1b[1\"q\x1b7\x1b[0\"q\x1b8ab\x1b[?2K"),
    (
        "decsca_wide",
        "\x1b[1\"q中\x1b[0\"q中\x1b[1;1H\x1b[?K".as_bytes(),
    ),
    (
        "spa_ech_splits_wide",
        "\x1bV中\x1bWab\x1b[1;2H\x1b[2X".as_bytes(),
    ),
    (
        "spa_ech_wide_at_end",
        "a\x1bV中\x1bWb\x1b[H\x1b[2X".as_bytes(),
    ),
    (
        "decsca_spacer_head",
        "\x1b[1\"q0123456789abcdefghi中\x1b[0\"q\x1b[?2J".as_bytes(),
    ),
    ("decsca_rep", b"\x1b[1\"qa\x1b[3b\x1b[0\"qb\x1b[?2J"),
    ("decaln_not_protected", b"\x1b[1\"q\x1b#8\x1b[?2J"),
    ("decsca_il", b"\x1b[1\"qab\x1b[0\"q\x1b[H\x1b[L\x1b[?2J"),
    ("decsca_ich", b"\x1b[1\"qab\x1b[0\"q\x1b[H\x1b[2@\x1b[?2J"),
    ("decsca_su", b"\r\n\x1b[1\"qab\x1b[0\"q\x1b[S\x1b[?2J"),
    // alt screen 有自己的"最近一次"：主屏用过 SPA，alt screen 上没有，ED 照常清。
    ("spa_alt_screen", b"\x1bVab\x1b[?1049hcd\x1b[2J"),
    (
        "spa_alt_screen_back",
        b"\x1bVab\x1bW\x1b[?1049h\x1b[?1049l\x1b[2J",
    ),
    // 受保护的行软换行：DECSED 只清没保护的格子，行的软换行留着。
    (
        "decsed_keeps_wrap",
        b"\x1b[1\"q0123456789abcdefghijKL\x1b[0\"q\x1b[?2J",
    ),
    // XTSAVE、XTRESTORE：恢复照常执行副作用（切屏、1048 存取光标、DECOM 回原点），值没变也一样。
    (
        "xtrestore_enters_alt",
        b"ab\x1b[?1049h\x1b[?1049s\x1b[?1049lcd\x1b[?1049rxy",
    ),
    (
        "xtrestore_1049_already_alt",
        b"ab\x1b[?1049h\x1b[?1049scd\x1b[?1049rxy",
    ),
    (
        "xtrestore_1048_unsaved",
        b"\x1b[3;5H\x1b7\x1b[?1048s\x1b[H\x1b[?1048rX",
    ),
    (
        "xtrestore_origin",
        b"\x1b[2;4r\x1b[?6h\x1b[?6s\x1b[?6l\x1b[5;5H\x1b[?6rX",
    ),
    (
        "xtrestore_autowrap",
        b"\x1b[?7l\x1b[?7s\x1b[?7h\x1b[?7r0123456789abcdefghijKL",
    ),
];

/// 带 resize 的用例：(名字, 先喂的字节, 依次改成的尺寸, 之后再喂的字节)。
pub type ResizeCase = (
    &'static str,
    &'static [u8],
    &'static [(u16, u16)],
    &'static [u8],
);

pub const RESIZE_CASES: &[ResizeCase] = &[
    (
        "shrink_rows_blank_below_cursor",
        b"1\r\n2\r\n3",
        &[(20, 4)],
        b"x",
    ),
    (
        "shrink_rows_text_below_cursor",
        b"1\r\n2\r\n3\r\n4\r\n5\r\n6\x1b[3;1H",
        &[(20, 4)],
        b"x",
    ),
    (
        "shrink_rows_cursor_at_bottom",
        b"1\r\n2\r\n3\r\n4\r\n5\r\n6",
        &[(20, 4)],
        b"x",
    ),
    (
        "grow_rows_with_history",
        b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9",
        &[(20, 9)],
        b"x",
    ),
    ("grow_rows_no_history", b"1\r\n2", &[(20, 9)], b"x"),
    // DCH 在第 0 行、行首是从 scrollback 最后一行折下来的宽字符：libghostty 把那一行行尾的
    // spacer head 也清掉。之后光标放到最后一行再加高，把那一行拉回活动区来比较。
    (
        "dch_row0_after_history_head",
        "1\r\n2\r\n3\r\n4\r\n5\r\n\t\tabc叠\r\n\r\n\r\n\r\n\r\n\x1b[H\x1b[P\x1b[6;1H".as_bytes(),
        &[(20, 7)],
        b"",
    ),
    (
        "dch_row0_after_history_head_col1",
        "1\r\n2\r\n3\r\n4\r\n5\r\n\t\tabc叠\r\n\r\n\r\n\r\n\r\n\x1b[1;2H\x1b[P\x1b[6;1H".as_bytes(),
        &[(20, 7)],
        b"",
    ),
    (
        "grow_rows_cursor_mid",
        b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\x1b[3;1H",
        &[(20, 8)],
        b"x",
    ),
    (
        "grow_rows_cursor_mid_blank_below",
        b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\x1b[6;1H\x1b[J\x1b[3;1H",
        &[(20, 8)],
        b"x",
    ),
    (
        "grow_rows_cursor_second_last",
        b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\x1b[5;1H",
        &[(20, 8)],
        b"x",
    ),
    // M1 审查 4、5：只改行数时保留 pending wrap、保存的光标跟着平移、tab stop 不变。
    (
        "rows_only_keeps_pending_wrap",
        b"0123456789abcdefghij",
        &[(20, 8)],
        b"X",
    ),
    (
        "rows_only_shifts_saved_cursor",
        b"1\r\n2\r\n3\r\n4\r\n5\x1b7\r\n6",
        &[(20, 4)],
        b"\x1b8X",
    ),
    // 第一行是空的续行：长行折到第 1 行，EL 清空第 1 行（续行标记不动），第 0 行推进 scrollback
    // 再用 ED 3 删掉。libghostty 的视口 pin 落在这一行，reflow 时它单独占一行，不并进上一行。
    (
        "reflow_first_row_empty_continuation",
        b"aaaaaaaaaaaaaaaaaaaaaaaaa\x1b[2K\r\nX\r\nY\r\nZ\r\nW\r\nV\x1b[3J",
        &[(25, 6)],
        b"x",
    ),
    // alt screen 没有 scrollback：缩小时推出顶部的行丢掉，放大时在底部补空行。
    (
        "alt_shrink_then_grow_rows",
        b"\x1b[?1049h1\r\n2\r\n3\r\n4\r\n5\r\n6",
        &[(20, 3), (20, 6)],
        b"x",
    ),
    (
        "alt_scrolled_then_grow_rows",
        b"\x1b[?1049h1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9",
        &[(20, 9)],
        b"x",
    ),
    (
        "alt_rows_step_by_step",
        b"\x1b[?1049h1\r\n2\r\n3\r\n4\r\n5\r\n6",
        &[(20, 5), (20, 4), (20, 5), (20, 6), (20, 7)],
        b"x",
    ),
    (
        "alt_resize_then_exit",
        b"main\r\n\x1b[?1049h1\r\n2\r\n3\r\n4\r\n5\r\n6",
        &[(20, 3), (20, 6)],
        b"\x1b[?1049lback",
    ),
    (
        "rows_only_keeps_tabs",
        b"\x1b[3g\x1b[5G\x1bH\r",
        &[(20, 8)],
        b"\tX",
    ),
    // 列数变了，tab stop 重置成每 8 列一个：第 4 列设的 tab stop 没了，第一个 tab 跳到第 8 列。
    (
        "cols_change_resets_tabs",
        b"\x1b[3g\x1b[5G\x1bH\r",
        &[(30, 6)],
        b"\tX",
    ),
    (
        "narrow_widen_resets_tabs",
        b"\x1b[3g\x1b[5G\x1bH\r",
        &[(10, 6), (20, 6)],
        b"\tX",
    ),
    // resize 时清掉提示符交给 shell 重画（§7 决定 1，libghostty 的 clearPromptForRedraw）。difftest 的
    // sotty 和 libghostty-vt 一样缺省不清，下面用 redraw= 打开。
    // 两行的提示符（第二行是续行）加输入：从提示符的开头清到最后一行。
    (
        "prompt_redraw_all",
        b"out\r\n\x1b]133;A;redraw=1\x07$ dir\r\n> \x1b]133;B\x07echo hi",
        &[(12, 6)],
        b"x",
    ),
    // bash：只清光标那一行。光标挪回第一行，下面那一行留着。
    (
        "prompt_redraw_last",
        b"out\r\n\x1b]133;A;redraw=last\x07$ dir\r\n> \x1b]133;B\x07echo hi\x1b[A",
        &[(12, 6)],
        b"x",
    ),
    (
        "prompt_redraw_off",
        b"out\r\n\x1b]133;A;redraw=0\x07$ \x1b]133;B\x07echo hi",
        &[(12, 6)],
        b"x",
    ),
    // redraw= 的值认不出时保持原来的值（semantic_prompt.zig:208-214），这里还是 1，照清。
    (
        "prompt_redraw_unknown_keeps",
        b"out\r\n\x1b]133;A;redraw=1\x07$ \x1b]133;A;redraw=2\x07$ \x1b]133;B\x07echo hi",
        &[(12, 6)],
        b"x",
    ),
    // 133;A 写在一行原有的输出上（光标挪回那一行的第 0 列），还没输入：提示符后面残留的输出文字不算
    // "压着输出"，照清（差异清单 prompt-redraw-keeps-output 只查提示符之前和输入之后）。输入了以后
    // sotty 不清，见 sotty.rs 的 prompt_redraw_keeps_output_when_marks_half_lost。
    (
        "prompt_redraw_over_stale_output",
        b"abcdefghij\r\n\x1b[A\x1b]133;A;redraw=1\x07$ \x1b]133;B\x07",
        &[(12, 6)],
        b"x",
    ),
    // 提示符之后没输入就开始输出（133;C 不换行），之后只发 B：格子上和上一例残留的文字分不出来，两边
    // 都清。
    (
        "prompt_redraw_output_after_empty_input",
        b"\x1b]133;A;redraw=1\x07$ \x1b]133;B\x07\x1b]133;C\x07OUT1\x1b]133;D;0\x07\r\n\x1b]133;B\x07ech",
        &[(12, 6)],
        b"x",
    ),
    // 光标在命令输出里：不清。
    (
        "prompt_redraw_in_output",
        b"\x1b]133;A;redraw=1\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07a b c",
        &[(12, 6)],
        b"x",
    ),
    // 标记丢了（p10k 从第二个提示符起不发 A、B，只剩 C、D）：D 之后光标在输出里，按没有集成处理，
    // 上一个提示符和下面的输出都不清。
    (
        "prompt_redraw_marks_lost",
        b"\x1b]133;A;redraw=1\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07a b\r\n\x1b]133;D;0\x07$ next",
        &[(12, 6)],
        b"x",
    ),
    // 输入区跨了几行、续行没有标记（Nu）：光标不在输出里，往上找到提示符的开头再清。
    (
        "prompt_redraw_unmarked_input_rows",
        b"\x1b]133;A;redraw=1\x07$ \x1b]133;B\x07one\r\ntwo\r\nthree",
        &[(12, 6)],
        b"x",
    ),
    // RIS 把 redraw=0 复位成缺省的"清"（libghostty 的 fullReset 重建 flags）。
    (
        "prompt_redraw_reset_by_ris",
        b"\x1b]133;A;redraw=0\x07$ \x1bc\x1b]133;A\x07$ echo hi",
        &[(12, 6)],
        b"x",
    ),
    // 提示符很长，变窄后开头推进了 scrollback：scrollback 里的那几行也清。
    (
        "prompt_redraw_into_scrollback",
        b"1\r\n2\r\n3\r\n4\r\n5\r\n\x1b]133;A;redraw=1\x07$ 0123456789abcdefghijklmnopqrstuvwxyz",
        &[(5, 6)],
        b"x",
    ),
    // 在 alt screen 上 resize：主屏照样清（光标在主屏的提示符上），回到主屏后比较。
    (
        "prompt_redraw_while_on_alt",
        b"\x1b]133;A;redraw=1\x07$ vim\x1b[?1049hfull screen",
        &[(12, 6)],
        b"\x1b[?1049lx",
    ),
    // Ghostty e6db5b63（2026-10-04）：不 reflow 时变窄，切开的宽字符的首格留在新的最后一列，之后把首格
    // 和下一格配对的操作（ICH、EL 1、IL 时的行移位）越界。首格要和切掉的列一起清掉。
    (
        "ghostty_10_04_cut_wide_head",
        "\x1b[?7laaaaaaaaaaaaaaaaaa一".as_bytes(),
        &[(19, 6)],
        b"\x1b[1;19H\x1b[@x\x1b[1;19H\x1b[1K\x1b[Ly",
    ),
    (
        "ghostty_10_04_cut_wide_head_print",
        "\x1b[?7laaaaaaaaaaaaaaaaaa一".as_bytes(),
        &[(19, 6)],
        "\x1b[1;19H中\x1b[1;18H中".as_bytes(),
    ),
    ("narrow_cols_no_wrap", b"short\r\nline", &[(10, 6)], b"x"),
    (
        "narrow_cols_long_line",
        b"0123456789abcdefghij",
        &[(10, 6)],
        b"x",
    ),
    (
        "widen_cols_wrapped",
        b"0123456789abcdefghijKLMN",
        &[(30, 6)],
        b"x",
    ),
    (
        "narrow_cols_wide_char",
        "0123456中89".as_bytes(),
        &[(8, 6)],
        b"x",
    ),
    // 下面是 reflow 方案（docs/design/sotty-vt-reflow.md §5）的 R 用例。R-1、R-2、R-3、R-9 是上面的
    // narrow_cols_no_wrap、narrow_cols_long_line、widen_cols_wrapped、narrow_cols_wide_char；R-27 在
    // sotty.rs 的 resize_long_scrollback_matches_ghostty。
    (
        "r04_exact_fill_rejoin",
        b"0123456789abcdefghijKLMNOPQRST",
        &[(30, 6)],
        b"x",
    ),
    (
        "r05_narrow_then_wide",
        b"0123456789abcdefghijKLMNOPQRSTUVWXYZ0123456789abcdefghij",
        &[(5, 6), (40, 6)],
        b"x",
    ),
    (
        "r06_widen_pulls_history",
        b"0123456789abcdefghijKLMN\r\n0123456789abcdefghijKLMN\r\n0123456789abcdefghijKLMN\r\n0123456789abcdefghijKLMN\r\n0123456789abcdefghijKLMN",
        &[(30, 6)],
        b"x",
    ),
    (
        "r07_decawm_off_truncates",
        b"\x1b[?7lhello world\r\n0123456789abcdefghij",
        &[(10, 6), (30, 6)],
        b"\x1b[?7hx",
    ),
    (
        "r08_alt_truncates_primary_reflows",
        b"0123456789abcdefghijKLMN\x1b[?1049halt 0123456789abcdef",
        &[(10, 6)],
        b"\x1b[?1049lx",
    ),
    (
        "r10_widen_drops_spacer_head",
        "0123456789abcdefghi中文".as_bytes(),
        &[(30, 6)],
        b"x",
    ),
    (
        "r11_widen_wide_at_last_col",
        "0123456789abcdefghijklmn中x".as_bytes(),
        &[(25, 6)],
        b"x",
    ),
    (
        "r12_odd_cols_wide",
        "a中b中c中d中e中f中g中h中i中".as_bytes(),
        &[(7, 6), (9, 6), (11, 6), (20, 6)],
        b"x",
    ),
    (
        "r13_wide_styles",
        "\x1b[1;31m中文\x1b[44m字符\x1b[m中\x1b[4m文字\x1b[m".as_bytes(),
        &[(5, 6), (20, 6)],
        b"x",
    ),
    // R-14：pending wrap 的几种情况，活动光标和保存的光标。
    ("r14a_pending_widen", b"0123456789abcdefghij", &[(30, 6)], b"x"),
    (
        "r14b_pending_narrow_divisor",
        b"0123456789abcdefghij",
        &[(10, 6)],
        b"x",
    ),
    (
        "r14c_pending_narrow_other",
        b"0123456789abcdefghij",
        &[(7, 6)],
        b"x",
    ),
    (
        "r14d_pending_second_row",
        b"0123456789abcdefghij0123456789abcdefghij",
        &[(25, 6)],
        b"x",
    ),
    (
        "r14e_saved_pending_widen",
        b"0123456789abcdefghij\x1b7\r\n",
        &[(30, 6)],
        b"\x1b8x",
    ),
    (
        "r14f_saved_pending_narrow",
        b"0123456789abcdefghij\x1b7\r\n",
        &[(7, 6)],
        b"\x1b8x",
    ),
    (
        "r14g_pending_widen_then_narrow",
        b"0123456789abcdefghij",
        &[(30, 6), (20, 6)],
        b"x",
    ),
    // alt screen 没有 scrollback：保存的光标被挤出顶部时，libghostty 删历史把它挪到第 0 行开头，
    // pending wrap 照常处理（右移一格），不是清掉。
    (
        "r14h_saved_pending_pushed_off_alt",
        b"\x1b[?1049h0123456789abcdefghij\x1b7\x1b[6;1Hx",
        &[(20, 3)],
        b"\x1b8y",
    ),
    (
        "r15_cursor_mid_wrapped_widen",
        b"0123456789abcdefghijKLMNOPQRST\x1b[1;5H",
        &[(30, 6)],
        b"X",
    ),
    (
        "r15_cursor_mid_wrapped_narrow",
        b"0123456789abcdefghijKLMNOPQRST\x1b[2;3H",
        &[(7, 6)],
        b"X",
    ),
    (
        "r16_clear_then_narrow",
        b"1\r\n2\r\n3\r\n4\r\n5\r\n6\x1b[H\x1b[2J$ ",
        &[(10, 6)],
        b"x",
    ),
    (
        "r17_cursor_not_last_row",
        b"0123456789abcdefghijKLMN\r\nab\x1b[1;1H",
        &[(10, 6)],
        b"X",
    ),
    ("r18_cursor_in_blanks", b"ab\x1b[1;15H", &[(10, 6)], b"X"),
    (
        "r18_blanks_before_cursor_widen",
        b"0123456789abcdefghijKL\x1b[2;8H",
        &[(30, 6)],
        b"X",
    ),
    (
        "r19_cursor_pushed_up",
        b"0123456789abcdefghij0123456789abcdefghij0123456789abcdefghij0123456789abcdefghij0123456789abcdefghij\x1b[1;1H",
        &[(5, 6)],
        b"X",
    ),
    (
        "r20_continuation_erased",
        b"0123456789abcdefghijKLMN\x1b[2;1H\x1b[2K\r\nnext",
        &[(30, 6)],
        b"x",
    ),
    (
        "r21_saved_cursor_in_blanks",
        b"ab\x1b[1;15H\x1b7\r\n",
        &[(10, 6)],
        b"\x1b8X",
    ),
    (
        "r22_graphemes",
        "0123456789abcdefghe\u{301}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}xyz".as_bytes(),
        &[(10, 6), (30, 6)],
        b"x",
    ),
    (
        "r23_hyperlink_across_wrap",
        b"\x1b]8;id=1;http://a\x1b\\0123456789abcdefghijKLMN\x1b]8;;\x1b\\",
        &[(7, 6), (30, 6)],
        b"x",
    ),
    (
        "r24_prompt_wraps",
        b"\x1b]133;A\x07$ 0123456789abcdefghijKLMN\r\n\x1b]133;A\x07$ ",
        &[(10, 6), (30, 6)],
        b"x",
    ),
    (
        "r25_bg_only_rows",
        b"\x1b[44m\x1b[K\x1b[m\r\n\x1b[42m   \x1b[m\r\n\r\n",
        &[(10, 4), (30, 6)],
        b"x",
    ),
    (
        "r28_trailing_blanks_absorb",
        b"0123456789abcdefghij0123456789\r\n\r\nab\r\n\r\n\x1b[3;1H",
        &[(10, 6)],
        b"x",
    ),
    (
        "r30_rows_and_cols_cursor_bottom",
        b"0123456789abcdefghijKLMN\r\n1\r\n2\r\n3\r\n4",
        &[(10, 3), (30, 9)],
        b"x",
    ),
    (
        "r30_rows_and_cols_cursor_top",
        b"0123456789abcdefghijKLMN\r\n1\r\n2\r\n3\r\n4\x1b[H",
        &[(10, 3), (30, 9)],
        b"X",
    ),
];

// kitty graphics 的用例和构造 APC 的小工具：graphics.rs 对照 libghostty，handoff.rs 拿来做交接的往返。

pub fn b64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

pub fn apc(control: &str, payload: &[u8]) -> String {
    format!("\x1b_G{control};{}\x1b\\", b64(payload))
}

/// 分块发送：每块 `n` 个 base64 字符，最后一块 m=0。
pub fn chunked(control: &str, payload: &[u8], n: usize) -> String {
    let text = b64(payload);
    let parts: Vec<&str> = text
        .as_bytes()
        .chunks(n)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    let mut s = String::new();
    for (k, part) in parts.iter().enumerate() {
        let m = u8::from(k + 1 < parts.len());
        if k == 0 {
            s += &format!("\x1b_G{control},m={m};{part}\x1b\\");
        } else {
            s += &format!("\x1b_Gm={m};{part}\x1b\\");
        }
    }
    s
}

pub fn rgba(w: u32, h: u32) -> Vec<u8> {
    (0..w * h * 4).map(|i| i as u8).collect()
}

pub fn rgb(w: u32, h: u32) -> Vec<u8> {
    (0..w * h * 3).map(|i| i as u8).collect()
}

pub fn graphics_cases() -> Vec<(&'static str, String)> {
    let png_rgba = sotty_vt_difftest::png::encode(20, 30, 4, &rgba(20, 30));
    let png_rgb = sotty_vt_difftest::png::encode(7, 5, 3, &rgb(7, 5));
    let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&rgba(10, 10), 6);
    let t1 = apc("a=t,f=32,s=10,v=20,i=1", &rgba(10, 20));
    let t2 = apc("a=t,f=24,s=30,v=7,i=2,q=1", &rgb(30, 7));
    vec![
        // 应答排在 DA1 前面由 sotty-vt 自己的测试覆盖：sotty 的 DA1 多报了 52（OSC 52），这里不比。
        (
            "claude 启动探测",
            "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\".into(),
        ),
        (
            "查询不存图",
            format!(
                "{}{}",
                apc("a=q,i=5,f=32,s=2,v=2", &rgba(2, 2)),
                apc("a=p,i=5", &[])
            ),
        ),
        ("RGBA 传输", t1.clone()),
        ("RGB 传输 q=1", t2.clone()),
        (
            "传输并显示",
            format!("\x1b[3;4H{}", apc("a=T,f=32,s=10,v=20,i=3", &rgba(10, 20))),
        ),
        ("q=2 静默", apc("a=T,f=32,s=3,v=3,i=4,q=2", &rgba(3, 3))),
        (
            "分块",
            format!(
                "\x1b[2;2H{}",
                chunked("a=T,f=32,s=16,v=16,i=6", &rgba(16, 16), 100)
            ),
        ),
        (
            "分块中途 q=2",
            chunked("a=t,f=24,s=8,v=8,i=7,q=2", &rgb(8, 8), 64),
        ),
        ("zlib", apc("a=T,f=32,o=z,s=10,v=10,i=8", &zlib)),
        (
            "PNG RGBA",
            format!("\x1b[5;1H{}", apc("a=T,f=100,i=9", &png_rgba)),
        ),
        ("PNG RGB", apc("a=t,f=100,i=10", &png_rgb)),
        (
            "PNG 带 c/r",
            format!(
                "{}{}",
                apc("a=t,f=100,i=9", &png_rgba),
                apc("a=p,i=9,c=5,r=2", &[])
            ),
        ),
        ("只给 c", format!("{t1}{}", apc("a=p,i=1,c=3", &[]))),
        ("只给 r", format!("{t1}{}", apc("a=p,i=1,r=3", &[]))),
        ("c 和 r", format!("{t1}{}", apc("a=p,i=1,c=4,r=1", &[]))),
        (
            "源矩形",
            format!("{t2}{}", apc("a=p,i=2,x=3,y=1,w=10,h=4", &[])),
        ),
        (
            "源矩形越界",
            format!("{t2}{}", apc("a=p,i=2,x=25,y=5,w=10,h=10", &[])),
        ),
        ("偏移", format!("{t1}{}", apc("a=p,i=1,X=5,Y=10", &[]))),
        (
            "z 值",
            format!(
                "{t1}{}{}",
                apc("a=p,i=1,p=1,z=-5", &[]),
                apc("a=p,i=1,p=2,z=-1073741825", &[])
            ),
        ),
        (
            "C=1 不动光标",
            format!("\x1b[4;6H{t1}{}", apc("a=p,i=1,C=1", &[])),
        ),
        (
            "光标在右下角",
            format!("\x1b[10;38H{t2}{}", apc("a=p,i=2", &[])),
        ),
        (
            "同一 (i,p) 替换",
            format!(
                "{t1}{}\x1b[5;5H{}",
                apc("a=p,i=1,p=3", &[]),
                apc("a=p,i=1,p=3", &[])
            ),
        ),
        ("重传替换", format!("{t1}{}{t1}", apc("a=p,i=1", &[]))),
        (
            "图片 number",
            format!(
                "{}{}{}",
                apc("a=t,f=32,s=1,v=1,I=7", &rgba(1, 1)),
                apc("a=t,f=32,s=1,v=1,I=7", &rgba(1, 1)),
                apc("a=p,I=7", &[]),
            ),
        ),
        ("长度不对", apc("a=t,f=32,s=4,v=4,i=11", &rgba(2, 2))),
        ("缺尺寸", apc("a=t,f=32,i=12", &rgba(2, 2))),
        ("不支持的格式", apc("a=t,f=7,s=1,v=1,i=13", &rgba(1, 1))),
        ("文件介质", apc("a=t,t=f,f=100,i=14", b"/etc/passwd")),
        ("临时文件介质", apc("a=t,t=t,f=100,i=15", b"/tmp/x.png")),
        ("共享内存", apc("a=t,t=s,f=32,s=1,v=1,i=16", b"/sotty")),
        ("摆放不存在的图", apc("a=p,i=99", &[])),
        ("没给 i 的摆放", apc("a=p", &[])),
        (
            "i 和 I 同时给",
            apc("a=t,f=32,s=1,v=1,i=1,I=2", &rgba(1, 1)),
        ),
        ("坏 PNG", apc("a=t,f=100,i=17", b"not a png")),
        ("未知 action", apc("a=Q,i=1", &[])),
        (
            "虚拟摆放",
            format!("{t1}{}", apc("a=p,U=1,i=1,c=4,r=2", &[])),
        ),
        (
            "滚动",
            format!("{t1}\x1b[2;1H{}\x1b[10;1H\n\n\n", apc("a=p,i=1", &[])),
        ),
        (
            "滚出视口",
            format!(
                "{t1}\x1b[1;1H{}\x1b[10;1H{}",
                apc("a=p,i=1,C=1", &[]),
                "\n".repeat(12)
            ),
        ),
        ("ED 2", format!("{t1}{}\x1b[2J", apc("a=p,i=1", &[]))),
        ("RIS", format!("{t1}{}\x1bc", apc("a=p,i=1", &[]))),
    ]
}

/// 删除：先摆好几张，再执行一种 d=。
pub fn graphics_delete_cases() -> Vec<(String, String)> {
    // 第 5 张图只传输、从没摆放过：d=A 不删它（只删因为摆放被删掉而不再有摆放的图）。
    let setup = format!(
        "{}{}{}{}\x1b[1;1H{}\x1b[3;5H{}\x1b[5;10H{}\x1b[2;20H{}",
        apc("a=t,f=32,s=10,v=20,i=1,q=2", &rgba(10, 20)),
        apc("a=t,f=32,s=10,v=20,i=2,q=2", &rgba(10, 20)),
        apc("a=t,f=32,s=10,v=20,i=3,I=4,q=2", &rgba(10, 20)),
        apc("a=t,f=32,s=10,v=20,i=5,q=2", &rgba(10, 20)),
        apc("a=p,i=1,p=1,z=1,C=1,q=2", &[]),
        apc("a=p,i=1,p=2,z=2,C=1,q=2", &[]),
        apc("a=p,i=2,z=3,C=1,q=2", &[]),
        apc("a=p,i=3,z=1,C=1,q=2", &[]),
    );
    let mut out = Vec::new();
    for d in [
        "d=a",
        "d=A",
        "d=i,i=1",
        "d=I,i=1",
        "d=i,i=1,p=2",
        "d=I,i=1,p=2",
        "d=n,I=4",
        "d=N,I=4",
        "d=c",
        "d=C",
        "d=p,x=5,y=3",
        "d=P,x=5,y=3",
        "d=x,x=10",
        "d=X,x=10",
        "d=y,y=2",
        "d=Y,y=2",
        "d=z,z=1",
        "d=Z,z=1",
        "d=r,x=1,y=2",
        "d=R,x=1,y=2",
        "",
        "d=q",
    ] {
        out.push((
            format!("删除 {d}"),
            format!(
                "{setup}\x1b[3;5H\x1b_Ga={}{d}\x1b\\",
                if d.is_empty() { "d" } else { "d," }
            ),
        ));
    }
    out
}
