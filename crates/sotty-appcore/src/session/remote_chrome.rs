use super::*;
use crate::remote_chrome::Mask;
use sotty_render::ui::Rgba;

impl Session {
    /// 指针下是不是被控制的区域、在不在收回按钮上。按当前的布局找，不用上一帧的缓存；resize 或
    /// 拖动 pane 后不会命中旧按钮。整个 Sotty 被控制时是整个网格区，按 pane 控制时是那个 pane。
    /// 按钮只认遮罩上的那个矩形；区域里的其余地方吃掉鼠标，不交给终端，也不能选中文字。
    pub(super) fn remote_under(&self, win: WindowId, pos: (f64, f64)) -> Option<(PaneId, bool)> {
        let w = self.windows.view(win)?;
        let at = Self::logical(w, pos);
        let on_button = |area: Rect, mask: &Mask| {
            crate::remote_chrome::contains(crate::remote_chrome::button(area, mask), at)
        };
        if let Some(mask) = self.instance_mask() {
            let area = w.chrome.grid;
            return crate::remote_chrome::contains(area, at).then(|| {
                (
                    self.active_pane_id(win).unwrap_or(PaneId::from_raw(0)),
                    on_button(area, &mask),
                )
            });
        }
        if self.remote.controlled.is_empty() && self.panes.values().all(|pane| pane.control.local) {
            return None;
        }
        let tree = self.panes.tree(self.active_tab(win)?)?;
        let mut layout = crate::pane_tree::Layout::default();
        tree.layout(&layout_params(w), &mut layout);
        layout.panes.iter().find_map(|&(id, rect)| {
            let mask = self.panes.get(id)?.control_notice().map(Mask::compact)?;
            crate::remote_chrome::contains(rect, at).then(|| (id, on_button(rect, &mask)))
        })
    }

    /// 指针挪到了 `hit`（[`Session::remote_under`] 的结果）：收回按钮的高亮变了才重画。
    pub(super) fn remote_hover(&mut self, win: WindowId, hit: Option<(PaneId, bool)>) {
        let hot = hit.filter(|&(_, button)| button).map(|(id, _)| id);
        if let Some(ws) = self.windows.get_mut(win)
            && ws.remote_hot != hot
        {
            ws.remote_hot = hot;
            self.redraw_layer(win, Layer::Grid);
        }
    }

    /// 控制实例的手机正在看的终端：这条连接最近打开的 view。手机一次只看一个终端，换终端时先
    /// 关掉旧的 view；view 的编号只增不减，最大的就是最近打开的。
    pub(super) fn phone_pane(&self) -> Option<PaneId> {
        let connection = self.remote.instance.as_ref()?.connection;
        self.remote
            .views
            .iter()
            .filter(|(_, (c, _))| *c == connection)
            .max_by_key(|(view, _)| view.0)
            .map(|(_, &(_, pane))| pane)
    }

    /// 整个 Sotty 被控制、或者实例租约放掉以后谁也没在控制时，每个窗口终端区上的遮罩。
    pub(super) fn instance_mask(&self) -> Option<Mask> {
        let working = self
            .phone_pane()
            .and_then(|id| self.panes.get(id))
            .map(|pane| pane.title.clone());
        Some(Mask::full(self.instance_notice()?, working))
    }

    /// `connection` 打开或关掉了一个 view：它控制着整个 Sotty 时，遮罩上写的终端可能换了。
    pub(super) fn watched_changed(&self, connection: crate::remote::Connection) {
        if self
            .remote
            .instance
            .as_ref()
            .is_some_and(|r| r.connection == connection)
        {
            self.instance_mask_changed();
        }
    }

    /// 遮罩上的字变了（手机换了终端、手机在看的终端改了标题或关掉了）：整个 Sotty 被控制时每个
    /// 窗口都有遮罩，都要重画网格层。
    pub(super) fn instance_mask_changed(&self) {
        if self.remote.instance.is_none() && !self.remote.instance_unowned {
            return;
        }
        for win in self.windows.ids() {
            self.redraw_layer(win, Layer::Grid);
        }
    }

    /// 被控制的窗口里按了键：按键不进终端，遮罩上的按钮闪一下。只要一帧，之后每帧按剩下的强度画，
    /// 闪完就不再要帧（`paint_frame`）。
    pub(super) fn flash_control(&mut self, win: WindowId) {
        let now = self.now();
        if let Some(ws) = self.windows.get_mut(win) {
            ws.control_flash = Some(now);
        }
        self.redraw_layer(win, Layer::Grid);
    }

