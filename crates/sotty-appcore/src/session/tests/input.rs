use super::*;

/// 按键路径：Clear to Start 当场清屏；只有其他平台、alt screen 上没清（Ignored）时把键
/// 交还给程序。macOS 上不交还，清了或者没有 pane 也不交还。别的命令不碰清屏。
#[test]
fn clear_to_start_hands_the_key_back_only_off_mac_when_ignored() {
    use sotty_core::ClearOutcome::{self, Cleared, ClearedAtPrompt, Ignored};
    let run = |platform, outcome: Option<ClearOutcome>| {
        let mut cleared = 0;
        let route = key_command(platform, Dispatch::Run(Action::ClearToStart), || {
            cleared += 1;
            outcome
        });
        assert_eq!(cleared, 1, "{platform:?} {outcome:?} must clear once");
        route
    };
    assert_eq!(run(Platform::Other, Some(Ignored)), KeyCommand::Encode);
    for outcome in [Some(Cleared), Some(ClearedAtPrompt), None] {
        assert_eq!(
            run(Platform::Other, outcome),
            KeyCommand::Done,
            "{outcome:?}"
        );
    }
    for outcome in [Some(Ignored), Some(Cleared), Some(ClearedAtPrompt), None] {
        assert_eq!(run(Platform::Mac, outcome), KeyCommand::Done, "{outcome:?}");
    }
    let untouched = || -> Option<ClearOutcome> { panic!("only Clear to Start clears") };
    for platform in [Platform::Mac, Platform::Other] {
        assert_eq!(
            key_command(platform, Dispatch::Run(Action::Copy), untouched),
            KeyCommand::Perform(Action::Copy)
        );
        assert_eq!(
            key_command(platform, Dispatch::Swallow, untouched),
            KeyCommand::Done
        );
        assert_eq!(
            key_command(platform, Dispatch::Unbound, untouched),
            KeyCommand::Encode
        );
    }
}

/// ⌘W 先关焦点 pane，焦点给兄弟；剩最后一个 pane 时关 tab。
#[test]
#[cfg(unix)]
fn close_takes_the_pane_then_the_tab() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let first = open_fake_tab(&mut app, "exec sleep 30", None);
    let second = split_fake(&mut app, first.tab, "exec sleep 30");
    app.perform(WIN, Action::Close);
    assert!(app.panes.get(second.pane).is_none());
    assert_eq!(app.panes.focused_id(first.tab), Some(first.pane));
    assert!(ws(&app).tabs.iter().any(|t| t == first.tab));
    app.perform(WIN, Action::Close);
    assert!(ws(&app).tabs.is_empty());
    assert!(app.panes.get(first.pane).is_none());
}

/// 放大时藏起来的 pane 算没在看：它的 Done 不算已读，进角标。还原放大（焦点没变）露出它
/// 以后就算看过了。
#[test]
#[cfg(target_os = "macos")]
fn panes_hidden_by_zoom_are_unseen_until_shown() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let hidden = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let zoomed = split_fake(&mut h.app, hidden.tab, "exec sleep 30");
    h.app.perform(WIN, Action::ZoomPane);
    report(&mut h.app, hidden.pane, AgentState::Done);
    let status = |app: &Session| {
        app.panes
            .get(hidden.pane)
            .unwrap()
            .tab_status(Instant::now())
    };
    assert_eq!(status(&h.app), Some(TabStatus::Done));
    assert_eq!(badge(&mut h.app).as_deref(), Some("1"));
    h.app.perform(WIN, Action::ZoomPane);
    assert_eq!(h.app.panes.focused_id(hidden.tab), Some(zoomed.pane));
    assert_eq!(status(&h.app), Some(TabStatus::DoneSeen));
    assert_eq!(badge(&mut h.app), None);
}

/// 放大时 ⌘W：关掉放大的 pane，退出放大，焦点给剩下的那个。
#[test]
#[cfg(target_os = "macos")]
fn closing_the_zoomed_pane_unzooms() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let second = split_fake(&mut h.app, first.tab, "exec sleep 30");
    h.app.perform(WIN, Action::ZoomPane);
    assert!(h.app.panes.tree(first.tab).unwrap().zoomed());
    h.app.perform(WIN, Action::Close);
    assert!(h.app.panes.get(second.pane).is_none());
    let tree = h.app.panes.tree(first.tab).unwrap();
    assert_eq!(
        (tree.len(), tree.zoomed(), tree.focused()),
        (1, false, first.pane)
    );
}

#[test]
#[cfg(unix)]
fn paste_right_after_a_copy_reads_the_selection() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    *fake.selection.lock().unwrap() = Some("copied".into());
    // ⌘C 紧跟 ⌘V（键盘和菜单都落到 perform）。
    app.perform(WIN, Action::Copy);
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().reads, [Some("copied".to_owned())]);
}

