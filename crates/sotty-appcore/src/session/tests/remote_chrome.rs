use super::*;

#[test]
#[cfg(unix)]
fn control_change_cancels_pending_paste_and_local_pressed_state() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let first = open_fake_tab(&mut app, "exec sleep 30", None);
    let second = split_fake(&mut app, first.tab, "exec sleep 30");
    app.image_pastes.push(ImagePaste {
        id: 7,
        change_count: None,
        panes: vec![first.pane, second.pane],
    });
    app.panes.get_mut(second.pane).unwrap().composing = true;
    let event = sotty_core::KeyEvent {
        logical: sotty_core::Key::Char('a'),
        unmodified: sotty_core::Key::Char('a'),
        base_layout: None,
        location: sotty_core::KeyLocation::Standard,
        state: sotty_core::KeyState::Press,
        mods: sotty_core::Modifiers::empty(),
        text: None,
    };
    let keys = &mut app.windows.get_mut(WIN).unwrap().held_keys;
    keys.press(crate::input::PhysicalKeyId(1), first.pane, &event);
    keys.press(crate::input::PhysicalKeyId(2), second.pane, &event);
    app.control_changed(second.pane);
    assert!(!app.panes.get(second.pane).unwrap().composing);
    assert_eq!(app.image_pastes[0].panes, [first.pane]);
    let keys = &mut app.windows.get_mut(WIN).unwrap().held_keys;
    assert!(keys.holds(crate::input::PhysicalKeyId(1)));
    assert!(!keys.holds(crate::input::PhysicalKeyId(2)));
    let read = ImageRead {
        id: 7,
        outcome: ImageOutcome::Nothing,
    };
    app.image_read(read);
    assert!(second.pasted().is_empty());
}
