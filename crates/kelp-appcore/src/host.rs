//! 发给前端的效果，和前端回答的同步查询（`docs/design/macos-shell.md` §3.3、§3.6）。
//!
//! 通知一律排进 [`EffectQueue`]，在 Session 的调用返回、借用释放之后由前端派发
//! （[`EffectQueue::drain`]）；按键写 PTY 这类热路径不是效果，留在 Session 里。带返回值的查询，
//! 以及 Session 之后还会读回来的外部状态的写入（剪贴板），走 [`Host`] 的同步方法。

use std::path::PathBuf;

use kelp_core::Appearance;
use kelp_render::ui::Rect;

use crate::context_menu::Facts;
use crate::dialog;
use crate::spec::MenuItemSpec;

/// 指针形状。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    Default,
    /// 指着链接。
    Pointer,
    /// 左右拖：侧栏的分隔条。
    ColResize,
    /// 上下拖：以后分屏的横向分隔线。
    RowResize,
}

/// 交给前端的一件事。前端按顺序做，做完不回报（要回报的经各自的入口回来，比如 sheet）。
/// Debug 手写：标题只给字节数（可能含命令行参数、路径）。
pub enum Effect {
    /// 要画一帧。前端合并：一轮里来多少次都只画一次。
    RequestFrame,
    SetTitle(String),
    ToggleFullscreen,
    /// 窗口的最小尺寸（逻辑 pt：宽、高）。只在变化时发。
    SetMinSize(f32, f32),
    /// 窗口外观（红绿灯、原生控件的明暗）：None 交还给系统，跟随系统明暗。
    SetAppearance(Option<Appearance>),
    /// 窗口背景色（终端背景色）：live resize 时露出来的边缘不闪白。
    SetBackground([u8; 3]),
    SetCursor(CursorShape),
    /// 输入法候选窗对准的位置，逻辑 pt，相对 view 左上角。只在变化时发。
    SetImeRect(Rect),
    /// 取消正在进行的组字：让系统输入法丢掉 marked text（候选窗消失、不提交）。
    ImeCancel,
    /// view 上的原生 tooltip，None 是去掉。只在变化时发。
    SetTooltip(Option<&'static str>),
    /// Dock 角标，None 是去掉。只在变化时发。
    DockBadge(Option<String>),
    /// 让 Dock 图标跳一下（app 不在前台时有 tab 要用户处理）。
    RequestAttention,
    /// 用文本编辑器打开（Settings 里的 Open settings file）。打不开时前端经主线程队列报
    /// `SettingsFailed`。
    OpenTextEditor(PathBuf),
    /// 打开设置窗口。前端开不了（不是 macOS）时改调 Session 的 open_settings_file。
    OpenSettingsWindow,
    /// 在标题栏的拖动区按下：单击拖动窗口，双击按系统设置缩放。前端要在这次按下的事件处理
    /// 里同步做（AppKit 的当前事件就是这次按下）。
    TitlebarPress,
    /// 在 `at`（逻辑 pt，view 左上角原点）弹右键菜单，选中的项经主线程队列回来。
    PopupMenu {
        items: Vec<MenuItemSpec>,
        at: (f64, f64),
        facts: Facts,
    },
    /// sheet 的挂上、收起和把 app 带到前面（[`dialog::Effect`]）。
    Sheet(dialog::Effect),
    /// 答复系统发起的退出（`applicationShouldTerminate` 返回过 later）。
    ReplyTerminate(bool),
    /// 退出 app。
    Quit,
}

/// 前端当场回答的调用。在 Session 被借用期间调用，所以实现里**不能回调 Session**
/// （Swift 外壳是不能调回 `kelp_*`；kelp-ffi 在 debug 构建里检测到就 panic），也不能转 run loop。
/// 只放两类：带返回值、必须当场回答的查询；Session 之后还会读回来的外部状态的写入（排进队列
/// 的话，同一批里先写后读会读到旧内容）。其余通知一律走 [`Effect`]。
pub trait Host {
    /// 剪贴板里的文字。没有或者读不到时是 None（读失败由实现记日志）。
    fn clipboard_read(&mut self) -> Option<String>;
    /// 把文字写进剪贴板（复制选区、OSC 52）。写失败由实现记日志。
    fn clipboard_write(&mut self, text: String);
}

impl std::fmt::Debug for Effect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RequestFrame => f.write_str("RequestFrame"),
            Self::SetTitle(title) => write!(f, "SetTitle({} bytes)", title.len()),
            Self::ToggleFullscreen => f.write_str("ToggleFullscreen"),
            Self::SetMinSize(w, h) => f.debug_tuple("SetMinSize").field(w).field(h).finish(),
            Self::SetAppearance(a) => f.debug_tuple("SetAppearance").field(a).finish(),
            Self::SetBackground(rgb) => f.debug_tuple("SetBackground").field(rgb).finish(),
            Self::SetCursor(shape) => f.debug_tuple("SetCursor").field(shape).finish(),
            Self::SetImeRect(rect) => f.debug_tuple("SetImeRect").field(rect).finish(),
            Self::ImeCancel => f.write_str("ImeCancel"),
            Self::SetTooltip(text) => f.debug_tuple("SetTooltip").field(text).finish(),
            Self::DockBadge(label) => f.debug_tuple("DockBadge").field(label).finish(),
            Self::RequestAttention => f.write_str("RequestAttention"),
            Self::OpenTextEditor(path) => f.debug_tuple("OpenTextEditor").field(path).finish(),
            Self::OpenSettingsWindow => f.write_str("OpenSettingsWindow"),
            Self::TitlebarPress => f.write_str("TitlebarPress"),
            Self::PopupMenu { items, at, facts } => f
                .debug_struct("PopupMenu")
                .field("items", items)
                .field("at", at)
                .field("facts", facts)
                .finish(),
            Self::Sheet(effect) => f.debug_tuple("Sheet").field(effect).finish(),
            Self::ReplyTerminate(ok) => f.debug_tuple("ReplyTerminate").field(ok).finish(),
            Self::Quit => f.write_str("Quit"),
        }
    }
}

