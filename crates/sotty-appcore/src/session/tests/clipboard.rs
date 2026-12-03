use super::*;

#[test]
fn paste_prompts_use_the_agreed_copy() {
    use sotty_core::PasteRisk;
    assert_eq!(
        paste_prompt(PasteRisk::MultipleLines),
        (
            "Paste multiple lines?",
            "The shell may run each line as a command."
        )
    );
    assert_eq!(
        paste_prompt(PasteRisk::ControlCharacters),
        (
            "Paste text with control characters?",
            "The text contains characters a program could treat as commands or that change how it looks."
        )
    );
}

/// 一次拖进来几个文件（winit 一个文件一个事件）：攒到 tick 一次粘贴，空格分隔。别的窗口的
/// 不算。
#[test]
#[cfg(target_os = "macos")]
fn dropped_files_are_pasted_together_on_tick() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.file_dropped(WIN, "/tmp/a b.png".into());
    h.app.file_dropped(WindowId(99), "/tmp/other.png".into());
    h.app.file_dropped(WIN, "/tmp/c.png".into());
    assert_eq!(fake.pasted(), Vec::<String>::new(), "not before tick");
    h.app.tick(Instant::now());
    assert_eq!(fake.pasted(), ["/tmp/a\\ b.png /tmp/c.png"]);
    h.app.tick(Instant::now());
    assert_eq!(fake.pasted().len(), 1, "pasted once");
}

/// Swift 的拖放（`sotty_window_drop_files`、`drop_text`）：落在哪个 pane 就当场粘进哪个，
/// 不改焦点；落在分隔线上时粘进焦点 pane。相对路径、空的、别的窗口的都不算。
#[test]
#[cfg(target_os = "macos")]
fn drops_go_to_the_pane_under_the_pointer() {
    let (mut h, left, right) = split_window();
    let l = h.app.active_layout(WIN).rect_of(left.pane).unwrap();
    let r = h.app.active_layout(WIN).rect_of(right.pane).unwrap();
    let (x, y) = center(l);
    let at = (f64::from(x), f64::from(y));
    assert!(!h.app.files_dropped_at(
        WIN,
        at,
        vec!["/tmp/a b.png".into(), "rel.png".into(), "/tmp/c".into()],
    ));
    assert_eq!(
        left.pasted(),
        Vec::<String>::new(),
        "a relative path drops the batch"
    );
    assert!(
        h.app
            .files_dropped_at(WIN, at, vec!["/tmp/a b.png".into(), "/tmp/c".into()])
    );
    assert_eq!(left.pasted(), ["/tmp/a\\ b.png /tmp/c"]);
    assert_eq!(right.pasted(), Vec::<String>::new());
    assert_eq!(
        h.app.panes.focused_id(left.tab),
        Some(right.pane),
        "the focus stays"
    );

    let divider = (f64::from((l.x + l.w + r.x) / 2.0), at.1);
    assert!(h.app.text_dropped_at(WIN, divider, "echo hi".into()));
    assert_eq!(right.pasted(), ["echo hi"]);

    assert!(
        !h.app
            .files_dropped_at(WindowId(99), at, vec!["/tmp/x".into()])
    );
    assert!(!h.app.files_dropped_at(WIN, at, vec!["x".into()]));
    assert!(!h.app.files_dropped_at(WIN, at, Vec::new()));
    assert!(!h.app.text_dropped_at(WIN, at, String::new()));
    assert_eq!(left.pasted().len(), 1);
}

/// 拖进来的文字和粘贴一样：有风险时先确认；确认开着时再拖什么都不粘。
#[test]
#[cfg(target_os = "macos")]
fn dropped_text_is_guarded_like_a_paste() {
    let (mut h, left, _right) = split_window();
    let (x, y) = center(h.app.active_layout(WIN).rect_of(left.pane).unwrap());
    let at = (f64::from(x), f64::from(y));
    drain(&mut h.app, |_| {});
    assert!(
        h.app.text_dropped_at(WIN, at, "rm -rf ~/x\n".into()),
        "asking counts"
    );
    assert!(
        h.app.windows.view(WIN).unwrap().sheets.asking(),
        "asks first"
    );
    assert_eq!(left.pasted(), Vec::<String>::new());
    assert!(!h.app.files_dropped_at(WIN, at, vec!["/tmp/a".into()]));
    assert!(!h.app.text_dropped_at(WIN, at, "ls".into()));
    assert_eq!(left.pasted(), Vec::<String>::new());
}
