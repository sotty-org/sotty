//! 前端交进来的中立输入（`docs/design/macos-shell.md` §3.4）。Swift 外壳在 sotty-ffi 里翻译。

use std::collections::HashMap;

use sotty_core::{Key, KeyEvent, KeyLocation, KeyState, Modifiers};

use crate::pane_tree::PaneId;

/// 物理键的编号，只用来配对按下和松开。macOS 上是原生的 keyCode（`NSEvent.keyCode`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PhysicalKeyId(pub u32);

/// 一次按键。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyInput {
    /// 交给内核编码的事件：按下、重复还是松开看 `state`。它的 `mods` 只给内核编码用，可能调整
    /// 过：在 macOS 上，只按着右 Option 并且打出了可打印字符时去掉 ALT（字符已经是 Option 组合出来
    /// 的，否则 legacy 编码会在它前面多加一个 ESC）。别的平台、没打出可打印字符时和 `mods` 一样。
    pub event: KeyEvent,
    /// 用户实际按着的修饰键，没有调整过。查快捷键（`commands::dispatch`）和判断要不要关掉已退出
    /// 的 pane（[`closes_exited_pane`]）都用它，不用 `event.mods`。用 `event.mods` 的话，右
    /// Option+字符 的 ALT 已经去掉：带 Option 的快捷键查不到，而且这个组合会被当成普通键，把已
    /// 退出的 pane 关掉。
    pub mods: Modifiers,
    pub physical: PhysicalKeyId,
    /// 单按修饰键产生的事件（Shift、Fn、Caps Lock 等；winit 为它们发 KeyboardInput，
    /// Swift 是 flagsChanged）。
    pub modifier_only: bool,
}

/// 子进程退出后，哪些按键会关掉这个 pane（最后一个 pane 时连 tab 一起关）。单按修饰键不算，
/// 带 Cmd、Ctrl、Option 的组合也不算：否则按 Cmd+T 时 Cmd 一按下 pane 就没了，Cmd+Tab 切到
/// 别的应用也会把它关掉。死键算普通键。
pub fn closes_exited_pane(input: &KeyInput) -> bool {
    !input.modifier_only
        && !input
            .mods
            .intersects(Modifiers::SUPER | Modifiers::CTRL | Modifiers::ALT)
}

/// 按下已经交给内核的键。kitty 键盘协议要求按下和松开成对：只有按下发过的键才发松开，
/// 而且发给当时收到按下的 pane。修饰键在松开时是什么状态无关紧要。
#[derive(Debug, Default)]
pub struct HeldKeys(HashMap<PhysicalKeyId, Held>);

/// 交给内核的按下事件里，松开时还要用的部分。不存文字：松开不带文字，按键时也就不用为它
/// 再分配一份。
#[derive(Clone, Copy, Debug)]
struct Held {
    pane: PaneId,
    logical: Key,
    unmodified: Key,
    base_layout: Option<char>,
    location: KeyLocation,
    mods: Modifiers,
}

impl HeldKeys {
    /// 记下交给内核的按下事件，松开时沿用它算好的修饰键。
    pub fn press(&mut self, key: PhysicalKeyId, pane: PaneId, event: &KeyEvent) {
        self.0.insert(
            key,
            Held {
                pane,
                logical: event.logical,
                unmodified: event.unmodified,
                base_layout: event.base_layout,
                location: event.location,
                mods: event.mods,
            },
        );
    }

    /// 这个键的按下发给过哪个 pane、当时交给内核的修饰键；没发过（被快捷键、菜单吃掉）就是
    /// `None`。
    pub fn release(&mut self, key: PhysicalKeyId) -> Option<(PaneId, Modifiers)> {
        self.0.remove(&key).map(|held| (held.pane, held.mods))
    }

    /// 这个键的按下交给过内核、还没松开。
    pub fn holds(&self, key: PhysicalKeyId) -> bool {
        self.0.contains_key(&key)
    }

    /// 控制权换代时只忘掉旧控制者的按下，不把松开补发给新控制者。
    pub fn forget_pane(&mut self, pane: PaneId) {
        self.0.retain(|_, held| held.pane != pane);
    }