/// 只有图片：存成临时 PNG，粘贴它转义后的路径；同一份剪贴板内容再粘贴用同一个文件；
/// 退出时删掉。
#[test]
#[cfg(unix)]
fn pasting_an_image_pastes_the_path_of_a_saved_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let png = b"\x89PNG fake".to_vec();
    let clip = clipboard_with(|c| c.png = Some(png.clone()));
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    finish_image_pastes(&mut app);
    app.perform(WIN, Action::Paste);
    let dir = tmp
        .path()
        .join(format!("Sotty/paste/{}", std::process::id()));
    let saved: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(std::fs::read(&saved[0]).unwrap(), png);
    let path = paste::escape_paths(&saved);
    assert_eq!(fake.pasted(), [path.clone(), path]);
    assert_eq!(
        clip.borrow().png_reads,
        1,
        "the second paste reuses the file"
    );
    app.shutdown();
    assert!(!saved[0].exists(), "removed on quit");
}

/// 图片太大：不粘贴，在窗口上提示（贴了没反应又没提示是最糟的）。
#[test]
#[cfg(target_os = "macos")]
fn a_too_large_image_is_reported() {
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png_error = Some(paste::PngError::TooLarge { bytes: 100 << 20 });
        c.png_gate = Some(gate.clone());
    });
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    assert_eq!(notices(&mut h.app), [], "told once the read is done");
    gate.open();
    finish_image_pastes(&mut h.app);
    assert_eq!(
        notices(&mut h.app),
        [(
            "The image is too large to paste.".to_owned(),
            "The image is about 105 MB. Images up to 67 MB can be pasted.".to_owned()
        )]
    );
    assert_eq!(fake.pasted(), Vec::<String>::new());
}

/// 读出来的 PNG 超过上限（读的时候没报，比如平台估算偏小）：存图前拦下，一样提示。
#[test]
#[cfg(target_os = "macos")]
fn an_image_over_the_limit_is_not_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let clip = clipboard_with(|c| c.png = Some(vec![0; paste::MAX_IMAGE_BYTES + 1]));
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    finish_image_pastes(&mut h.app);
    assert_eq!(
        notices(&mut h.app),
        [(
            "The image is too large to paste.".to_owned(),
            "The image is about 68 MB. Images up to 67 MB can be pasted.".to_owned()
        )]
    );
    assert_eq!(fake.pasted(), Vec::<String>::new());
    assert!(!tmp.path().join("Sotty").exists(), "nothing written");
}

/// 存不了图（临时目录的位置是个普通文件）：不粘贴，提示。
#[test]
#[cfg(target_os = "macos")]
fn an_image_that_cannot_be_saved_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("file");
    std::fs::write(&base, b"").unwrap();
    let clip = clipboard_with(|c| c.png = Some(b"\x89PNG fake".to_vec()));
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.paste_store = paste::PasteStore::in_dir(&base, std::process::id());
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    finish_image_pastes(&mut h.app);
    let shown = notices(&mut h.app);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0].0, "Sotty couldn't paste the image.");
    assert!(!shown[0].1.is_empty());
    assert_eq!(fake.pasted(), Vec::<String>::new());
}

/// 读图时 panic 了：提示，这次不粘贴。读图线程还在，下一次 ⌘V 照常粘贴。
#[test]
#[cfg(target_os = "macos")]
fn a_read_that_panics_is_reported_and_the_next_paste_still_works() {
    let tmp = tempfile::tempdir().unwrap();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG one".to_vec());
        c.png_panic = true;
    });
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    finish_image_pastes(&mut h.app);
    assert_eq!(
        notices(&mut h.app),
        [(
            "Sotty couldn't paste the image.".to_owned(),
            "Sotty couldn't read the image from the clipboard.".to_owned()
        )]
    );
    assert_eq!(fake.pasted(), Vec::<String>::new());
    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.png = Some(b"\x89PNG two".to_vec());
        c.png_panic = false;
    }
    h.app.perform(WIN, Action::Paste);
    finish_image_pastes(&mut h.app);
    let pasted = fake.pasted();
    assert_eq!(pasted.len(), 1, "{pasted:?}");
}