/// 效果队列。Session 往里推，前端用 [`EffectQueue::drain`] 取到空。两块缓冲区交换着用，稳态下
/// 不分配内存（和 `MainQueue` 一样）。
#[derive(Debug, Default)]
pub struct EffectQueue {
    queue: Vec<Effect>,
    /// 派发时换出来的那块。
    batch: Vec<Effect>,
    /// 正在派发（防嵌套）。
    dispatching: bool,
}

impl EffectQueue {
    pub fn push(&mut self, effect: Effect) {
        self.queue.push(effect);
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// 派发：按顺序交给 `apply`，一直取到队列为空。`apply` 里前端要是调回 Session（Swift 外壳
    /// 重入 `kelp_*`），新产生的效果追加到队尾，由这一次接着取完，不嵌套派发。
    ///
    /// `queue` 从 `state` 里取出队列（前端把队列放在自己的状态里，`apply` 也要用那份状态）。
    /// 嵌套调用 `drain` 是前端的错：debug 构建 panic，release 构建直接返回，效果留给外层取。
    pub fn drain<S>(
        state: &mut S,
        queue: impl Fn(&mut S) -> &mut EffectQueue,
        mut apply: impl FnMut(&mut S, Effect),
    ) {
        let q = queue(state);
        if q.dispatching {
            debug_assert!(false, "nested effect dispatch");
            return;
        }
        q.dispatching = true;
        let mut batch = std::mem::take(&mut q.batch);
        loop {
            // batch 这时是空的：和队列交换，队列拿回空缓冲区（留着容量）。
            std::mem::swap(&mut queue(state).queue, &mut batch);
            if batch.is_empty() {
                break;
            }
            for effect in batch.drain(..) {
                apply(state, effect);
            }
        }
        let q = queue(state);
        q.batch = batch;
        q.dispatching = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Front {
        effects: EffectQueue,
        applied: Vec<String>,
    }

    fn title(effect: &Effect) -> String {
        match effect {
            Effect::SetTitle(t) => t.clone(),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn effects_are_applied_in_order_until_the_queue_is_empty() {
        let mut front = Front::default();
        front.effects.push(Effect::SetTitle("a".into()));
        front.effects.push(Effect::SetTitle("b".into()));
        EffectQueue::drain(
            &mut front,
            |f| &mut f.effects,
            |f, effect| {
                let t = title(&effect);
                // 前端处理 a 时调回 Session，又产生了一个效果：排在 b 后面，这一次就取到。
                if t == "a" {
                    f.effects.push(Effect::SetTitle("c".into()));
                }
                f.applied.push(t);
            },
        );
        assert_eq!(front.applied, ["a", "b", "c"]);
        assert!(front.effects.is_empty());
    }

    #[test]
    fn buffers_are_reused_between_drains() {
        let mut front = Front::default();
        let mut first = None;
        for round in 0..3 {
            for _ in 0..8 {
                front.effects.push(Effect::RequestFrame);
            }
            let ptr = front.effects.queue.as_ptr();
            assert_eq!(*first.get_or_insert(ptr), ptr, "round {round} reallocated");
            EffectQueue::drain(&mut front, |f| &mut f.effects, |_, _| {});
            // 派发完，装过效果的那块缓冲区又回到队列里，下一轮直接用。
            assert!(front.effects.queue.capacity() >= 8, "round {round}");
        }
    }

    #[test]
    fn both_buffers_are_kept_when_dispatch_reenters() {
        let mut front = Front::default();
        for round in 0..3 {
            front.effects.push(Effect::RequestFrame);
            // 派发时调回 Session，推了一批新效果：它们进的是另一块缓冲区，那块也要留下来。
            EffectQueue::drain(
                &mut front,
                |f| &mut f.effects,
                |f, effect| {
                    if matches!(effect, Effect::RequestFrame) {
                        for _ in 0..8 {
                            f.effects.push(Effect::RequestAttention);
                        }
                    }
                },
            );
            let q = &front.effects;
            assert!(
                q.queue.capacity() > 0 && q.batch.capacity() > 0,
                "round {round}: {} {}",
                q.queue.capacity(),
                q.batch.capacity()
            );
        }
    }

    #[test]
    fn debug_output_hides_titles() {
        let shown = format!("{:?}", Effect::SetTitle("ssh secret-host".into()));
        assert_eq!(shown, "SetTitle(15 bytes)");
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "nested effect dispatch")]
    fn nested_dispatch_is_a_front_end_bug() {
        let mut front = Front::default();
        front.effects.push(Effect::RequestFrame);
        EffectQueue::drain(
            &mut front,
            |f| &mut f.effects,
            |f, _| EffectQueue::drain(f, |f| &mut f.effects, |_, _| {}),
        );
    }
}
