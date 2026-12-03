//! 鼠标：滚轮和触控板滚动、选区手势、鼠标上报。把前端给的输入换成交给内核的操作，按终端
//! 模式决定交给谁。只有纯计算（时间由调用方传入），app 和 pane 负责调用。

use std::time::{Duration, Instant};

use sotty_core::{
    Key, KeyEvent, KeyLocation, KeyState, Modes, Modifiers, MouseButton, MouseEventKind,
    MouseTracking, NamedKey, SelectOp, SelectionKind, ViewPoint, Viewport,
};

/// 一次滚动的量，正负号和 winit 一样：正数是内容往下（往右）走，也就是往回看历史。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollDelta {
    /// 滚轮的格数（winit 的 `LineDelta`）。
    Lines { x: f32, y: f32 },
    /// 触控板这类精确滚动，物理像素（winit 的 `PixelDelta`）。
    Pixels { x: f64, y: f64 },
}

/// 鼠标滚轮每格滚几行。
pub const LINES_PER_NOTCH: f32 = 3.0;

/// 触控板的像素级滚动：按像素累加，满一行高才滚一行，余数留到下一次；方向变了余数清零，
/// 免得反向时先要"还"掉上一个方向攒下的半行。
#[derive(Debug, Default)]
pub struct PixelScroll {
    pending: f64,
}

impl PixelScroll {
    /// 加上 `dy` 个物理像素（正数是往回看历史），返回这次要滚的行数。
    pub fn add(&mut self, dy: f64, line_px: f64) -> i32 {
        if line_px <= 0.0 || dy == 0.0 {
            return 0;
        }
        if self.pending != 0.0 && dy.signum() != self.pending.signum() {
            self.pending = 0.0;
        }
        self.pending += dy;
        let lines = (self.pending / line_px).trunc();
        self.pending -= lines * line_px;
        lines as i32
    }

    pub fn reset(&mut self) {
        self.pending = 0.0;
    }
}

/// 滚动量 → 行数（正数往回看历史，和 `ViewportScroll::Lines`、滚轮上报的方向一致）。
/// `line_px` 是一行的物理像素高度。
pub fn wheel_lines(delta: ScrollDelta, line_px: f64, pixels: &mut PixelScroll) -> i32 {
    match delta {
        ScrollDelta::Lines { y, .. } => {
            pixels.reset();
            let lines = (y * LINES_PER_NOTCH).round() as i32;
            // 有的鼠标一格报 0.1 之类的小数：至少滚一行，不能吞掉。
            if lines == 0 && y != 0.0 {
                y.signum() as i32
            } else {
                lines
            }
        }
        ScrollDelta::Pixels { y, .. } => pixels.add(y, line_px),
    }
}

/// macOS 上按住 Shift 拨鼠标滚轮，系统会把竖向滚动换成横向（y 是 0、量在 x 上）。Shift 加
/// 滚轮是用来绕过鼠标上报、滚视口的，所以这时把横向的量当成竖向。【推断】方向和不按 Shift
/// 时一致，待手动验证。
pub fn vertical(delta: ScrollDelta, shift: bool) -> ScrollDelta {
    match delta {
        ScrollDelta::Lines { x, y } if shift && y == 0.0 => ScrollDelta::Lines { x: 0.0, y: x },
        ScrollDelta::Pixels { x, y } if shift && y == 0.0 => ScrollDelta::Pixels { x: 0.0, y: x },
        other => other,
    }
}

/// 这次滚动交给谁。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelTarget {
    /// 程序开了鼠标上报：按滚轮事件发给它。
    Program,
    /// alt screen 开了 1007：转成方向键（vim、less 这类全屏程序靠它滚）。
    Arrows,
    /// 滚视口，看 scrollback。
    Viewport,
}

/// 按住 Shift 时一律滚视口，绕过程序的鼠标上报（和选区的规则一样）。
pub fn wheel_target(modes: &Modes, shift: bool) -> WheelTarget {
    if shift {
        WheelTarget::Viewport
    } else if modes.mouse != MouseTracking::Off {
        WheelTarget::Program
    } else if modes.alt_screen && modes.alternate_scroll {
        WheelTarget::Arrows
    } else {
        WheelTarget::Viewport
    }
}

/// 视口往 `lines` 的方向还能不能动。惯性滚动到顶或到底以后就不必再滚、再重画。
pub fn viewport_can_move(viewport: Viewport, lines: i32) -> bool {
    match lines {
        0 => false,
        n if n > 0 => viewport.display_offset < viewport.history,
        _ => viewport.display_offset > 0,
    }
}