/// 读图线程意外没了（发不进去）：排在它那里的读图作废，提示一次，记录清掉（不然之后都在
/// 等它），起新线程读这一次。
#[test]
#[cfg(target_os = "macos")]
fn a_lost_image_reader_is_replaced_and_its_pastes_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG one".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    // 线程没了：换成一个收不到的发送端（原来的线程收到"不要了"，读完第一张也不存）。
    let (tx, rx) = mpsc::channel();
    drop(rx);
    h.app.image_worker = Some(ImageWorker {
        tx,
        alive: Arc::new(AtomicBool::new(true)),
    });
    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.png = Some(b"\x89PNG two".to_vec());
        c.png_gate = None;
    }
    h.app.perform(WIN, Action::Paste);
    assert_eq!(
        notices(&mut h.app),
        [(
            "Sotty couldn't paste an earlier image.".to_owned(),
            "Sotty stopped reading it before it finished. Copy the image again to paste it."
                .to_owned()
        )]
    );
    gate.open();
    finish_image_pastes(&mut h.app);
    let dir = tmp
        .path()
        .join(format!("Sotty/paste/{}", std::process::id()));
    let saved: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(std::fs::read(&saved[0]).unwrap(), b"\x89PNG two");
    assert_eq!(fake.pasted(), [paste::escape_paths(&saved)]);
}

/// 读图线程没了，但作废的那张图等着的 pane 都退出了：不提示，这一次照常贴进现在的 pane。
#[test]
#[cfg(target_os = "macos")]
fn a_lost_image_reader_says_nothing_when_no_pane_is_waiting() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG one".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    let second = split_fake(&mut h.app, first.tab, "exec sleep 30");
    h.app.panes.get_mut(first.pane).unwrap().exited = Some(None);
    let (tx, rx) = mpsc::channel();
    drop(rx);
    h.app.image_worker = Some(ImageWorker {
        tx,
        alive: Arc::new(AtomicBool::new(true)),
    });
    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.png = Some(b"\x89PNG two".to_vec());
        c.png_gate = None;
    }
    h.app.perform(WIN, Action::Paste);
    assert_eq!(notices(&mut h.app), []);
    gate.open();
    finish_image_pastes(&mut h.app);
    assert_eq!(first.pasted(), Vec::<String>::new());
    assert_eq!(second.pasted().len(), 1);
}

/// 退出（`shutdown`）以后读图线程不再干活：排着的不读，正在读的读完不存，不会把清理掉的
/// 目录建回来。
#[test]
#[cfg(unix)]
fn image_reads_stop_after_shutdown() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG one".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let started = clip.borrow().png_started.clone();
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.png = Some(b"\x89PNG two".to_vec());
        c.png_gate = None;
    }
    app.perform(WIN, Action::Paste);
    let deadline = Instant::now() + Duration::from_secs(5);
    while started.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "the first read never started");
        std::thread::sleep(Duration::from_millis(5));
    }
    app.shutdown();
    gate.open();
    // 给读图线程一点时间：没停下的话第二张会读，第一张会存。
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(started.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(
        !tmp.path().join("Sotty").exists(),
        "nothing written after shutdown"
    );
}

/// 剪贴板换了图再按 ⌘V：只有一个读图线程，后一张等前一张读完才读，按按下的顺序粘贴。
#[test]
#[cfg(unix)]
fn different_images_are_read_one_at_a_time_in_order() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG one".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.png = Some(b"\x89PNG two".to_vec());
        c.png_gate = None;
    }
    app.perform(WIN, Action::Paste);
    // 第二张不用等 gate，但读图线程卡在第一张上。
    let until = Instant::now() + Duration::from_millis(100);
    while Instant::now() < until {
        app.process_main_queue();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.image_pastes.len(), 2, "the second waits for the first");
    assert_eq!(fake.pasted(), Vec::<String>::new());
    gate.open();
    finish_image_pastes(&mut app);
    let dir = tmp
        .path()
        .join(format!("Sotty/paste/{}", std::process::id()));
    let path_of = |png: &[u8]| {
        std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| std::fs::read(p).unwrap() == png)
            .unwrap()
    };
    let one = paste::escape_paths(&[path_of(b"\x89PNG one")]);
    let two = paste::escape_paths(&[path_of(b"\x89PNG two")]);
    assert_eq!(fake.pasted(), [one, two]);
}

/// 有风险的粘贴在等确认时，⌘V（菜单照样会来）和拖放都不读剪贴板、不粘贴：
/// 不能换掉正在问的确认，也不能绕过它写进程序。
#[test]
#[cfg(target_os = "macos")]
fn nothing_is_pasted_while_a_confirm_is_open() {
    let clip = clipboard_with(|c| c.text = Some("echo hi\n".into()));
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    assert!(
        h.app.windows.view(WIN).unwrap().sheets.asking(),
        "asks first"
    );
    assert_eq!(clip.borrow().reads.len(), 1);

    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.text = Some("ls".into());
    }
    h.app.perform(WIN, Action::Paste);
    assert_eq!(
        clip.borrow().reads.len(),
        1,
        "the clipboard is not read again"
    );

    h.app.file_dropped(WIN, "/tmp/a.png".into());
    h.app.tick(Instant::now());
    assert_eq!(fake.pasted(), Vec::<String>::new());
    assert!(
        h.app.windows.view(WIN).unwrap().sheets.asking(),
        "still asking"
    );
}

