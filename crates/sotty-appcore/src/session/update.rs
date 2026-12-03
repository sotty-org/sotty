//! 角落里的重启按钮（`docs/design/upgrade-handoff.md` §2.5）："装了新版本"的状态和点了以后做什么。

use super::*;

impl Session {
    /// 磁盘上装着的包换成了别的构建（`update` 是 Some），或者又和正在跑的一样了（None）。变了才
    /// 重排：角落里多了或少了控件，各窗口的 chrome 跟着变，变了的窗口重画。
    pub fn set_update_available(&mut self, update: Option<UpdateInfo>) {
        if self.update == update {
            return;
        }
        self.update = update;
        for win in self.windows.ids() {
            self.relayout_if_changed(win);
        }
    }

    /// 角落里有哪些控件（`chrome::ChromeInput::corner_items`）：重启按钮和共享图标。
    pub(super) fn corner_items(&self) -> CornerItems {
        CornerItems {
            restart: self.update.is_some(),
            share: self.share_look().is_some(),
        }
    }

    /// 重启：点了角落里的重启按钮、VoiceOver 按了它，或者菜单的 Restart Sotty（`win` 是 None
    /// 时是没有终端窗口在前面）。和 ⌘Q 一样先问，确认以后退出再打开 Sotty（[`AppEffect::QuitRelaunch`]），
    /// 窗口和 tab 由外壳恢复。
    pub(super) fn restart_requested(&mut self, win: Option<WindowId>) {
        #[cfg(test)]
        {
            self.restart_requests += 1;
        }
        debug!("restart requested from window {win:?}");
        self.quit_asking(false, true);
    }
}