    /// 失焦时用：为每个还按着的键造一个松开事件（不带文字），并清空记录。
    pub fn release_all(&mut self) -> Vec<(PaneId, KeyEvent)> {
        self.0
            .drain()
            .map(|(_, held)| {
                let event = KeyEvent {
                    logical: held.logical,
                    unmodified: held.unmodified,
                    base_layout: held.base_layout,
                    location: held.location,
                    state: KeyState::Release,
                    mods: held.mods,
                    text: None,
                };
                (held.pane, event)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use sotty_core::{Key, KeyLocation, NamedKey};

    use super::*;
    use crate::pane_tree::PaneIds;

    fn input(key: Key, mods: Modifiers, modifier_only: bool) -> KeyInput {
        KeyInput {
            event: KeyEvent {
                logical: key,
                unmodified: key,
                base_layout: None,
                location: KeyLocation::Standard,
                state: KeyState::Press,
                mods,
                text: None,
            },
            mods,
            physical: PhysicalKeyId(0),
            modifier_only,
        }
    }

    #[test]
    fn plain_keys_close_an_exited_pane_but_modifiers_and_chords_do_not() {
        let none = Modifiers::empty();
        assert!(closes_exited_pane(&input(Key::Char('a'), none, false)));
        assert!(closes_exited_pane(&input(
            Key::Named(NamedKey::Enter),
            none,
            false
        )));
        assert!(closes_exited_pane(&input(
            Key::Char('A'),
            Modifiers::SHIFT,
            false
        )));
        // 死键和认不出的键：前端给的是 Unidentified，不是单按修饰键，照样关。
        assert!(closes_exited_pane(&input(Key::Unidentified, none, false)));
        // 单按 Fn 也是 Unidentified，但前端标了 modifier_only。
        assert!(!closes_exited_pane(&input(Key::Unidentified, none, true)));
        assert!(!closes_exited_pane(&input(
            Key::Named(NamedKey::Shift),
            Modifiers::SHIFT,
            true
        )));
        for mods in [Modifiers::SUPER, Modifiers::CTRL, Modifiers::ALT] {
            assert!(
                !closes_exited_pane(&input(Key::Char('t'), mods, false)),
                "{mods:?}"
            );
        }
    }

    #[test]
    fn forgetting_a_controller_preserves_other_panes_held_keys() {
        let mut ids = PaneIds::default();
        let (a, b) = (ids.alloc(), ids.alloc());
        let event = input(Key::Char('a'), Modifiers::empty(), false).event;
        let mut held = HeldKeys::default();
        held.press(PhysicalKeyId(1), a, &event);
        held.press(PhysicalKeyId(2), b, &event);
        held.forget_pane(a);
        assert_eq!(held.release(PhysicalKeyId(1)), None);
        assert_eq!(
            held.release(PhysicalKeyId(2)),
            Some((b, Modifiers::empty()))
        );
    }

    #[test]
    fn key_releases_pair_with_forwarded_presses() {
        let mut ids = PaneIds::default();
        let (a, b) = (ids.alloc(), ids.alloc());
        let t = PhysicalKeyId(0x11);
        let w = PhysicalKeyId(0x0d);
        let press = |mods| KeyEvent {
            text: Some("t".into()),
            ..input(Key::Char('t'), mods, false).event
        };
        let mut held = HeldKeys::default();

        // 先按 t（交给内核），再按 Cmd，然后松开 t：松开照样要发，发给收到按下的 pane，
        // 修饰键用按下时的（这里是空），不用松开时的 Cmd。
        held.press(t, a, &press(Modifiers::empty()));
        assert_eq!(held.release(t), Some((a, Modifiers::empty())));
        assert!(held.release(t).is_none(), "only once");

        // Cmd+W 的按下被快捷键或菜单吃掉，从没 press 过，松开也不发。
        assert!(held.release(w).is_none());

        // 按下发给 a，切到 b 之后才松开：松开仍然属于 a。
        held.press(t, a, &press(Modifiers::empty()));
        assert_eq!(held.release(t).map(|(pane, _)| pane), Some(a));

        // 失焦：为还按着的键造松开事件，修饰键不变，不带文字；之后记录清空。
        held.press(t, b, &press(Modifiers::SHIFT));
        let released = held.release_all();
        assert_eq!(released.len(), 1);
        let (pane, ev) = &released[0];
        assert_eq!(*pane, b);
        assert_eq!(
            *ev,
            KeyEvent {
                state: KeyState::Release,
                text: None,
                ..press(Modifiers::SHIFT)
            }
        );
        assert!(held.release(t).is_none());
    }
}