/// 只有 TIFF、太大不转：没有 PNG 的大小可报，提示里不写数字，建议拖文件进来。
#[test]
#[cfg(target_os = "macos")]
fn an_image_too_large_to_convert_is_reported_without_a_size() {
    let clip = clipboard_with(|c| c.png_error = Some(paste::PngError::TooLargeToConvert));
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    finish_image_pastes(&mut h.app);
    assert_eq!(
        notices(&mut h.app),
        [(
            "The image is too large to paste.".to_owned(),
            "The image is too large to convert for pasting. Save it as a file and drag the \
                 file into the window instead."
                .to_owned()
        )]
    );
    assert_eq!(fake.pasted(), Vec::<String>::new());
}

/// 等后台的图片粘贴都回来，处理掉（代替事件循环）。
#[cfg(unix)]
pub(super) fn finish_image_pastes(app: &mut Session) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.process_main_queue();
        if app.image_pastes.is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for the image");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 只有图片的 ⌘V 在后台读，主线程不等。读完粘贴进发起时的 pane，中间切到别的 tab 也一样。
#[test]
#[cfg(unix)]
fn an_image_is_read_in_the_background_and_goes_to_its_pane() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG fake".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let first = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    assert_eq!(first.pasted(), Vec::<String>::new(), "not waited for");
    let second = open_fake_tab(&mut app, "exec sleep 30", None);
    assert_eq!(app.active_pane_id(WIN), Some(second.pane));
    gate.open();
    finish_image_pastes(&mut app);
    let pasted = first.pasted();
    assert_eq!(pasted.len(), 1, "{pasted:?}");
    assert!(pasted[0].contains("sotty-paste-"), "{pasted:?}");
    assert_eq!(second.pasted(), Vec::<String>::new());
}

/// 同一份剪贴板内容在读的时候再按 ⌘V：不再读一次，只粘贴一次。剪贴板换了内容就另读一次，
/// 两次各自粘贴。
#[test]
#[cfg(unix)]
fn a_paste_while_the_same_image_is_read_is_not_repeated() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG one".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().png_reads, 1);
    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.png = Some(b"\x89PNG two".to_vec());
    }
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().png_reads, 2, "new content is read again");
    gate.open();
    finish_image_pastes(&mut app);
    let pasted = fake.pasted();
    assert_eq!(pasted.len(), 2, "{pasted:?}");
    assert_ne!(pasted[0], pasted[1]);
}

/// 同一份图片在读的时候，别的 pane 也按了 ⌘V：只读一次，每个 pane 都收到。先按的 pane 在
/// 读完之前退出了，后按的照样收到。
#[test]
#[cfg(unix)]
fn every_pane_that_pastes_the_same_image_gets_it() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG fake".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let first = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    let second = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    let third = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().png_reads, 1);
    app.main_message(MainMsg::ChildExit(first.pane, None));
    gate.open();
    finish_image_pastes(&mut app);
    assert_eq!(first.pasted(), Vec::<String>::new());
    let pasted = second.pasted();
    assert_eq!(pasted.len(), 1, "{pasted:?}");
    assert_eq!(third.pasted(), pasted);
}

/// 存好的图片没交给 PasteStore 登记（结果送不回主线程，或者消息没处理就丢了）：删掉文件。
/// 登记过的不删。
#[test]
#[cfg(unix)]
fn an_unclaimed_saved_image_is_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let lost = tmp.path().join("lost.png");
    let kept = tmp.path().join("kept.png");
    std::fs::write(&lost, b"png").unwrap();
    std::fs::write(&kept, b"png").unwrap();
    drop(MainMsg::ImageRead(ImageRead {
        id: 0,
        outcome: ImageOutcome::Saved(SavedImage(Some(lost.clone()))),
    }));
    assert!(!lost.exists());
    let claimed = SavedImage(Some(kept.clone())).take();
    assert_eq!(claimed, kept);
    assert!(kept.exists());
}

/// 读完的时候发起粘贴的 pane 已经退出：不粘贴。存好的文件照样登记，退出时删掉。
#[test]
#[cfg(unix)]
fn an_image_read_for_an_exited_pane_is_dropped_and_cleaned_up() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG fake".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    app.main_message(MainMsg::ChildExit(fake.pane, None));
    gate.open();
    finish_image_pastes(&mut app);
    assert_eq!(fake.pasted(), Vec::<String>::new());
    let dir = tmp
        .path()
        .join(format!("Sotty/paste/{}", std::process::id()));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "saved");
    app.shutdown();
    assert!(!dir.exists(), "removed on quit");
}

/// 读完发现图片太大，但发起粘贴的 pane 已经退出：不提示（用户已经不在那里了）。
#[test]
#[cfg(target_os = "macos")]
fn a_too_large_image_for_an_exited_pane_is_not_reported() {
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png_error = Some(paste::PngError::TooLargeToConvert);
        c.png_gate = Some(gate.clone());
    });
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    h.app.main_message(MainMsg::ChildExit(fake.pane, None));
    gate.open();
    finish_image_pastes(&mut h.app);
    assert_eq!(notices(&mut h.app), []);
}

