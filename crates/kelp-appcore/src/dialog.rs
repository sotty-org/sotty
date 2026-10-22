//! 窗口上的 sheet：要用户回答的确认，和只是告知的提示（`docs/design/macos-shell.md` §3.3）。
//!
//! 一个窗口同时只挂一个 sheet，排队由这里管，前端不排：这里发出 [`Effect::Show`]，前端挂上
//! sheet，收起时回报（确认框经 [`Sheets::resolve`]，提示经 [`Sheets::ended`]），这里再发下一个。
//! 不依赖 AppKit 怎么处理排队的 sheet。
//!
//! 确认同时只有一个（正在显示或者在排队）：
//! - 种类和目标都和当前的相同：忽略新的。Dock 退出、注销遇上 ⌘Q 弹出的退出确认时并进去，
//!   确认结果同时答复系统。
//! - 否则新的换掉旧的：旧的交回调用方按取消处理；已经显示的发 [`Effect::Dismiss`] 收起，它的
//!   结果回来时 id 已经过期，不再执行。
//!
//! 提示按种类合并：同一种还在排队时用新的内容换掉旧的（配置边改边存时不会排出一串）；
//! 正在显示的不动，收起后再显示最新的。

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::closing::CloseMany;
use crate::pane_tree::PaneId;
use crate::tabs::TabId;

/// 确认以后要做的事，也就是确认的种类和目标。结果回来时调用方要重新校验前提（tab 还在不在等）。
pub enum Pending {
    CloseTab(TabId),
    /// 关 tab 里的一个 pane（tab 里还有别的 pane；最后一个 pane 问的是 `CloseTab`）。
    ClosePane {
        tab: TabId,
        pane: PaneId,
    },
    CloseTabs {
        ids: Vec<TabId>,
        kind: CloseMany,
    },
    /// `reply_terminate`：要答复系统发起的退出（Dock 的 Quit、注销、关机）。
    Quit {
        reply_terminate: bool,
    },
    OpenLink(String),
    /// 粘到发起时的那个 pane（`tab` 里的）。
    Paste {
        tab: TabId,
        pane: PaneId,
        text: String,
    },
    /// `prefill`：sheet 打开时预填的标题。sheet 开着时程序可能改了标题，比对要用打开时的。
    Rename {
        tab: TabId,
        prefill: String,
    },
}

/// 粘贴的原文可能是密码，链接里可能带 token，改名的预填是程序设的标题（可能带路径、主机名）：
/// Debug 只给字节数，链接另给 scheme。
impl fmt::Debug for Pending {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Pending::CloseTab(tab) => f.debug_tuple("CloseTab").field(tab).finish(),
            Pending::ClosePane { tab, pane } => f
                .debug_struct("ClosePane")
                .field("tab", tab)
                .field("pane", pane)
                .finish(),
            Pending::CloseTabs { ids, kind } => f
                .debug_struct("CloseTabs")
                .field("ids", ids)
                .field("kind", kind)
                .finish(),
            Pending::Quit { reply_terminate } => f
                .debug_struct("Quit")
                .field("reply_terminate", reply_terminate)
                .finish(),
            Pending::OpenLink(uri) => f
                .debug_tuple("OpenLink")
                .field(&format_args!("{}", crate::sanitize::uri_for_log(uri)))
                .finish(),
            Pending::Paste { tab, pane, text } => f
                .debug_struct("Paste")
                .field("tab", tab)
                .field("pane", pane)
                .field("text", &format_args!("<{} bytes>", text.len()))
                .finish(),
            Pending::Rename { tab, prefill } => f
                .debug_struct("Rename")
                .field("tab", tab)
                .field("prefill", &format_args!("<{} bytes>", prefill.len()))
                .finish(),
        }
    }
}