/// 1007 用的方向键：往回看历史（正数）是上箭头。
pub fn arrow_key(lines: i32) -> KeyEvent {
    let named = if lines > 0 {
        NamedKey::ArrowUp
    } else {
        NamedKey::ArrowDown
    };
    KeyEvent {
        logical: Key::Named(named),
        unmodified: Key::Named(named),
        base_layout: None,
        location: KeyLocation::Standard,
        state: KeyState::Press,
        mods: Modifiers::empty(),
        text: None,
    }
}

/// 右键（或 macOS 惯例的 Ctrl+左键）交给谁。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RightClick {
    /// 程序开了鼠标上报：照旧走 [`Pointer`]，上报给程序。
    Report,
    /// 弹右键菜单，不进 [`Pointer`]（所以不清选区，菜单里的 Copy 能用）。
    Menu,
}

/// 这次按下是不是"右键"，交给谁。右键、Ctrl+左键算；程序开了鼠标上报并且没按 Shift 时
/// 交给程序（程序收到的是原样的键和修饰键），否则弹菜单。别的按下（不带 Ctrl 的左键、
/// 中键）是 `None`，照旧走 [`Pointer`]。
pub fn context_click(button: MouseButton, modes: &Modes, mods: Modifiers) -> Option<RightClick> {
    let contextual = match button {
        MouseButton::Right => true,
        MouseButton::Left => mods.contains(Modifiers::CTRL),
        _ => false,
    };
    if !contextual {
        return None;
    }
    Some(
        if modes.mouse != MouseTracking::Off && !mods.contains(Modifiers::SHIFT) {
            RightClick::Report
        } else {
            RightClick::Menu
        },
    )
}

/// 拖到网格上下边缘以外时，每隔这么久自动滚一次。
pub const AUTOSCROLL_EVERY: Duration = Duration::from_millis(50);
/// 自动滚动每次最多滚几行（离边缘越远滚得越快）。
const AUTOSCROLL_MAX_LINES: i32 = 10;

/// 鼠标操作要交给内核的事。上报的坐标、像素和修饰键由 app 补上。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Out {
    Select(SelectOp),
    Report(MouseEventKind),
}

/// 一次按下到松开之间在做什么。
#[derive(Clone, Debug, PartialEq, Eq)]
enum Gesture {
    /// 发给开了鼠标上报的程序。按下的顺序记着所有还按着的键：同时按两个键时，每个键松开
    /// 都要补一条 Release；拖动时报最后按下的那个。
    Report(Vec<MouseButton>),
    /// 拖选区。`started` 为假时还只是按下：单击不动不该留下一个字符宽的选区，挪到别的格子
    /// 才真正开始。起点在按下时用 `SelectOp::Arm` 交给内核，由内核跟着内容记（按下以后来了
    /// 输出、滚了视口、reflow 了，起点还在按下的那个字上）；`anchor` 只用来判断指针离开了
    /// 按下的格子没有。
    Select { anchor: ViewPoint, started: bool },
}

/// 鼠标在网格上的状态：当前手势、上次上报的格子。
#[derive(Debug, Default)]
pub struct Pointer {
    gesture: Option<Gesture>,
    /// 上次上报移动时的格子：同一个格子里的移动不重复上报（xterm 的做法）。
    reported_cell: Option<ViewPoint>,
    /// 最近一次移动所在的格子（自动滚动时用）。
    last_point: Option<ViewPoint>,
}

impl Pointer {
    /// 按下。`has_selection`：现在有没有选区（Shift+点击要扩展它）。`clicks` 是前端数的连击
    /// 次数（前端给的 `NSEvent.clickCount`，或者 Session 用 [`Clicks`] 自己数的），
    /// 按 1、2、3 循环解读：第四下当单击，0 也当单击。
    ///
    /// 上报手势里还有键按着、这次按下却不再上报（程序关掉了鼠标上报，或者按着 Shift）时，
    /// 先给那些键补发 Release，免得被新手势覆盖、程序永远等不到松开。
    pub fn press(
        &mut self,
        button: MouseButton,
        at: ViewPoint,
        mods: Modifiers,
        modes: &Modes,
        has_selection: bool,
        clicks: u8,
    ) -> Vec<Out> {
        let reporting = modes.mouse != MouseTracking::Off && !mods.contains(Modifiers::SHIFT);
        let mut outs = if !reporting && matches!(self.gesture, Some(Gesture::Report(_))) {
            self.cancel()
        } else {
            Vec::new()
        };
        outs.extend(self.press_inner(button, at, mods, modes, has_selection, clicks));
        outs
    }

