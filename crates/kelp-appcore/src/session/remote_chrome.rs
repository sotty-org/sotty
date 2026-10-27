use super::*;

impl Session {
    /// 找当前布局下的遮罩，而不是上一帧的缓存；resize 或拖动 pane 后不会命中旧按钮。
    pub(super) fn remote_under(&self, win: WindowId, pos: (f64, f64)) -> Option<(PaneId, bool)> {
        let w = self.windows.view(win)?;
        let at = Self::logical(w, pos);
        if self.instance_control_label().is_some() {
            let rect = w.chrome.grid;
            return crate::remote_chrome::contains(rect, at).then(|| {
                (
                    self.active_pane_id(win).unwrap_or(PaneId::from_raw(0)),
                    crate::remote_chrome::contains(crate::remote_chrome::button(rect), at),
                )
            });
        }
        let tree = self.panes.tree(self.active_tab(win)?)?;
        if !self.panes.values().any(|pane| !pane.control.local) {
            return None;
        }
        let mut layout = crate::pane_tree::Layout::default();
        tree.layout(&layout_params(w), &mut layout);
        layout.panes.iter().find_map(|&(id, rect)| {
            let pane = self.panes.get(id)?;
            (!pane.control.local && crate::remote_chrome::contains(rect, at)).then(|| {
                (
                    id,
                    crate::remote_chrome::contains(crate::remote_chrome::button(rect), at),
                )
            })
        })
    }

    /// 遮罩上的按键不进入终端；只有左键在同一个按钮上按下、松开才收回。
    pub(super) fn remote_mouse_button(
        &mut self,
        win: WindowId,
        button: Option<kelp_core::MouseButton>,
        pressed: bool,
    ) -> bool {
        let hit = self
            .windows
            .get(win)
            .and_then(|w| w.pointer)
            .and_then(|pos| self.remote_under(win, pos));
        if button == Some(kelp_core::MouseButton::Left) {
            if pressed {
                if let Some(w) = self.windows.get_mut(win) {
                    w.remote_press = hit.filter(|(_, button)| *button).map(|(pane, _)| pane);
                }
            } else if let Some(pane) = self
                .windows
                .get_mut(win)
                .and_then(|w| w.remote_press.take())
            {
                if hit == Some((pane, true)) {
                    let _ = self.take_local_control(pane);
                }
                self.redraw(win);
                return true;
            }
        }
        if hit.is_some() && !pressed {
            self.end_mouse_gesture(win, self.active_pane_id(win));
        }
        hit.is_some()
    }

    /// 切换控制者只丢弃本地暂态，不给新控制代际补发旧按键或鼠标松开。
    pub(super) fn control_changed(&mut self, pane: PaneId) {
        if !self.direct.peers.is_empty() {
            self.direct.catalog_at = Some(Instant::now());
        }
        self.cancel_composition_of(pane);
        #[cfg(unix)]
        for pending in &mut self.image_pastes {
            pending.panes.retain(|&id| id != pane);
        }
        let Some(win) = self
            .panes
            .tab_of(pane)
            .and_then(|tab| self.windows.of_tab(tab))
        else {
            return;
        };
        let focused = self.active_pane_id(win) == Some(pane);
        if let Some(w) = self.windows.view_mut(win) {
            #[cfg(target_os = "macos")]
            {
                let (_, effects) = w
                    .sheets
                    .withdraw(|p| matches!(p, Pending::Paste { pane: id, .. } if *id == pane));
                self.effects.push_sheets(win, effects);
            }
            if focused {
                w.dropped.clear();
            }
        }
        if focused {
            self.end_mouse_gesture(win, None);
            self.set_hover(win, None);
        }
        if let Some(ws) = self.windows.get_mut(win) {
            ws.held_keys.forget_pane(pane);
            ws.remote_press = None;
            if focused {
                ws.pixel_scroll = Default::default();
                ws.clicks = Default::default();
                ws.handle = None;
                ws.view_text.show(None);
            }
        }
        self.redraw(win);
    }
}