impl Pending {
    /// 种类和目标都相同。退出只有一个目标；粘贴看 pane，不看内容。
    fn same_as(&self, other: &Pending) -> bool {
        match (self, other) {
            (Pending::CloseTab(a), Pending::CloseTab(b)) => a == b,
            (Pending::ClosePane { pane: a, .. }, Pending::ClosePane { pane: b, .. }) => a == b,
            (Pending::CloseTabs { ids: a, kind: ka }, Pending::CloseTabs { ids: b, kind: kb }) => {
                ka == kb && a == b
            }
            (Pending::Quit { .. }, Pending::Quit { .. }) => true,
            (Pending::OpenLink(a), Pending::OpenLink(b)) => a == b,
            (Pending::Paste { pane: a, .. }, Pending::Paste { pane: b, .. }) => a == b,
            (Pending::Rename { tab: a, .. }, Pending::Rename { tab: b, .. }) => a == b,
            _ => false,
        }
    }

    /// 只针对一个 tab 的确认，tab 关掉以后就没有意义了。
    fn tab(&self) -> Option<TabId> {
        match self {
            Pending::CloseTab(tab)
            | Pending::ClosePane { tab, .. }
            | Pending::Paste { tab, .. }
            | Pending::Rename { tab, .. } => Some(*tab),
            _ => None,
        }
    }

    /// 只针对一个 pane 的确认，pane 关掉以后就没有意义了。
    fn pane(&self) -> Option<PaneId> {
        match self {
            Pending::ClosePane { pane, .. } | Pending::Paste { pane, .. } => Some(*pane),
            _ => None,
        }
    }

    /// 前端没有原生 sheet 时（不是 macOS）怎么回答，和以前一样：关 tab、退出直接放行；
    /// 打开链接、粘贴宁可不做；改名没有输入框，等于取消。
    pub fn answer_without_ui(&self) -> Answer {
        match self {
            Pending::CloseTab(_)
            | Pending::ClosePane { .. }
            | Pending::CloseTabs { .. }
            | Pending::Quit { .. } => Answer::Confirm,
            Pending::OpenLink(_) | Pending::Paste { .. } | Pending::Rename { .. } => Answer::Cancel,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum Answer {
    Confirm,
    Cancel,
    /// 带输入框的确认（改名）点了确认，内容是输入框里的文字。
    Text(String),
}

/// 输入框里的文字和 [`Pending`] 一样只给字节数。
impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Answer::Confirm => f.write_str("Confirm"),
            Answer::Cancel => f.write_str("Cancel"),
            Answer::Text(text) => write!(f, "Text(<{} bytes>)", text.len()),
        }
    }
}

/// 确认框的样子。取消由 Esc 触发；没有输入框时回车不确认。
#[derive(Clone, PartialEq, Eq)]
pub struct DialogSpec {
    pub title: String,
    pub body: String,
    pub confirm_label: String,
    pub cancel_label: String,
    /// 有输入框时的预填文字（全选）。
    pub text: Option<String>,
}

/// 正文里可能有链接全文（打开链接的确认），输入框预填的是标题：和 [`Pending`] 一样只给字节数。
/// [`SheetSpec`]、[`Effect`] 的 Debug 经过这里，也不会带出原文。
impl fmt::Debug for DialogSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DialogSpec")
            .field("title", &self.title)
            .field("body", &format_args!("<{} bytes>", self.body.len()))
            .field("confirm_label", &self.confirm_label)
            .field("cancel_label", &self.cancel_label)
            .field(
                "text",
                &self.text.as_ref().map(|t| format!("<{} bytes>", t.len())),
            )
            .finish()
    }
}