    fn press_inner(
        &mut self,
        button: MouseButton,
        at: ViewPoint,
        mods: Modifiers,
        modes: &Modes,
        has_selection: bool,
        clicks: u8,
    ) -> Vec<Out> {
        self.last_point = Some(at);
        // 程序开了鼠标上报时，点击归程序；按住 Shift 时改为选区。
        if modes.mouse != MouseTracking::Off && !mods.contains(Modifiers::SHIFT) {
            match &mut self.gesture {
                Some(Gesture::Report(held)) => {
                    held.retain(|&b| b != button);
                    held.push(button);
                }
                _ => self.gesture = Some(Gesture::Report(vec![button])),
            }
            self.reported_cell = Some(at);
            return vec![Out::Report(MouseEventKind::Press(button))];
        }
        if button != MouseButton::Left {
            return Vec::new();
        }
        let clicks = (clicks.max(1) - 1) % 3 + 1;
        if clicks == 1 && mods.contains(Modifiers::SHIFT) && has_selection {
            self.gesture = Some(Gesture::Select {
                anchor: at,
                started: true,
            });
            return vec![Out::Select(SelectOp::Update { point: at })];
        }
        let kind = match clicks {
            2 => SelectionKind::Word,
            3 => SelectionKind::Line,
            _ if mods.contains(Modifiers::ALT) => SelectionKind::Block,
            _ => SelectionKind::Char,
        };
        if kind == SelectionKind::Word || kind == SelectionKind::Line {
            self.gesture = Some(Gesture::Select {
                anchor: at,
                started: true,
            });
            return vec![Out::Select(SelectOp::Start { point: at, kind })];
        }
        self.gesture = Some(Gesture::Select {
            anchor: at,
            started: false,
        });
        vec![Out::Select(SelectOp::Arm { point: at, kind })]
    }

    /// 移动到 `at`（已经贴到网格里）。`modes` 用来判断没按键时要不要上报移动（1003）。
    pub fn moved(&mut self, at: ViewPoint, modes: &Modes) -> Vec<Out> {
        self.last_point = Some(at);
        match &mut self.gesture {
            Some(Gesture::Report(held)) => {
                let button = held.last().copied();
                self.report_move(at, button)
            }
            Some(Gesture::Select { anchor, started }) => {
                // 还没离开按下的格子：不算拖。离开以后第一个 Update 让 Arm 记下的起点生效。
                if !*started {
                    if at == *anchor {
                        return Vec::new();
                    }
                    *started = true;
                }
                vec![Out::Select(SelectOp::Update { point: at })]
            }
            None if modes.mouse == MouseTracking::Motion => self.report_move(at, None),
            None => Vec::new(),
        }
    }