/// 读的时候剪贴板换了内容（读到的可能是新的图）：照样粘贴。再按 ⌘V 是新的版本号，重新读，
/// 不会拿到按旧版本号记下的文件。
#[test]
#[cfg(unix)]
fn an_image_read_while_the_clipboard_changed_is_pasted() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG fake".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    clip.borrow_mut().change_count += 1;
    gate.open();
    finish_image_pastes(&mut app);
    assert_eq!(fake.pasted().len(), 1);
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().png_reads, 2, "read again");
    finish_image_pastes(&mut app);
    assert_eq!(fake.pasted().len(), 2);
}

/// 有文字也有图（Numbers 复制单元格）：贴文字，图片根本不读。
#[test]
#[cfg(unix)]
fn text_wins_over_an_image_and_the_image_is_not_read() {
    let clip = clipboard_with(|c| {
        c.text = Some("a1".into());
        c.png = Some(b"png".to_vec());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    assert_eq!(fake.pasted(), ["a1"]);
    assert_eq!(clip.borrow().png_reads, 0);
}

/// Finder 复制的文件：贴转义后的路径，空格分隔；不是绝对路径的丢掉。
#[test]
#[cfg(unix)]
fn pasting_files_pastes_their_escaped_paths() {
    let clip = clipboard_with(|c| {
        c.text = Some("a b.png".into());
        c.files = vec![
            "/tmp/a b.png".into(),
            "relative.png".into(),
            "/tmp/c.png".into(),
        ];
    });
    let mut app = session(&clip, Arc::new(NoWake));
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    assert_eq!(fake.pasted(), ["/tmp/a\\ b.png /tmp/c.png"]);
    assert_eq!(clip.borrow().reads, [], "the file name text is not read");
}

/// 没有 pane 可贴：剪贴板一样都不读（不会为它存图）。
#[test]
fn nothing_is_read_without_a_pane() {
    let clip = clipboard_with(|c| {
        c.text = Some("x".into());
        c.png = Some(b"png".to_vec());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().reads, []);
    assert_eq!(clip.borrow().png_reads, 0);
}

/// ⌃⌘S（和侧栏开关）只翻转折叠、宽度不动，并记进状态文件；tab 在上方时什么也不做、
/// 不写文件。
#[test]
fn toggle_sidebar_flips_the_fold_and_saves_it() {
    let session = |placement| {
        let mut config = Config::default();
        config.window.tab_position = placement;
        config.window.sidebar_width = 300.0;
        Session::new(
            Arc::new(NoWake),
            Box::new(FakeHost(Rc::default())),
            None,
            config::Loaded {
                config,
                problems: Vec::new(),
            },
            Paths::infer(),
            "0.0.0",
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sotty/state.toml");

    let mut app = session(TabPlacement::Left);
    app.headless_window(WIN);
    app.state_path = Some(path.clone());
    assert!(app.command_state(Some(WIN)).sidebar_shown());
    app.perform(WIN, Action::ToggleSidebar);
    assert_eq!(ws(&app).sidebar, SidebarState::new(300.0, true));
    assert!(!app.command_state(Some(WIN)).sidebar_shown());
    assert_eq!(
        state_file::load(&path),
        state_file::State::new(SidebarState::new(300.0, true), 300.0, GroupBy::None)
    );
    app.perform(WIN, Action::ToggleSidebar);
    assert_eq!(ws(&app).sidebar, SidebarState::new(300.0, false));
    assert!(!state_file::load(&path).sidebar_collapsed);

    let top_path = dir.path().join("top/state.toml");
    let mut top = session(TabPlacement::Top);
    top.headless_window(WIN);
    top.state_path = Some(top_path.clone());
    top.perform(WIN, Action::ToggleSidebar);
    assert_eq!(ws(&top).sidebar, SidebarState::new(300.0, false));
    assert!(!top_path.exists());
}

/// 切 tab 时窗口标题换成新的活动 tab 的。
#[test]
#[cfg(target_os = "macos")]
fn switching_tabs_retitles_the_window() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let second = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.panes.get_mut(first.pane).unwrap().title = "first".into();
    h.app.panes.get_mut(second.pane).unwrap().title = "second".into();
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::SelectTab(0));
    let mut titles = Vec::new();
    drain(&mut h.app, |effect| {
        if let Effect::Window(WIN, WindowEffect::SetTitle(title)) = effect {
            titles.push(title);
        }
    });
    assert_eq!(titles, ["first"]);
}

/// New Window：seed 记下发命令的窗口焦点 pane 的工作目录，没有窗口时是 None（主目录）；
/// 前端开不了新窗口时什么也不发。
#[test]
#[cfg(unix)]
fn new_window_seeds_the_cwd_of_the_window_it_came_from() {
    let dir = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir.path()).unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let fake = open_fake_tab(&mut app, "exec sleep 30", Some(dir.clone()));
    wait_until("the shell is in the directory", || {
        app.panes.get(fake.pane).and_then(Pane::working_dir) == Some(dir.clone())
    });
    drain(&mut app, |_| {});

    app.perform(WIN, Action::NewWindow);
    assert_eq!(
        effects(&mut app),
        Vec::<String>::new(),
        "winit has one window"
    );
    assert!(app.window_seeds.is_empty());

    app.set_can_open_windows(true);
    app.perform(WIN, Action::NewWindow);
    app.main_message(MainMsg::Command(None, command_id(Action::NewWindow), false));
    assert_eq!(
        effects(&mut app),
        ["App(NewWindow(1))", "App(NewWindow(2))"]
    );
    assert_eq!(app.window_seeds[&1].0, Seed::Cwd(Some(dir)));
    let home = std::env::var_os("HOME").map(PathBuf::from);
    assert_eq!(app.window_seeds[&2].0, Seed::Cwd(home));
}

#[cfg(target_os = "macos")]
pub(super) fn move_pane_enabled(app: &Session, win: WindowId) -> bool {
    let id = command_id(Action::MovePaneToNewTab);
    commands::menu_item_enabled(id, &app.command_state(Some(win)), false)
}

/// Move Pane to New Tab：焦点 pane 拆出来，插在当前 tab 后面，成为活动 tab；PTY 不重启。
/// 原来的 tab 焦点交给剩下的 pane。只剩一个 pane 的 tab 上菜单项变灰，执行了也不动。
#[test]
#[cfg(target_os = "macos")]
fn the_focused_pane_moves_into_a_tab_after_the_current_one() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let (a, b, c) = split_tab_then_another(&mut h);
    let pid = h.app.panes.get(b.pane).unwrap().child_pid();
    assert!(move_pane_enabled(&h.app, WIN));
    h.app.perform(WIN, Action::MovePaneToNewTab);
    let tabs = h.tabs(WIN);
    assert_eq!(tabs.len(), 3);
    assert_eq!((tabs[0], tabs[2]), (a.tab, c.tab));
    let new = tabs[1];
    assert_eq!(h.app.active_tab(WIN), Some(new));
    assert_eq!(h.app.panes.tab_of(b.pane), Some(new));
    assert_eq!(h.app.panes.focused_id(new), Some(b.pane));
    assert_eq!(h.app.panes.tree(a.tab).unwrap().panes(), [a.pane]);
    assert_eq!(h.app.panes.focused_id(a.tab), Some(a.pane));
    assert_eq!(h.app.panes.get(b.pane).unwrap().child_pid(), pid);

    assert!(!move_pane_enabled(&h.app, WIN));
    h.app.perform(WIN, Action::MovePaneToNewTab);
    assert_eq!(h.tabs(WIN), tabs);
}

/// 窗口发了 CLOSE_WINDOW、前端还没释放时不再接窗口的命令：快捷键、菜单、拖进来的 pane 都
/// 丢掉，菜单按没有窗口算。和窗口无关的命令照常执行。
#[test]
#[cfg(target_os = "macos")]
fn a_closing_window_takes_only_app_commands() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = split_fake(&mut h.app, a.tab, "exec sleep 30");
    let new_tab = command_id(Action::NewTab);
    let enabled = |app: &Session, win| {
        commands::menu_item_enabled(new_tab, &app.command_state(Some(win)), false)
    };
    assert!(enabled(&h.app, WIN2));
    h.app.close_window(WIN2);
    assert!(!enabled(&h.app, WIN2));
    h.app.perform(WIN2, Action::NewTab);
    h.app
        .main_message(MainMsg::Command(Some(WIN2), new_tab, false));
    h.app.pane_move_to_tab(WIN2, b.pane, 0);
    assert!(h.tabs(WIN2).is_empty());
    assert_eq!(h.app.panes.tab_of(b.pane), Some(a.tab));
    h.app.set_can_open_windows(true);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN2, Action::NewWindow);
    assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
    let size = h.app.font_size;
    h.app.perform(WIN2, Action::IncreaseFontSize);
    assert!(h.app.font_size > size);
    // 窗口的命令不用 tab 也能起作用的：侧栏开关（tab 在侧边时；状态文件写到临时目录）。
    let dir = tempfile::tempdir().unwrap();
    h.app.state_path = Some(dir.path().join("state.toml"));
    h.app.config.window.tab_position = TabPlacement::Left;
    let collapsed = |app: &Session, win| app.windows.get(win).unwrap().sidebar.collapsed;
    let (win, win2) = (collapsed(&h.app, WIN), collapsed(&h.app, WIN2));
    h.app.perform(WIN2, Action::ToggleSidebar);
    assert_eq!(collapsed(&h.app, WIN2), win2);
    h.app.perform(WIN, Action::ToggleSidebar);
    assert_eq!(collapsed(&h.app, WIN), !win);
}