/// 只是告知的提示的种类，同一种合并（见模块文档）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    /// 配置（或者主题、字体）有没能用上的设置。
    Config,
    NerdFontMissing,
    GpuLost,
    SettingsFailed,
    TabPositionFailed,
    /// ⌘V 只有图片，但存不了（太大、写不了临时文件）。
    PasteFailed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeSpec {
    pub kind: NoticeKind,
    pub title: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SheetSpec {
    Dialog(DialogSpec),
    Notice(NoticeSpec),
}

/// 交给前端的事。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// 挂上这个 sheet。收起时一定要回报一次：确认框调 [`Sheets::resolve`]（Swift 外壳是
    /// `kelp_dialog_result`），提示调 [`Sheets::ended`]（`kelp_sheet_ended`）。挂不上（没有
    /// 窗口）也要当场回报。id 在整个进程里递增，不同窗口不会撞号。
    Show { id: u64, sheet: SheetSpec },
    /// 收起正在显示的这个确认框。发出以后由 Rust 自己当作它已经收起（前端调完收起就回报一次
    /// `resolve(id, Cancel)`，不等完成回调）；前端的完成回调要是也来了，按重复处理，没有副作用。
    /// 这样完成回调万一不来，队列也不会卡在它上面。
    Dismiss(u64),
    /// 把 app 带到前面：系统发起的退出（Dock 的 Quit、注销）请求确认时，app 可能在后台。
    /// 不管它是马上显示、排在别的 sheet 后面，还是并进了已有的退出确认，都马上发。
    Activate,
}

/// 请求一个确认的结果。
#[derive(Debug, Default)]
pub struct Requested {
    pub effects: Vec<Effect>,
    /// 被换下的旧确认，调用方按取消处理（比如答复系统不退出）。
    pub replaced: Option<Pending>,
}

/// sheet 的 id，整个进程共用一个计数，多窗口时 (窗口, id) 也不会撞。
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// 一个窗口的 sheet 队列。
#[derive(Debug, Default)]
pub struct Sheets {
    /// 交给前端、还没回报收起的那个。
    showing: Option<u64>,
    /// 还没交给前端的，按顺序。
    waiting: VecDeque<(u64, SheetSpec)>,
    /// 当前的确认（正在显示或者在排队），最多一个。
    dialog: Option<(u64, Pending)>,
}

impl Sheets {
    /// 请求确认。
    pub fn confirm(&mut self, pending: Pending, spec: DialogSpec) -> Requested {
        let mut out = Requested::default();
        let system_quit = matches!(
            pending,
            Pending::Quit {
                reply_terminate: true
            }
        );
        if system_quit {
            out.effects.push(Effect::Activate);
        }
        if let Some((_, current)) = &mut self.dialog
            && current.same_as(&pending)
        {
            if let Pending::Quit { reply_terminate } = current {
                *reply_terminate |= system_quit;
            }
            return out;
        }
        if let Some((old, replaced)) = self.dialog.take() {
            out.replaced = Some(replaced);
            if self.showing == Some(old) {
                out.effects.push(Effect::Dismiss(old));
            } else {
                self.waiting.retain(|(id, _)| *id != old);
            }
        }
        let id = self.next();
        self.dialog = Some((id, pending));
        self.waiting.push_back((id, SheetSpec::Dialog(spec)));
        self.pump(&mut out.effects);
        out
    }

    /// 请求一个提示。同一种还在排队时换成新的内容。
    ///
    /// Kelp 的 notice 标题约定用完整的句子，sentence-style，带句号（"Kelp couldn't paste the
    /// image."）。这比 AGENTS.md 严：AGENTS.md 也允许短语标题用 title-style、不加标点，但 notice
    /// 不用这种写法，下面的 debug_assert 会拦住。确认框（[`Sheets::confirm`]）不受
    /// 这条约束。
    pub fn notice(&mut self, spec: NoticeSpec) -> Vec<Effect> {
        debug_assert!(
            spec.title.ends_with('.'),
            "a notice title is a sentence: {:?}",
            spec.title
        );
        let queued = self.waiting.iter_mut().find_map(|(_, sheet)| match sheet {
            SheetSpec::Notice(n) if n.kind == spec.kind => Some(n),
            _ => None,
        });
        if let Some(queued) = queued {
            *queued = spec;
            return Vec::new();
        }
        let id = self.next();
        self.waiting.push_back((id, SheetSpec::Notice(spec)));
        let mut effects = Vec::new();
        self.pump(&mut effects);
        effects
    }