    pub fn release(&mut self, button: MouseButton) -> Vec<Out> {
        match &mut self.gesture {
            Some(Gesture::Report(held)) if held.contains(&button) => {
                held.retain(|&b| b != button);
                if held.is_empty() {
                    self.gesture = None;
                }
                vec![Out::Report(MouseEventKind::Release(button))]
            }
            Some(Gesture::Select { .. }) if button == MouseButton::Left => {
                self.gesture = None;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// 手势中途被打断（切 tab、关 tab、窗口失焦，这些时候可能收不到松开）：结束手势。
    /// 正在上报时，给每个还按着的键补一条 Release，免得程序以为键一直按着。
    pub fn cancel(&mut self) -> Vec<Out> {
        let outs = match self.gesture.take() {
            Some(Gesture::Report(held)) => held
                .into_iter()
                .map(|b| Out::Report(MouseEventKind::Release(b)))
                .collect(),
            _ => Vec::new(),
        };
        self.reported_cell = None;
        outs
    }

    /// 最近一次按下或移动所在的格子（指针已经离开窗口时，松开就报在这里）。
    pub fn last_point(&self) -> Option<ViewPoint> {
        self.last_point
    }

    /// 没有进行中的手势（没在拖选区、没有键在上报中按着）。
    pub fn idle(&self) -> bool {
        self.gesture.is_none()
    }

    /// 正在拖选区（已经开始），自动滚动只在这时有意义。
    pub fn selecting(&self) -> bool {
        matches!(self.gesture, Some(Gesture::Select { started: true, .. }))
    }

    /// 拖选途中视口滚了（滚轮、翻页、打字或粘贴滚回底部）：指针没动，底下换成了别的行，选区的
    /// 端点跟到指针现在所在的格子 `at`（已经贴到网格里）。只按下还没拖时不发：触控板的惯性
    /// 滚动会把一次普通的单击变成选区。
    pub fn scrolled(&mut self, at: ViewPoint) -> Vec<Out> {
        if !self.selecting() {
            return Vec::new();
        }
        self.last_point = Some(at);
        vec![Out::Select(SelectOp::Update { point: at })]
    }

    /// 自动滚动之后，选区的端点跟到视口边缘的那一行（列不变）。
    pub fn edge_update(&self, rows: u16, lines: i32) -> Option<Out> {
        let at = self.last_point?;
        let row = if lines > 0 { 0 } else { rows.saturating_sub(1) };
        Some(Out::Select(SelectOp::Update {
            point: ViewPoint { row, col: at.col },
        }))
    }

    fn report_move(&mut self, at: ViewPoint, button: Option<MouseButton>) -> Vec<Out> {
        if self.reported_cell == Some(at) {
            return Vec::new();
        }
        self.reported_cell = Some(at);
        vec![Out::Report(MouseEventKind::Move { button })]
    }
}

/// 拖选区时指针在网格上下边缘以外：返回每次自动滚几行（正数往回看历史）。`y` 是指针相对
/// 网格顶边的物理像素，`height` 是网格高度。在网格里面时是 0。
pub fn autoscroll_lines(y: f64, height: f64, cell_h: f64) -> i32 {
    if cell_h <= 0.0 {
        return 0;
    }
    let beyond = if y < 0.0 {
        -y
    } else if y >= height {
        y - height
    } else {
        return 0;
    };
    let lines = (1 + (beyond / cell_h) as i32).min(AUTOSCROLL_MAX_LINES);
    if y < 0.0 { lines } else { -lines }
}

/// 网格上左键的连击计数，结果交给 [`Pointer::press`]。两次点击间隔不超过系统的双击间隔、
/// 并且落在同一个格子上，算连击（双击、三击）。左键都算，不管这一下是发给程序还是选区，和
/// `NSEvent.clickCount` 一样。
#[derive(Debug, Default)]
pub struct Clicks {
    last: Option<(Instant, ViewPoint, u8)>,
}

impl Clicks {
    /// 第几次连击（1、2、3，然后回到 1）。
    pub fn press(&mut self, at: ViewPoint, now: Instant, interval: Duration) -> u8 {
        let count = match self.last {
            Some((t, p, n)) if p == at && now.duration_since(t) <= interval && n < 3 => n + 1,
            _ => 1,
        };
        self.last = Some((now, at, count));
        count
    }
}

/// 前端给的连击次数（`NSEvent.clickCount`，连着点会一直往上数）折成 1、2、3 循环，和
/// [`Clicks::press`] 一样：第四下回到单击。
pub fn wrap_click_count(n: u8) -> u8 {
    (n.max(1) - 1) % 3 + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_count_up_to_three_on_the_same_cell_in_time() {
        let mut clicks = Clicks::default();
        let at = ViewPoint { row: 0, col: 4 };
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let interval = Duration::from_millis(500);
        assert_eq!(clicks.press(at, ms(0), interval), 1);
        assert_eq!(clicks.press(at, ms(200), interval), 2);
        assert_eq!(clicks.press(at, ms(400), interval), 3);
        // 第四下回到单击。
        assert_eq!(clicks.press(at, ms(600), interval), 1);
        // 隔太久、或者换了格子，都不算连击。
        assert_eq!(clicks.press(at, ms(2000), interval), 1);
        assert_eq!(
            clicks.press(ViewPoint { row: 0, col: 5 }, ms(2100), interval),
            1
        );
    }

    #[test]
    fn click_counts_from_the_front_end_cycle_like_our_own() {
        let wrapped: Vec<u8> = (0..=7).map(wrap_click_count).collect();
        assert_eq!(wrapped, [1, 1, 2, 3, 1, 2, 3, 1]);
        assert_eq!(wrap_click_count(u8::MAX), 3);
    }

    fn p(row: u16, col: u16) -> ViewPoint {
        ViewPoint { row, col }
    }

    fn select(op: SelectOp) -> Out {
        Out::Select(op)
    }

    fn arm(row: u16, col: u16, kind: SelectionKind) -> Out {
        Out::Select(SelectOp::Arm {
            point: p(row, col),
            kind,
        })
    }

    #[test]
    fn drag_selects_characters_but_a_plain_click_leaves_nothing() {
        let mut ptr = Pointer::default();
        let modes = Modes::default();
        let none = Modifiers::empty();
        // 单击不动：只记下起点（内核清掉旧选区，新的还不生效）。
        assert_eq!(
            ptr.press(MouseButton::Left, p(1, 2), none, &modes, true, 1),
            [arm(1, 2, SelectionKind::Char)]
        );
        assert!(ptr.moved(p(1, 2), &modes).is_empty());
        assert!(ptr.release(MouseButton::Left).is_empty());
        // 按下后拖：挪到别的格子才开始。起点是按下时 Arm 交给内核的那个，这里不再发 Start
        // （视口坐标在按下以后可能已经指着别的内容了）。
        ptr.press(MouseButton::Left, p(1, 2), none, &modes, false, 1);
        assert!(!ptr.selecting());
        assert_eq!(
            ptr.moved(p(1, 6), &modes),
            [select(SelectOp::Update { point: p(1, 6) })]
        );
        assert!(ptr.selecting());
        assert_eq!(
            ptr.moved(p(2, 0), &modes),
            [select(SelectOp::Update { point: p(2, 0) })]
        );
        assert!(ptr.release(MouseButton::Left).is_empty());
        assert!(!ptr.selecting());
        assert!(ptr.moved(p(3, 0), &modes).is_empty(), "no button held");
    }

    /// 拖选途中视口滚了：端点跟到指针所在的格子。只按下还没拖（惯性滚动常在这时到）、上报给
    /// 程序、没有手势时都不动选区。
    #[test]
    fn scrolling_mid_drag_moves_the_head_to_the_pointer() {
        let mut ptr = Pointer::default();
        let modes = Modes::default();
        let none = Modifiers::empty();
        assert!(ptr.scrolled(p(0, 0)).is_empty(), "no gesture");

        ptr.press(MouseButton::Left, p(1, 2), none, &modes, false, 1);
        assert!(ptr.scrolled(p(1, 2)).is_empty(), "armed but not dragging");
        assert!(!ptr.selecting());
        ptr.moved(p(1, 6), &modes);
        assert_eq!(
            ptr.scrolled(p(1, 6)),
            [select(SelectOp::Update { point: p(1, 6) })]
        );
        assert_eq!(ptr.last_point(), Some(p(1, 6)));
        ptr.release(MouseButton::Left);
        assert!(ptr.scrolled(p(1, 6)).is_empty(), "released");

        // 双击选词一按下就算在拖。
        ptr.press(MouseButton::Left, p(0, 4), none, &modes, false, 2);
        assert_eq!(
            ptr.scrolled(p(0, 4)),
            [select(SelectOp::Update { point: p(0, 4) })]
        );
        ptr.release(MouseButton::Left);

        let reporting = Modes {
            mouse: MouseTracking::Click,
            ..Modes::default()
        };
        ptr.press(MouseButton::Left, p(0, 0), none, &reporting, false, 1);
        assert!(ptr.scrolled(p(0, 0)).is_empty(), "reported to the program");
    }

    #[test]
    fn double_and_triple_clicks_select_words_and_lines() {
        let mut ptr = Pointer::default();
        let modes = Modes::default();
        let none = Modifiers::empty();
        let mut click = |at, clicks| {
            let out = ptr.press(MouseButton::Left, at, none, &modes, false, clicks);
            ptr.release(MouseButton::Left);
            out
        };
        assert_eq!(click(p(0, 4), 1), [arm(0, 4, SelectionKind::Char)]);
        assert_eq!(
            click(p(0, 4), 2),
            [select(SelectOp::Start {
                point: p(0, 4),
                kind: SelectionKind::Word
            })]
        );
        assert_eq!(
            click(p(0, 4), 3),
            [select(SelectOp::Start {
                point: p(0, 4),
                kind: SelectionKind::Line
            })]
        );
        // 第四下回到单击，第五下又是双击（NSEvent.clickCount 会一直往上数）。
        assert_eq!(click(p(0, 4), 4), [arm(0, 4, SelectionKind::Char)]);
        assert_eq!(
            click(p(0, 4), 5),
            [select(SelectOp::Start {
                point: p(0, 4),
                kind: SelectionKind::Word
            })]
        );
        assert_eq!(click(p(0, 4), 0), [arm(0, 4, SelectionKind::Char)]);
    }

    #[test]
    fn shift_click_extends_and_option_drag_selects_a_block() {
        let mut ptr = Pointer::default();
        let modes = Modes::default();
        assert_eq!(
            ptr.press(
                MouseButton::Left,
                p(4, 9),
                Modifiers::SHIFT,
                &modes,
                true,
                1
            ),
            [select(SelectOp::Update { point: p(4, 9) })]
        );
        ptr.release(MouseButton::Left);
        // 没有选区时 Shift+点击就是普通点击。
        assert_eq!(
            ptr.press(
                MouseButton::Left,
                p(4, 9),
                Modifiers::SHIFT,
                &modes,
                false,
                1
            ),
            [arm(4, 9, SelectionKind::Char)]
        );
        ptr.release(MouseButton::Left);
        assert_eq!(
            ptr.press(MouseButton::Left, p(1, 1), Modifiers::ALT, &modes, false, 1),
            [arm(1, 1, SelectionKind::Block)]
        );
        assert_eq!(
            ptr.moved(p(3, 5), &modes),
            [select(SelectOp::Update { point: p(3, 5) })]
        );
    }

    #[test]
    fn mouse_reporting_takes_clicks_unless_shift_is_held() {
        let mut ptr = Pointer::default();
        let reporting = Modes {
            mouse: MouseTracking::Drag,
            ..Modes::default()
        };
        assert_eq!(
            ptr.press(
                MouseButton::Left,
                p(2, 2),
                Modifiers::empty(),
                &reporting,
                true,
                1
            ),
            [Out::Report(MouseEventKind::Press(MouseButton::Left))]
        );
        assert_eq!(
            ptr.moved(p(2, 3), &reporting),
            [Out::Report(MouseEventKind::Move {
                button: Some(MouseButton::Left)
            })]
        );
        assert!(ptr.moved(p(2, 3), &reporting).is_empty(), "same cell");
        assert_eq!(
            ptr.release(MouseButton::Left),
            [Out::Report(MouseEventKind::Release(MouseButton::Left))]
        );
        // 右键也上报。
        assert_eq!(
            ptr.press(
                MouseButton::Right,
                p(2, 2),
                Modifiers::empty(),
                &reporting,
                false,
                1
            ),
            [Out::Report(MouseEventKind::Press(MouseButton::Right))]
        );
        assert_eq!(
            ptr.release(MouseButton::Right),
            [Out::Report(MouseEventKind::Release(MouseButton::Right))]
        );
        // Shift：改为选区。
        assert_eq!(
            ptr.press(
                MouseButton::Left,
                p(2, 2),
                Modifiers::SHIFT,
                &reporting,
                false,
                1
            ),
            [arm(2, 2, SelectionKind::Char)]
        );
        ptr.release(MouseButton::Left);
        // 没开上报时右键什么都不做。
        assert!(
            ptr.press(
                MouseButton::Right,
                p(2, 2),
                Modifiers::empty(),
                &Modes::default(),
                false,
                1
            )
            .is_empty()
        );
    }

    /// 复查发现：上报模式下同时按两个键，先松开的那个的 Release 丢了。
    #[test]
    fn two_buttons_held_while_reporting_each_get_a_release() {
        let mut ptr = Pointer::default();
        let reporting = Modes {
            mouse: MouseTracking::Drag,
            ..Modes::default()
        };
        let none = Modifiers::empty();
        ptr.press(MouseButton::Left, p(1, 1), none, &reporting, false, 1);
        ptr.press(MouseButton::Right, p(1, 1), none, &reporting, false, 1);
        assert_eq!(
            ptr.moved(p(1, 2), &reporting),
            [Out::Report(MouseEventKind::Move {
                button: Some(MouseButton::Right)
            })]
        );
        assert_eq!(
            ptr.release(MouseButton::Left),
            [Out::Report(MouseEventKind::Release(MouseButton::Left))]
        );
        assert_eq!(
            ptr.moved(p(1, 3), &reporting),
            [Out::Report(MouseEventKind::Move {
                button: Some(MouseButton::Right)
            })]
        );
        assert_eq!(
            ptr.release(MouseButton::Right),
            [Out::Report(MouseEventKind::Release(MouseButton::Right))]
        );
        assert!(ptr.moved(p(1, 4), &reporting).is_empty(), "nothing held");
    }

    /// 复查发现：切 tab、关 tab、失焦时手势没结束，之后的移动还在扩展选区或上报拖动。
    #[test]
    fn cancel_ends_the_gesture_and_releases_reported_buttons() {
        let mut ptr = Pointer::default();
        let none = Modifiers::empty();
        let modes = Modes::default();
        ptr.press(MouseButton::Left, p(0, 0), none, &modes, false, 1);
        ptr.moved(p(0, 5), &modes);
        assert!(ptr.selecting());
        assert!(ptr.cancel().is_empty());
        assert!(!ptr.selecting());
        assert!(ptr.moved(p(0, 9), &modes).is_empty(), "no longer extends");

        let reporting = Modes {
            mouse: MouseTracking::Drag,
            ..Modes::default()
        };
        ptr.press(MouseButton::Left, p(2, 2), none, &reporting, false, 1);
        ptr.press(MouseButton::Middle, p(2, 2), none, &reporting, false, 1);
        assert_eq!(
            ptr.cancel(),
            [
                Out::Report(MouseEventKind::Release(MouseButton::Left)),
                Out::Report(MouseEventKind::Release(MouseButton::Middle))
            ]
        );
        assert!(
            ptr.release(MouseButton::Left).is_empty(),
            "already released"
        );
        assert_eq!(ptr.last_point(), Some(p(2, 2)));
    }

    /// 复查发现：上报中还按着键时程序关掉了鼠标上报，下一次按下覆盖了手势，那些键收不到
    /// Release。
    #[test]
    fn held_reported_buttons_are_released_before_a_non_reporting_press() {
        let mut ptr = Pointer::default();
        let reporting = Modes {
            mouse: MouseTracking::Drag,
            ..Modes::default()
        };
        let none = Modifiers::empty();
        ptr.press(MouseButton::Right, p(1, 1), none, &reporting, false, 1);
        // 程序关掉了上报，用户又按了左键：先补 Right 的 Release，再开始选区。
        assert_eq!(
            ptr.press(
                MouseButton::Left,
                p(1, 2),
                none,
                &Modes::default(),
                false,
                1
            ),
            [
                Out::Report(MouseEventKind::Release(MouseButton::Right)),
                arm(1, 2, SelectionKind::Char)
            ]
        );
        assert!(ptr.release(MouseButton::Right).is_empty());
    }

    #[test]
    fn right_and_ctrl_clicks_open_the_menu_unless_the_program_takes_the_mouse() {
        let off = Modes::default();
        let reporting = Modes {
            mouse: MouseTracking::Click,
            ..Modes::default()
        };
        let (none, ctrl, shift) = (Modifiers::empty(), Modifiers::CTRL, Modifiers::SHIFT);
        let menu = Some(RightClick::Menu);
        let report = Some(RightClick::Report);
        assert_eq!(context_click(MouseButton::Right, &off, none), menu);
        assert_eq!(context_click(MouseButton::Right, &reporting, none), report);
        assert_eq!(context_click(MouseButton::Right, &reporting, shift), menu);
        // macOS 惯例：Ctrl+左键也是右键。
        assert_eq!(context_click(MouseButton::Left, &off, ctrl), menu);
        assert_eq!(context_click(MouseButton::Left, &reporting, ctrl), report);
        assert_eq!(
            context_click(MouseButton::Left, &reporting, ctrl | shift),
            menu
        );
        // 别的按下照旧走 Pointer。
        assert_eq!(context_click(MouseButton::Left, &off, none), None);
        assert_eq!(context_click(MouseButton::Left, &off, shift), None);
        assert_eq!(context_click(MouseButton::Middle, &off, ctrl), None);
    }

    #[test]
    fn hover_motion_is_reported_only_with_1003() {
        let mut ptr = Pointer::default();
        let motion = Modes {
            mouse: MouseTracking::Motion,
            ..Modes::default()
        };
        let drag_only = Modes {
            mouse: MouseTracking::Drag,
            ..Modes::default()
        };
        assert!(ptr.moved(p(0, 1), &drag_only).is_empty());
        assert_eq!(
            ptr.moved(p(0, 2), &motion),
            [Out::Report(MouseEventKind::Move { button: None })]
        );
        assert!(ptr.moved(p(0, 2), &motion).is_empty());
    }

    #[test]
    fn autoscroll_speeds_up_with_distance_beyond_the_edges() {
        assert_eq!(autoscroll_lines(100.0, 480.0, 20.0), 0);
        assert_eq!(autoscroll_lines(-1.0, 480.0, 20.0), 1);
        assert_eq!(autoscroll_lines(-45.0, 480.0, 20.0), 3);
        assert_eq!(autoscroll_lines(480.0, 480.0, 20.0), -1);
        assert_eq!(autoscroll_lines(530.0, 480.0, 20.0), -3);
        assert_eq!(
            autoscroll_lines(-10_000.0, 480.0, 20.0),
            AUTOSCROLL_MAX_LINES
        );
        let mut ptr = Pointer::default();
        ptr.press(
            MouseButton::Left,
            p(5, 7),
            Modifiers::empty(),
            &Modes::default(),
            false,
            1,
        );
        assert_eq!(
            ptr.edge_update(24, 2),
            Some(select(SelectOp::Update { point: p(0, 7) }))
        );
        assert_eq!(
            ptr.edge_update(24, -2),
            Some(select(SelectOp::Update { point: p(23, 7) }))
        );
    }

    #[test]
    fn pixels_accumulate_to_whole_lines_and_keep_the_rest() {
        let mut p = PixelScroll::default();
        // 一行 20 px：7 + 7 不够一行，再 7 凑满一行，余 1。
        assert_eq!(p.add(7.0, 20.0), 0);
        assert_eq!(p.add(7.0, 20.0), 0);
        assert_eq!(p.add(7.0, 20.0), 1);
        assert_eq!(p.add(19.0, 20.0), 1, "the remainder of 1 px counts");
        // 快速甩动：一次很多像素，滚多行。
        assert_eq!(p.add(130.0, 20.0), 6);
        // 往下（负数）同理。
        let mut p = PixelScroll::default();
        assert_eq!(p.add(-45.0, 20.0), -2);
    }

    #[test]
    fn changing_direction_drops_the_remainder() {
        let mut p = PixelScroll::default();
        assert_eq!(p.add(15.0, 20.0), 0);
        // 反向 10 px：如果不清零，要先抵掉 15，结果是 +5，还在原方向。
        assert_eq!(p.add(-10.0, 20.0), 0);
        assert_eq!(p.add(-10.0, 20.0), -1, "10 + 10 px down is one line");
    }

    #[test]
    fn wheel_notches_scroll_three_lines() {
        let mut p = PixelScroll::default();
        assert_eq!(
            wheel_lines(ScrollDelta::Lines { x: 0.0, y: 1.0 }, 20.0, &mut p),
            3
        );
        assert_eq!(
            wheel_lines(ScrollDelta::Lines { x: 0.0, y: -2.0 }, 20.0, &mut p),
            -6
        );
        assert_eq!(
            wheel_lines(ScrollDelta::Lines { x: 0.0, y: 0.1 }, 20.0, &mut p),
            1
        );
        assert_eq!(
            wheel_lines(ScrollDelta::Lines { x: 0.0, y: 0.0 }, 20.0, &mut p),
            0
        );
        let px = |y| ScrollDelta::Pixels { x: 0.0, y };
        assert_eq!(wheel_lines(px(30.0), 20.0, &mut p), 1);
        assert_eq!(
            wheel_lines(px(10.0), 20.0, &mut p),
            1,
            "10 px left over + 10"
        );
    }

    #[test]
    fn shift_wheel_turned_horizontal_counts_as_vertical() {
        let h = ScrollDelta::Lines { x: 1.0, y: 0.0 };
        assert_eq!(vertical(h, true), ScrollDelta::Lines { x: 0.0, y: 1.0 });
        assert_eq!(
            vertical(h, false),
            h,
            "without Shift a sideways scroll stays sideways"
        );
        let both = ScrollDelta::Lines { x: 1.0, y: 2.0 };
        assert_eq!(vertical(both, true), both);
        assert_eq!(
            vertical(ScrollDelta::Pixels { x: 5.0, y: 0.0 }, true),
            ScrollDelta::Pixels { x: 0.0, y: 5.0 }
        );
    }

    #[test]
    fn wheel_target_follows_modes_and_shift() {
        let plain = Modes::default();
        let reporting = Modes {
            mouse: MouseTracking::Click,
            ..Modes::default()
        };
        let vim = Modes {
            alt_screen: true,
            alternate_scroll: true,
            ..Modes::default()
        };
        let alt_without_1007 = Modes {
            alt_screen: true,
            ..Modes::default()
        };
        assert_eq!(wheel_target(&plain, false), WheelTarget::Viewport);
        assert_eq!(wheel_target(&reporting, false), WheelTarget::Program);
        assert_eq!(wheel_target(&reporting, true), WheelTarget::Viewport);
        assert_eq!(wheel_target(&vim, false), WheelTarget::Arrows);
        assert_eq!(wheel_target(&vim, true), WheelTarget::Viewport);
        assert_eq!(
            wheel_target(&alt_without_1007, false),
            WheelTarget::Viewport
        );
        // 鼠标上报优先于 1007。
        let both = Modes {
            mouse: MouseTracking::Motion,
            ..vim
        };
        assert_eq!(wheel_target(&both, false), WheelTarget::Program);
    }

    #[test]
    fn viewport_stops_at_the_ends() {
        let top = Viewport {
            display_offset: 100,
            history: 100,
            top: 0,
        };
        let bottom = Viewport {
            display_offset: 0,
            history: 100,
            top: 0,
        };
        assert!(!viewport_can_move(top, 3));
        assert!(viewport_can_move(top, -3));
        assert!(viewport_can_move(bottom, 3));
        assert!(!viewport_can_move(bottom, -3));
        assert!(!viewport_can_move(bottom, 0));
    }

    #[test]
    fn alternate_scroll_arrows() {
        assert_eq!(arrow_key(2).logical, Key::Named(NamedKey::ArrowUp));
        assert_eq!(arrow_key(-1).logical, Key::Named(NamedKey::ArrowDown));
        assert_eq!(arrow_key(1).state, KeyState::Press);
    }
}
