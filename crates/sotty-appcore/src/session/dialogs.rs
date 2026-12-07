use super::*;

/// 粘贴确认回来时要不要发出去：用户选了粘贴，而且它的 tab 还是活动 tab（确认之前切走或者
/// 关掉了 tab 就作废，不会粘到别的 tab 里）。
pub(super) fn paste_applies(tab: TabId, answer: &Answer, active: Option<TabId>) -> bool {
    *answer == Answer::Confirm && active == Some(tab)
}

impl Session {
    /// 关 tab：里面还有任务在跑（前台不是 shell）就先问，用户选了 Close 才关。
    /// shell 空闲、子进程已经退出时直接关。
    pub(super) fn close_tab_asking(&mut self, id: TabId) {
        // 分屏后 tab 里任何一个 pane 有任务在跑都要问，不只是焦点 pane。
        let Some(name) = self.panes.of_tab(id).find_map(Pane::running_process) else {
            self.close_tab(id);
            return;
        };
        let (title, body) = crate::closing::close_tab_prompt(&name);
        self.ask(
            self.windows.of_tab(id),
            Pending::CloseTab(id),
            confirm_spec(title, body, "Close"),
        );
    }

    /// 退出（⌘Q、关窗口；`reply_terminate` 时是 Dock 的 Quit、注销、关机）：有 tab 里还有
    /// 任务在跑就先问。系统发起的要答复系统；那时 app 可能在后台，[`Sheets`] 会先把它带到前面。
    /// `relaunch`：重启（角落的按钮、Restart Sotty），问法和退出一样，确认以后退出再打开。
    pub(super) fn quit_asking(&mut self, reply_terminate: bool, relaunch: bool) {
        // 挂在 key window 上；没有时（系统发起的退出、app 在后台）挂在第一个窗口上。正在关的
        // 窗口不挂（close_window 把它上面的退出确认挪过来时就是这样）。
        let open = |win: WindowId| self.windows.get(win).is_some_and(|w| !w.closing);
        let on = self
            .key_window
            .filter(|&win| open(win))
            .or_else(|| self.windows.iter().find(|w| !w.closing).map(|w| w.id));
        let pending = Pending::Quit {
            reply_terminate,
            relaunch,
        };
        let busy = self.busy_tab_count();
        let unresumable = self.unresumable_tabs();
        let prompt = if relaunch {
            crate::closing::restart_prompt(busy, &unresumable)
                .map(|(title, body)| (title, body, "Restart"))
        } else {
            crate::closing::quit_prompt(busy, &unresumable)
                .map(|(title, body)| (title, body, "Quit"))
        };
        match prompt {
            Some((title, body, confirm)) => {
                self.ask(on, pending, confirm_spec(title, body, confirm))
            }
            None => self.answered(pending, Answer::Confirm),
        }
    }

    /// 在 `win` 上请求一个确认（appcore `dialog`）。窗口上一次只挂一个 sheet，排队和替换由
    /// [`Sheets`] 管；结果经 [`MainMsg::DialogResult`] 回到 [`Session::answered`]。没有窗口、或者
    /// 没有原生 sheet（别的平台）时当场按 [`Pending::answer_without_ui`] 回答。
    pub(super) fn ask(&mut self, win: Option<WindowId>, pending: Pending, spec: DialogSpec) {
        #[cfg(target_os = "macos")]
        if let Some(w) = win.and_then(|win| self.windows.view_mut(win)) {
            let requested = w.sheets.confirm(pending, spec);
            self.effects.push_sheets(w.id, requested.effects);
            // 被换下的旧确认按取消处理（系统发起的退出要答复不退）。
            if let Some(old) = requested.replaced {
                self.answered(old, Answer::Cancel);
            }
            return;
        }
        let _ = (win, spec);
        let answer = pending.answer_without_ui();
        // 不静默：比如启动早期还没有窗口时的粘贴会被当作取消。Debug 不含粘贴原文。
        debug!("no sheet to ask with, answering {pending:?} with {answer:?}");
        self.answered(pending, answer);
    }

    /// 确认有了回答。确认期间情况可能变了，执行之前重新校验前提：tab 还在不在、还是不是
    /// 活动 tab。
    pub(super) fn answered(&mut self, pending: Pending, answer: Answer) {
        let yes = answer == Answer::Confirm;
        match pending {
            Pending::CloseTab(id) => {
                if yes {
                    self.close_existing(vec![id]);
                }
            }
            Pending::ClosePane { pane, .. } => {
                if yes {
                    self.close_pane(pane);
                }
            }
            Pending::CloseTabs { ids, .. } => {
                if yes {
                    self.close_existing(ids);
                }
            }
            Pending::CloseWindow(win) => {
                if yes {
                    self.close_window(win);
                }
            }
            Pending::Quit {
                reply_terminate,
                relaunch,
            } => {
                if reply_terminate {
                    // 答复退出之后 AppKit 发 applicationWillTerminate（winit 调 `exiting`），
                    // 然后直接结束进程，run_app 不会返回。
                    self.effects.push_app(AppEffect::ReplyTerminate(yes));
                } else if yes && relaunch {
                    self.effects.push_app(AppEffect::QuitRelaunch);
                } else if yes {
                    self.effects.push_app(AppEffect::Quit);
                }
            }
            Pending::OpenLink(uri) => {
                if yes {
                    launch_link(&uri);
                }
            }
            Pending::OpenPath(path) => {
                if yes {
                    launch_path(&path);
                }
            }
            Pending::Paste { tab, pane, text } => {
                let active = self
                    .windows
                    .of_tab(tab)
                    .and_then(|win| self.active_tab(win));
                if paste_applies(tab, &answer, active) {
                    self.send_paste(pane, &text);
                }
            }
        }
    }

    /// 告诉用户一件事（不用回答）。同一种还在排队时换成新的内容。挂在 key window 上，没有时
    /// 挂在第一个不在关的窗口上；一个都没有（Settings 在前面时重载出错）时先存着，等下一个
    /// 窗口出来再挂（[`Session::show_held_notices`]）。别的平台还没有原生 sheet，只记日志。
    pub(super) fn notice(&mut self, kind: NoticeKind, title: &str, body: &str) {
        let spec = NoticeSpec {
            kind,
            title: title.to_owned(),
            body: body.to_owned(),
        };
        #[cfg(target_os = "macos")]
        {
            let on = self
                .key_window
                .filter(|&win| self.windows.get(win).is_some_and(|w| !w.closing))
                .or_else(|| self.windows.iter().find(|w| !w.closing).map(|w| w.id));
            match on.and_then(|win| self.windows.view_mut(win)) {
                Some(w) => self.effects.push_sheets(w.id, w.sheets.notice(spec)),
                None => {
                    warn!("no window to show {kind:?}; held until one opens");
                    self.held_notices.retain(|held| held.kind != kind);
                    self.held_notices.push(spec);
                }
            }
        }
        // 正文照原样写进日志：别的平台还没有 sheet，日志是看到这条提示的唯一途径。
        #[cfg(not(target_os = "macos"))]
        info!("{}: {}", spec.title, spec.body);
    }

    /// 没有窗口时存下的提示，挂到刚显示出来的 `win` 上。
    #[cfg(target_os = "macos")]
    pub(super) fn show_held_notices(&mut self, win: WindowId) {
        for spec in std::mem::take(&mut self.held_notices) {
            if let Some(w) = self.windows.view_mut(win) {
                self.effects.push_sheets(w.id, w.sheets.notice(spec));
            }
        }
    }
}
