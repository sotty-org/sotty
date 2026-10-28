use super::*;
use crate::remote_chrome::Notice;

impl Session {
    /// 指针下是不是被控制的区域、在不在收回按钮上。按当前的布局找，不用上一帧的缓存；resize 或
    /// 拖动 pane 后不会命中旧按钮。整个 Kelp 被控制时是整个网格区（控制条和下面的 pane），
    /// 按 pane 控制时是那个 pane。按钮只认控制条上的那个矩形；区域里的其余地方吃掉鼠标，不交给
    /// 终端，也不能选中文字。
    pub(super) fn remote_under(&self, win: WindowId, pos: (f64, f64)) -> Option<(PaneId, bool)> {
        let w = self.windows.view(win)?;
        let at = Self::logical(w, pos);
        let on_button = |area: Rect| {
            crate::remote_chrome::contains(
                crate::remote_chrome::button(crate::remote_chrome::bar(area)),
                at,
            )
        };
        if self.remote.instance.is_some() || self.remote.instance_unowned {
            let area = w.chrome.grid;
            return crate::remote_chrome::contains(area, at).then(|| {
                (
                    self.active_pane_id(win).unwrap_or(PaneId::from_raw(0)),
                    on_button(area),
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
            let pane = self.panes.get(id)?;
            (!pane.control.local && crate::remote_chrome::contains(rect, at))
                .then(|| (id, on_button(rect)))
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

    /// 整个 Kelp 被控制的状态变了：控制条出现或消失，pane 让开或收回那一条高度（下一轮按新的
    /// 网格区 resize 手机没改过尺寸的 pane）。
    pub(super) fn sync_control_bar(&mut self, win: WindowId) {
        let want = self.remote.instance.is_some() || self.remote.instance_unowned;
        if let Some(w) = self.windows.view_mut(win)
            && w.control_bar != want
        {
            w.control_bar = want;
            self.grid_changed(win);
        }
    }

    /// 被控制的窗口里按了键：按键不进终端，控制条闪一下。只要一帧，之后每帧按剩下的强度画，
    /// 闪完就不再要帧（`paint_frame`）。
    pub(super) fn flash_control(&mut self, win: WindowId) {
        let now = self.now();
        if let Some(ws) = self.windows.get_mut(win) {
            ws.control_flash = Some(now);
        }
        self.redraw_layer(win, Layer::Grid);
    }

    /// `win` 里有没有被控制的地方：整个 Kelp，或者活动 tab 里的某个 pane。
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

    /// 菜单的 Take Back Control：整个 Kelp 被控制时收回全部；否则收回活动 tab 里被控制的 pane。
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
        for win in self.windows.ids() {
            self.sync_control_bar(win);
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

/// 这一帧被控制的标记要画成什么样。和上一帧一样就不重建 `remote_ui`。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RemoteScene {
    /// 控制条：矩形、说明、按钮高亮。
    pub(super) bars: Vec<(Rect, Notice, bool)>,
    /// 手机看到的范围：pane 里画终端的那一块、手机尺寸的网格、角上的标签。
    pub(super) frames: Vec<(Rect, Rect, String)>,
    /// 外圈描边围着的网格区。
    pub(super) ring: Option<Rect>,
    /// 闪烁的强度，量化到 0–255，闪完是 0。
    pub(super) flash: u8,
    pub(super) colors: UiColors,
}

impl RemoteScene {
    /// 按这一帧的布局（`w.split_layout`）和 pane 的控制状态排。`draw_rect` 是 pane 的终端画在
    /// 哪一块（和画网格时用的同一个）。
    pub(super) fn new(
        panes: &crate::panes::Panes<Pane>,
        hot: Option<PaneId>,
        w: &View,
        instance: Option<Notice>,
        draw_rect: impl Fn(&Pane, Rect) -> Rect,
        flash: f32,
        colors: &UiColors,
    ) -> RemoteScene {
        let mut bars = Vec::new();
        let mut frames = Vec::new();
        let whole = instance.is_some();
        let mut controlled = whole;
        if let Some(notice) = instance {
            bars.push((
                crate::remote_chrome::bar(w.chrome.grid),
                notice,
                hot.is_some(),
            ));
        }
        let m = w.renderer.cell_metrics();
        let scale = w.scale as f32;
        for &(id, rect) in &w.split_layout.panes {
            let Some(pane) = panes.get(id) else {
                continue;
            };
            if pane.control.local {
                continue;
            }
            controlled = true;
            if !whole && let Some(notice) = pane.control_notice() {
                bars.push((crate::remote_chrome::bar(rect), notice, hot == Some(id)));
            }
            if let Some((device, size)) = pane.phone_frame() {
                let area = draw_rect(pane, rect);
                let (x, y) = w.renderer.grid_origin_for(area, &pane.view);
                let grid = Rect::new(
                    x as f32 / scale,
                    y as f32 / scale,
                    f32::from(size.cols) * f32::from(m.cell_w) / scale,
                    f32::from(size.rows) * f32::from(m.cell_h) / scale,
                );
                let size = format!("{}×{}", size.cols, size.rows);
                let label = match device {
                    Some(device) => format!("{device} · {size}"),
                    None => size,
                };
                frames.push((area, grid, label));
            }
        }
        RemoteScene {
            bars,
            frames,
            ring: controlled.then_some(w.chrome.grid),
            flash: if flash > 0.0 {
                ((flash * 255.0).round() as u8).max(1)
            } else {
                0
            },
            colors: colors.clone(),
        }
    }

    pub(super) fn build(&self, ui: &mut UiList) {
        ui.clear();
        for (area, grid, label) in &self.frames {
            crate::remote_chrome::append_phone_frame(ui, *area, *grid, label, &self.colors);
        }
        for (bar, notice, hot) in &self.bars {
            crate::remote_chrome::append_bar(
                ui,
                *bar,
                notice,
                *hot,
                f32::from(self.flash) / 255.0,
                &self.colors,
            );
        }
        if let Some(area) = self.ring {
            crate::remote_chrome::append_ring(ui, area, &self.colors);
        }
    }
}