/// 带修饰键的方向键、退格：Swift 给这类键的 text 是 None。
fn chord_key(key: sotty_core::NamedKey, mods: sotty_core::Modifiers) -> KeyInput {
    let mut input = plain_key('x');
    input.event.logical = sotty_core::Key::Named(key);
    input.event.unmodified = input.event.logical;
    input.event.mods = mods;
    input.mods = mods;
    input
}

/// 内核收到的原样文字和按键（拿走，下次从头数）。
#[cfg(unix)]
fn typed(fake: &FakeTab) -> (Vec<String>, usize) {
    use crate::fake_core::Call;
    let calls = std::mem::take(&mut *fake.calls.lock().unwrap());
    let texts = calls
        .iter()
        .filter_map(|c| match c {
            Call::Text(t) => Some(t.clone()),
            _ => None,
        })
        .collect();
    let keys = calls.iter().filter(|c| matches!(c, Call::Key(_))).count();
    (texts, keys)
}

/// macOS 的文字编辑键：发 shell 认得的字节，不经过内核的键盘编码（所以开着 kitty 键盘协议也
/// 一样）；按住时跟着重复。`[keyboard] macos_text_editing = false` 以后交给内核编码。
#[test]
#[cfg(target_os = "macos")]
fn text_editing_keys_type_shell_bytes() {
    use sotty_core::Modifiers as M;
    use sotty_core::NamedKey::{ArrowLeft, ArrowRight, Backspace};
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    for (key, mods, bytes) in [
        (ArrowLeft, M::SUPER, "\x01"),
        (ArrowRight, M::SUPER, "\x05"),
        (Backspace, M::SUPER, "\x15"),
        (ArrowLeft, M::ALT, "\x1bb"),
        (ArrowRight, M::ALT, "\x1bf"),
    ] {
        app.handle_key(WIN, chord_key(key, mods));
        let mut held = chord_key(key, mods);
        held.event.state = KeyState::Repeat;
        app.handle_key(WIN, held);
        assert_eq!(
            typed(&fake),
            (vec![bytes.to_owned(); 2], 0),
            "{key:?} {mods:?}"
        );
    }
    app.config.keyboard.macos_text_editing = false;
    app.shortcuts =
        crate::shortcuts::Snapshot::compile(app.config.shortcuts.clone(), false).unwrap();
    app.handle_key(WIN, chord_key(ArrowLeft, M::SUPER));
    app.handle_key(WIN, chord_key(ArrowRight, M::ALT));
    assert_eq!(typed(&fake), (Vec::new(), 2), "encoded by the core");
}