    /// 确认框收起了，`answer` 是用户的回答（被收起的当作取消）。id 还是当前的确认时交回
    /// 它；已经过期（被换下了）时只算收起。
    pub fn resolve(&mut self, id: u64, answer: Answer) -> (Option<(Pending, Answer)>, Vec<Effect>) {
        let answered = self
            .dialog
            .take_if(|(current, _)| *current == id)
            .map(|(_, pending)| (pending, answer));
        (answered, self.ended(id))
    }

    /// 提示收起了，显示下一个。确认框要经 [`Sheets::resolve`] 回报，不能直接调这里。
    pub fn ended(&mut self, id: u64) -> Vec<Effect> {
        debug_assert!(
            self.dialog
                .as_ref()
                .is_none_or(|(current, _)| *current != id),
            "confirm {id} must be reported through resolve"
        );
        let mut effects = Vec::new();
        if self.showing == Some(id) {
            self.showing = None;
            self.pump(&mut effects);
        }
        effects
    }

    /// `tab` 关掉了：只针对它的确认就没有意义了，交回来按取消处理，已经显示的收起。
    pub fn tab_closed(&mut self, tab: TabId) -> (Option<Pending>, Vec<Effect>) {
        self.withdraw(|p| p.tab() == Some(tab))
    }

    /// `pane` 关掉了（tab 还在）：同 [`tab_closed`](Self::tab_closed)，只撤针对这个 pane 的。
    pub fn pane_closed(&mut self, pane: PaneId) -> (Option<Pending>, Vec<Effect>) {
        self.withdraw(|p| p.pane() == Some(pane))
    }

    /// 当前的确认符合 `drop` 时撤掉它（比如切走 tab 时撤掉粘贴），交回来按取消处理，已经显示
    /// 的收起。
    pub fn withdraw(
        &mut self,
        drop: impl FnOnce(&Pending) -> bool,
    ) -> (Option<Pending>, Vec<Effect>) {
        let Some((id, pending)) = self.dialog.take_if(|(_, p)| drop(p)) else {
            return (None, Vec::new());
        };
        let effects = if self.showing == Some(id) {
            vec![Effect::Dismiss(id)]
        } else {
            self.waiting.retain(|(queued, _)| *queued != id);
            Vec::new()
        };
        (Some(pending), effects)
    }

    /// 有没有确认在等回答（正在显示或者在排队）。
    pub fn asking(&self) -> bool {
        self.dialog.is_some()
    }

    fn next(&mut self) -> u64 {
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    }