    /// 活动 pane 被控制着、但另一头已经没人（设备放掉了租约，或者断线了）：在 Mac 上打字就直接
    /// 收回，字照常进终端，不用先点 Take Back Control。手机还连着在控制时照旧挡住。
    pub(super) fn take_back_if_abandoned(&mut self, win: WindowId) {
        let abandoned = self.active_pane(win).is_some_and(|p| {
            !p.control.local
                && !matches!(
                    p.control.owner(),
                    crate::remote::Owner::Remote {
                        connected: true,
                        ..
                    }
                )
        });
        if abandoned {
            self.take_back_control(win);
        }
    }

    /// `win` 里有没有被控制的地方：整个 Sotty，或者活动 tab 里的某个 pane。
    pub(super) fn window_controlled(&self, win: WindowId) -> bool {
        self.remote.instance.is_some()
            || self.remote.instance_unowned
            || self
                .active_tab(win)
                .and_then(|tab| self.panes.tree(tab))
                .is_some_and(|tree| {
                    tree.panes()
                        .into_iter()
                        .any(|id| self.panes.get(id).is_some_and(|p| !p.control.local))
                })
    }

    /// 菜单的 Take Back Control：整个 Sotty 被控制时收回全部；否则收回活动 tab 里被控制的 pane。
    pub(super) fn take_back_control(&mut self, win: WindowId) {
        if self.remote.instance.is_some() || self.remote.instance_unowned {
            self.take_local_instance_control();
            return;
        }
        let ids: Vec<PaneId> = self
            .active_tab(win)
            .and_then(|tab| self.panes.tree(tab))
            .map(|tree| {
                tree.panes()
                    .into_iter()
                    .filter(|&id| self.panes.get(id).is_some_and(|p| !p.control.local))
                    .collect()
            })
            .unwrap_or_default();
        for id in ids {
            let _ = self.take_local_control(id);
        }
    }

    /// 被控制的区域里的鼠标键不进入终端；只有左键在同一个按钮上按下、松开才收回。
    pub(super) fn remote_mouse_button(
        &mut self,
        win: WindowId,
        button: Option<sotty_core::MouseButton>,
        pressed: bool,
    ) -> bool {
        let hit = self
            .windows
            .get(win)
            .and_then(|w| w.pointer)
            .and_then(|pos| self.remote_under(win, pos));
        if button == Some(sotty_core::MouseButton::Left) {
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
            ws.remote_hot = None;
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

/// 这一帧的遮罩要画成什么样。和上一帧一样就不重建 `remote_ui`。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RemoteScene {
    /// 每块遮罩：盖住的区域、写什么、按钮高亮。
    pub(super) masks: Vec<(Rect, Mask, bool)>,
    /// 闪烁的强度，量化到 0–255，闪完是 0。
    pub(super) flash: u8,
    /// 终端的背景色：遮罩的底色从它来。
    pub(super) bg: Rgba,
    pub(super) colors: UiColors,
}

impl RemoteScene {
    /// 按这一帧的布局（`w.split_layout`）和 pane 的控制状态排。整个 Sotty 被控制（`instance`）时
    /// 一块遮罩盖住整个网格区，否则每个不在本地控制的 pane 一块紧凑的。
    pub(super) fn new(
        panes: &crate::panes::Panes<Pane>,
        hot: Option<PaneId>,
        w: &View,
        instance: Option<Mask>,
        flash: f32,
        bg: Rgba,
        colors: &UiColors,
    ) -> RemoteScene {
        let masks = match instance {
            Some(mask) => vec![(w.chrome.grid, mask, hot.is_some())],
            None => w
                .split_layout
                .panes
                .iter()
                .filter_map(|&(id, rect)| {
                    let notice = panes.get(id)?.control_notice()?;
                    Some((rect, Mask::compact(notice), hot == Some(id)))
                })
                .collect(),
        };
        RemoteScene {
            masks,
            flash: if flash > 0.0 {
                ((flash * 255.0).round() as u8).max(1)
            } else {
                0
            },
            bg,
            colors: colors.clone(),
        }
    }

    pub(super) fn build(&self, ui: &mut UiList) {
        ui.clear();
        for (area, mask, hot) in &self.masks {
            crate::remote_chrome::append_mask(
                ui,
                *area,
                mask,
                *hot,
                f32::from(self.flash) / 255.0,
                self.bg,
                &self.colors,
            );
        }
    }
}