/// 输入法上屏、文字编辑键发出字节以后都要重画一帧：滚回底部、光标重新开始闪都要画出来。
/// 两条路都经过 `type_text`。
#[test]
#[cfg(target_os = "macos")]
fn committed_text_and_text_edits_redraw() {
    use super::events::take_frames;
    use sotty_core::Modifiers as M;
    use sotty_core::NamedKey::ArrowLeft;
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    take_frames(&h.app);
    h.app.handle_key(WIN, chord_key(ArrowLeft, M::SUPER));
    assert_eq!(typed(&fake).0, ["\x01"]);
    assert_eq!(take_frames(&h.app), [WIN], "a text edit");
    h.app.render(WIN);
    take_frames(&h.app);
    h.app.ime_commit(WIN, "你");
    assert_eq!(typed(&fake).0, ["你"]);
    assert_eq!(take_frames(&h.app), [WIN], "an IME commit");
}

/// 只绑单个修饰键：⌘⌥← 照旧切到左边的 pane，什么也不发。
#[test]
#[cfg(target_os = "macos")]
fn command_option_left_still_selects_the_left_pane() {
    use sotty_core::Modifiers as M;
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let left = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let right = split_fake(&mut h.app, left.tab, "exec sleep 30");
    assert_eq!(h.app.panes.focused_id(left.tab), Some(right.pane));
    h.app.handle_key(
        WIN,
        chord_key(sotty_core::NamedKey::ArrowLeft, M::SUPER | M::ALT),
    );
    assert_eq!(h.app.panes.focused_id(left.tab), Some(left.pane));
    assert_eq!(typed(&left), (Vec::new(), 0));
    assert_eq!(typed(&right), (Vec::new(), 0));
}