    fn pump(&mut self, effects: &mut Vec<Effect>) {
        if self.showing.is_none()
            && let Some((id, sheet)) = self.waiting.pop_front()
        {
            self.showing = Some(id);
            effects.push(Effect::Show { id, sheet });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::TabList;

    fn spec(title: &str) -> DialogSpec {
        DialogSpec {
            title: title.to_owned(),
            body: String::new(),
            confirm_label: "OK".to_owned(),
            cancel_label: "Cancel".to_owned(),
            text: None,
        }
    }

    fn notice(kind: NoticeKind, body: &str) -> NoticeSpec {
        NoticeSpec {
            kind,
            title: "Kelp noted something.".to_owned(),
            body: body.to_owned(),
        }
    }

    fn shown(effects: &[Effect]) -> Vec<u64> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Show { id, .. } => Some(*id),
                _ => None,
            })
            .collect()
    }

    fn pane() -> PaneId {
        crate::pane_tree::PaneIds::default().alloc()
    }

    fn two_tabs() -> (TabId, TabId) {
        let mut tabs = TabList::default();
        (tabs.open(), tabs.open())
    }

    #[test]
    fn a_confirm_shows_and_its_answer_comes_back_once() {
        let (a, _) = two_tabs();
        let mut sheets = Sheets::default();
        let r = sheets.confirm(Pending::CloseTab(a), spec("close"));
        assert!(r.replaced.is_none());
        let [id] = shown(&r.effects)[..] else {
            panic!("{:?}", r.effects)
        };
        assert!(sheets.asking());
        let (answered, effects) = sheets.resolve(id, Answer::Confirm);
        assert!(matches!(answered, Some((Pending::CloseTab(t), Answer::Confirm)) if t == a));
        assert!(effects.is_empty());
        assert!(!sheets.asking());
        // 同一个 id 再来一次（不该发生）也不会再执行。
        assert!(sheets.resolve(id, Answer::Confirm).0.is_none());
    }

    #[test]
    fn the_same_request_twice_is_ignored() {
        let (a, b) = two_tabs();
        let mut sheets = Sheets::default();
        sheets.confirm(Pending::CloseTab(a), spec("close"));
        let r = sheets.confirm(Pending::CloseTab(a), spec("close"));
        assert!(r.effects.is_empty() && r.replaced.is_none());
        // 别的 tab 不算相同。
        let r = sheets.confirm(Pending::CloseTab(b), spec("close"));
        assert!(matches!(r.replaced, Some(Pending::CloseTab(t)) if t == a));
        // 两次 ⌘Q 也只问一次。
        let mut sheets = Sheets::default();
        sheets.confirm(
            Pending::Quit {
                reply_terminate: false,
            },
            spec("quit"),
        );
        let r = sheets.confirm(
            Pending::Quit {
                reply_terminate: false,
            },
            spec("quit"),
        );
        assert!(r.effects.is_empty() && r.replaced.is_none());
    }

    #[test]
    fn a_new_confirm_replaces_the_shown_one_after_it_is_dismissed() {
        let (a, _) = two_tabs();
        let mut sheets = Sheets::default();
        let first = shown(&sheets.confirm(Pending::CloseTab(a), spec("close")).effects)[0];
        let r = sheets.confirm(
            Pending::Quit {
                reply_terminate: false,
            },
            spec("quit"),
        );
        assert!(matches!(r.replaced, Some(Pending::CloseTab(_))));
        // 先收起旧的；新的等旧的回报收起以后才挂上，不会两个同时在。
        assert_eq!(r.effects, [Effect::Dismiss(first)]);
        let (answered, effects) = sheets.resolve(first, Answer::Cancel);
        assert!(answered.is_none(), "the replaced confirm must not run");
        let [second] = shown(&effects)[..] else {
            panic!("{effects:?}")
        };
        let (answered, _) = sheets.resolve(second, Answer::Confirm);
        assert!(matches!(
            answered,
            Some((Pending::Quit { .. }, Answer::Confirm))
        ));
    }

    #[test]
    fn a_queued_confirm_that_is_replaced_never_shows() {
        let (a, b) = two_tabs();
        let mut sheets = Sheets::default();
        let note = shown(&sheets.notice(notice(NoticeKind::GpuLost, "gpu")))[0];
        // 提示挂着：确认先排队。
        assert!(
            sheets
                .confirm(Pending::CloseTab(a), spec("a"))
                .effects
                .is_empty()
        );
        let r = sheets.confirm(Pending::CloseTab(b), spec("b"));
        assert!(matches!(r.replaced, Some(Pending::CloseTab(t)) if t == a));
        assert!(
            r.effects.is_empty(),
            "nothing to dismiss, it was never shown"
        );
        let effects = sheets.ended(note);
        let [
            Effect::Show {
                id,
                sheet: SheetSpec::Dialog(d),
            },
        ] = &effects[..]
        else {
            panic!("{effects:?}")
        };
        assert_eq!(d.title, "b");
        assert!(matches!(
            sheets.resolve(*id, Answer::Confirm).0,
            Some((Pending::CloseTab(t), _)) if t == b
        ));
    }

    #[test]
    fn a_system_quit_joins_the_quit_confirm_on_screen() {
        let mut sheets = Sheets::default();
        let id = shown(
            &sheets
                .confirm(
                    Pending::Quit {
                        reply_terminate: false,
                    },
                    spec("quit"),
                )
                .effects,
        )[0];
        let r = sheets.confirm(
            Pending::Quit {
                reply_terminate: true,
            },
            spec("quit"),
        );
        assert!(r.replaced.is_none());
        assert_eq!(r.effects, [Effect::Activate]);
        // 答复系统的标志跟着确认结果回来。
        let (answered, _) = sheets.resolve(id, Answer::Confirm);
        assert!(matches!(
            answered,
            Some((
                Pending::Quit {
                    reply_terminate: true
                },
                Answer::Confirm
            ))
        ));
        // 反过来：系统发起的退出确认开着时按 ⌘Q，忽略，标志不丢。
        let id = shown(
            &sheets
                .confirm(
                    Pending::Quit {
                        reply_terminate: true,
                    },
                    spec("quit"),
                )
                .effects,
        )[0];
        let r = sheets.confirm(
            Pending::Quit {
                reply_terminate: false,
            },
            spec("quit"),
        );
        assert!(r.effects.is_empty() && r.replaced.is_none());
        assert!(matches!(
            sheets.resolve(id, Answer::Cancel).0,
            Some((
                Pending::Quit {
                    reply_terminate: true
                },
                Answer::Cancel
            ))
        ));
    }

    #[test]
    fn a_system_quit_brings_the_app_forward_even_while_queued() {
        let mut sheets = Sheets::default();
        let note = shown(&sheets.notice(notice(NoticeKind::Config, "bad key")))[0];
        let r = sheets.confirm(
            Pending::Quit {
                reply_terminate: true,
            },
            spec("quit"),
        );
        // 提示挂着，确认排在后面；app 要先到前面，用户才看得见提示、关掉它。
        assert_eq!(r.effects, [Effect::Activate]);
        assert_eq!(shown(&sheets.ended(note)).len(), 1);
        // ⌘Q 不带。
        let mut sheets = Sheets::default();
        let r = sheets.confirm(
            Pending::Quit {
                reply_terminate: false,
            },
            spec("quit"),
        );
        assert!(!r.effects.contains(&Effect::Activate));
    }

    #[test]
    fn a_replaced_system_quit_comes_back_so_the_caller_can_refuse_it() {
        let (a, _) = two_tabs();
        let mut sheets = Sheets::default();
        sheets.confirm(
            Pending::Quit {
                reply_terminate: true,
            },
            spec("quit"),
        );
        let r = sheets.confirm(Pending::CloseTab(a), spec("close"));
        assert!(matches!(
            r.replaced,
            Some(Pending::Quit {
                reply_terminate: true
            })
        ));
    }

    #[test]
    fn notices_of_one_kind_coalesce_while_queued() {
        let mut sheets = Sheets::default();
        let first = shown(&sheets.notice(notice(NoticeKind::Config, "1")))[0];
        // 正在显示的不动；后面同一种的只留最新的一个。
        assert!(sheets.notice(notice(NoticeKind::Config, "2")).is_empty());
        assert!(
            sheets
                .notice(notice(NoticeKind::NerdFontMissing, "font"))
                .is_empty()
        );
        assert!(sheets.notice(notice(NoticeKind::Config, "3")).is_empty());
        let mut bodies = Vec::new();
        let mut effects = sheets.ended(first);
        while let [
            Effect::Show {
                id,
                sheet: SheetSpec::Notice(n),
            },
        ] = &effects[..]
        {
            bodies.push(n.body.clone());
            effects = sheets.ended(*id);
        }
        assert_eq!(bodies, ["3", "font"]);
        assert!(effects.is_empty());
    }

    #[test]
    fn closing_a_tab_drops_the_confirm_about_it() {
        let (a, b) = two_tabs();
        let mut sheets = Sheets::default();
        let id = shown(
            &sheets
                .confirm(
                    Pending::Paste {
                        tab: a,
                        pane: pane(),
                        text: "secret".to_owned(),
                    },
                    spec("paste"),
                )
                .effects,
        )[0];
        let (other, effects) = sheets.tab_closed(b);
        assert!(other.is_none() && effects.is_empty());
        let (dropped, effects) = sheets.tab_closed(a);
        assert!(matches!(dropped, Some(Pending::Paste { tab, .. }) if tab == a));
        assert_eq!(effects, [Effect::Dismiss(id)]);
        assert!(!sheets.asking());
        assert!(sheets.resolve(id, Answer::Confirm).0.is_none());
    }

    #[test]
    fn closing_a_pane_drops_only_the_confirms_about_it() {
        let (a, _) = two_tabs();
        let mut ids = crate::pane_tree::PaneIds::default();
        let (p, q) = (ids.alloc(), ids.alloc());
        let mut sheets = Sheets::default();
        sheets.confirm(Pending::CloseTab(a), spec("close"));
        assert!(sheets.pane_closed(p).0.is_none(), "not about a pane");
        let mut sheets = Sheets::default();
        let id = shown(
            &sheets
                .confirm(Pending::ClosePane { tab: a, pane: p }, spec("close"))
                .effects,
        )[0];
        assert!(sheets.pane_closed(q).0.is_none());
        let (dropped, effects) = sheets.pane_closed(p);
        assert!(matches!(dropped, Some(Pending::ClosePane { pane, .. }) if pane == p));
        assert_eq!(effects, [Effect::Dismiss(id)]);
        // 关 tab 时也撤掉针对它里面 pane 的确认
        sheets.confirm(Pending::ClosePane { tab: a, pane: q }, spec("close"));
        assert!(sheets.tab_closed(a).0.is_some());
    }

    #[test]
    fn withdrawing_leaves_a_confirm_that_does_not_match() {
        let (a, _) = two_tabs();
        let mut sheets = Sheets::default();
        sheets.confirm(Pending::CloseTab(a), spec("close"));
        let is_paste = |p: &Pending| matches!(p, Pending::Paste { .. });
        assert!(sheets.withdraw(is_paste).0.is_none());
        assert!(sheets.asking());
        // 排队的（还没显示）撤掉时不用收起，也不会再显示。
        let mut sheets = Sheets::default();
        let note = shown(&sheets.notice(notice(NoticeKind::GpuLost, "gpu")))[0];
        sheets.confirm(
            Pending::Paste {
                tab: a,
                pane: pane(),
                text: String::new(),
            },
            spec("paste"),
        );
        let (dropped, effects) = sheets.withdraw(is_paste);
        assert!(dropped.is_some() && effects.is_empty());
        assert!(sheets.ended(note).is_empty());
    }

    #[test]
    fn debug_output_hides_pasted_text() {
        let (a, _) = two_tabs();
        let p = Pending::Paste {
            tab: a,
            pane: pane(),
            text: "hunter2".to_owned(),
        };
        let shown = format!("{p:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("<7 bytes>"), "{shown}");
    }

    #[test]
    fn debug_output_hides_links_and_titles() {
        let (a, _) = two_tabs();
        let link = format!(
            "{:?}",
            Pending::OpenLink("https://x.example/?token=abc123".to_owned())
        );
        assert!(!link.contains("abc123"), "{link}");
        assert!(link.contains("https: <31 bytes>"), "{link}");
        let rename = format!(
            "{:?}",
            Pending::Rename {
                tab: a,
                prefill: "me@secret-host:~/clients/acme".to_owned(),
            }
        );
        assert!(!rename.contains("secret"), "{rename}");
        let typed = format!("{:?}", Answer::Text("acme deal".to_owned()));
        assert_eq!(typed, "Text(<9 bytes>)");
        // 交给前端的效果里也一样：正文有链接全文，输入框预填标题。
        let effect = Effect::Show {
            id: 1,
            sheet: SheetSpec::Dialog(DialogSpec {
                text: Some("me@secret-host".to_owned()),
                ..spec("Open this link?")
            }),
        };
        let mut with_body = effect.clone();
        if let Effect::Show {
            sheet: SheetSpec::Dialog(d),
            ..
        } = &mut with_body
        {
            d.body = "https://x.example/?token=abc123".to_owned();
        }
        for e in [effect, with_body] {
            let shown = format!("{e:?}");
            assert!(
                !shown.contains("secret") && !shown.contains("abc123"),
                "{shown}"
            );
            assert!(shown.contains("Open this link?"), "{shown}");
        }
    }

    /// 收起旧确认以后，Rust 自己回报一次（前端在 Dismiss 之后当场投递）；完成回调要是也来了，
    /// 是重复的那一条。三种到达顺序都不能卡住队列，也不能执行被换下的确认。
    #[test]
    fn a_dismissed_confirm_is_ended_once_however_its_results_arrive() {
        let (a, b) = two_tabs();
        let replace = |sheets: &mut Sheets| {
            let old = shown(&sheets.confirm(Pending::CloseTab(a), spec("a")).effects)[0];
            let r = sheets.confirm(Pending::CloseTab(b), spec("b"));
            assert_eq!(r.effects, [Effect::Dismiss(old)]);
            old
        };

        // 只来一条（完成回调没来）：新的照样挂上。
        let mut sheets = Sheets::default();
        let old = replace(&mut sheets);
        let (answered, effects) = sheets.resolve(old, Answer::Cancel);
        assert!(answered.is_none());
        let [new] = shown(&effects)[..] else {
            panic!("{effects:?}")
        };

        // 两条先后到：第二条什么也不做，新的不受影响。
        let (answered, effects) = sheets.resolve(old, Answer::Confirm);
        assert!(answered.is_none() && effects.is_empty());
        assert!(matches!(
            sheets.resolve(new, Answer::Confirm).0,
            Some((Pending::CloseTab(t), _)) if t == b
        ));

        // 两条之间又来了一个新确认：它换下刚挂上的那个，重复的那条不碰它们。
        let mut sheets = Sheets::default();
        let old = replace(&mut sheets);
        let second = shown(&sheets.resolve(old, Answer::Cancel).1)[0];
        let r = sheets.confirm(
            Pending::Quit {
                reply_terminate: false,
            },
            spec("quit"),
        );
        assert_eq!(r.effects, [Effect::Dismiss(second)]);
        let (answered, effects) = sheets.resolve(old, Answer::Cancel);
        assert!(answered.is_none() && effects.is_empty());
        assert!(sheets.asking());
        let [third] = shown(&sheets.resolve(second, Answer::Cancel).1)[..] else {
            panic!()
        };
        assert!(matches!(
            sheets.resolve(third, Answer::Confirm).0,
            Some((Pending::Quit { .. }, Answer::Confirm))
        ));
    }

    #[test]
    fn ids_are_unique_across_windows() {
        let mut one = Sheets::default();
        let mut two = Sheets::default();
        let a = shown(&one.notice(notice(NoticeKind::Config, "x")))[0];
        let b = shown(&two.notice(notice(NoticeKind::Config, "x")))[0];
        assert_ne!(a, b);
    }

    #[test]
    #[should_panic(expected = "must be reported through resolve")]
    #[cfg(debug_assertions)]
    fn a_confirm_cannot_be_ended_like_a_notice() {
        let (a, _) = two_tabs();
        let mut sheets = Sheets::default();
        let id = shown(&sheets.confirm(Pending::CloseTab(a), spec("a")).effects)[0];
        sheets.ended(id);
    }

    #[test]
    fn without_native_sheets_closing_proceeds_and_the_rest_is_declined() {
        let (a, _) = two_tabs();
        assert_eq!(Pending::CloseTab(a).answer_without_ui(), Answer::Confirm);
        assert_eq!(
            Pending::ClosePane {
                tab: a,
                pane: pane()
            }
            .answer_without_ui(),
            Answer::Confirm
        );
        assert_eq!(
            Pending::Quit {
                reply_terminate: false
            }
            .answer_without_ui(),
            Answer::Confirm
        );
        assert_eq!(
            Pending::OpenLink("ssh://x".into()).answer_without_ui(),
            Answer::Cancel
        );
        assert_eq!(
            Pending::Paste {
                tab: a,
                pane: pane(),
                text: String::new()
            }
            .answer_without_ui(),
            Answer::Cancel
        );
    }
}