/// 子进程退出了的 pane：不发，也不关 pane（和别的带修饰键的按键一样）。
#[test]
#[cfg(target_os = "macos")]
fn text_editing_keys_do_nothing_in_an_exited_pane() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.main_message(MainMsg::ChildExit(fake.pane, None));
    typed(&fake);
    app.handle_key(
        WIN,
        chord_key(
            sotty_core::NamedKey::ArrowLeft,
            sotty_core::Modifiers::SUPER,
        ),
    );
    assert!(app.panes.get(fake.pane).is_some());
    assert_eq!(typed(&fake), (Vec::new(), 0));
}

/// 端到端，内核是真的 sotty-vt：程序开着 kitty 键盘协议（`CSI > 1 u`）时，文字编辑键照样发
/// ^A ^E ^U ESC-b ESC-f，不按协议编码。关掉 `macos_text_editing` 以后按协议编码：⌘⌫ 变成
/// `CSI 127;9u`，这也说明协议确实开着。程序在 raw 模式下把收到的字节原样写进文件。
#[test]
#[cfg(target_os = "macos")]
fn text_editing_keys_skip_the_kitty_protocol() {
    use sotty_core::Modifiers as M;
    use sotty_core::NamedKey::{ArrowLeft, ArrowRight, Backspace};
    let want = b"\x01\x05\x15\x1bb\x1bf\x1b[127;9u";
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("typed");
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let script = format!(
        r"stty raw -echo; printf '\033[>1u\033]0;ready\007'; dd bs=1 count={} of='{}' 2>/dev/null; exec sleep 30",
        want.len(),
        out.display()
    );
    let tab = super::events::open_vt_tab(&mut app, &script);
    wait_until("the program to turn on the kitty protocol", || {
        app.panes
            .focused(tab)
            .is_some_and(|p| p.core().lock().title() == "ready")
    });
    for (key, mods) in [
        (ArrowLeft, M::SUPER),
        (ArrowRight, M::SUPER),
        (Backspace, M::SUPER),
        (ArrowLeft, M::ALT),
        (ArrowRight, M::ALT),
    ] {
        app.handle_key(WIN, chord_key(key, mods));
    }
    app.config.keyboard.macos_text_editing = false;
    app.shortcuts =
        crate::shortcuts::Snapshot::compile(app.config.shortcuts.clone(), false).unwrap();
    app.handle_key(WIN, chord_key(Backspace, M::SUPER));
    wait_until("the program to read every byte", || {
        std::fs::metadata(&out).is_ok_and(|m| m.len() >= want.len() as u64)
    });
    assert_eq!(
        std::fs::read(&out).unwrap().escape_ascii().to_string(),
        want.escape_ascii().to_string()
    );
}

/// 交给程序的输入清掉选区：打字、组字、上屏，开着鼠标上报时的点击和滚轮。单按修饰键和上报出去
/// 的指针移动不清。假内核的 Clear 不改它的选区文字，每一步都还“有选区”，数的是清了几次。
#[test]
#[cfg(target_os = "macos")]
fn input_handed_to_the_program_clears_the_selection() {
    use crate::fake_core::Call;
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (800, 500), 1.0);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    *fake.selection.lock().unwrap() = Some("picked".into());
    let clears = |fake: &FakeTab| {
        std::mem::take(&mut *fake.calls.lock().unwrap())
            .iter()
            .filter(|c| matches!(c, Call::Select(sotty_core::SelectOp::Clear)))
            .count()
    };

    let mut typed = plain_key('a');
    typed.event.text = Some("a".into());
    h.app.handle_key(WIN, typed);
    assert_eq!(clears(&fake), 1, "typing");
    // kitty 键盘协议下单按 Shift 也发给程序（假内核有 text 就算发了），但不算打字。
    let mut shift = plain_key('a');
    shift.event.logical = sotty_core::Key::Named(sotty_core::NamedKey::Shift);
    shift.event.text = Some(String::new());
    shift.modifier_only = true;
    h.app.handle_key(WIN, shift);
    assert_eq!(clears(&fake), 0, "a lone modifier");

    let preedit = |text: &str| Preedit {
        text: text.into(),
        cursor: None,
        clusters: Vec::new(),
    };
    h.app.preedit(WIN, Some(preedit("n")));
    assert_eq!(clears(&fake), 1, "composing");
    h.app.ime_commit(WIN, "你");
    assert_eq!(clears(&fake), 2, "ending the composition, then the commit");

    let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
    let at = (grid.x + 20.0, grid.y + grid.h / 2.0);
    fake.modes.lock().unwrap().mouse = sotty_core::MouseTracking::Motion;
    h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
    assert_eq!(clears(&fake), 0, "a reported move");
    clicks_at(&mut h.app, at, Some(1));
    assert_eq!(clears(&fake), 2, "a reported press and release");
    h.app
        .scroll_wheel(WIN, crate::mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 });
    assert_eq!(clears(&fake), 1, "a reported wheel");
}
