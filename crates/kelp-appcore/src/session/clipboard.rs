use super::*;

/// 有风险的粘贴要问的话（标题、正文）。
pub(super) fn paste_prompt(risk: kelp_core::PasteRisk) -> (&'static str, &'static str) {
    match risk {
        kelp_core::PasteRisk::MultipleLines => (
            "Paste multiple lines?",
            "The shell may run each line as a command.",
        ),
        kelp_core::PasteRisk::ControlCharacters => (
            "Paste text with control characters?",
            "The text contains characters a program could treat as commands or that change how it looks.",
        ),
    }
}

impl Session {
    pub(super) fn scroll(&mut self, win: WindowId, scroll: ViewportScroll) {
        if let Some(pane) = self.active_pane(win) {
            pane.core().lock().scroll_viewport(scroll);
            self.redraw(win);
            self.follow_scroll(win);
        }
    }

    /// 没有选区时什么都不做：macOS 上 Cmd+C 不发 ^C（§3.5）。写剪贴板是同步的
    /// （[`Host::clipboard_write`]）：同一批里紧跟着的 ⌘V 要读到这次复制的内容。
    pub(super) fn copy_selection(&mut self, win: WindowId) {
        let Some(text) = self
            .active_pane(win)
            .and_then(|p| p.core().lock().selection_text())
        else {
            return;
        };
        self.host.clipboard_write(text);
    }

    /// 粘贴（⌘V）。先看剪贴板有哪些类型，按 文件 > 文本 > 图片 选来源、只读那一种
    /// （[`paste::choose_and_read`]）：文件粘贴转义后的路径；只有图片时存成临时 PNG，粘贴它的
    /// 路径（`docs/research/paste-image.md`）。最后都当作文本经 [`Session::paste_text`] 发出去。
    pub(super) fn paste(&mut self, win: WindowId) {
        if !self.can_paste(win) {
            return;
        }
        let snapshot = self.host.clipboard_snapshot();
        let host = &mut self.host;
        #[cfg(unix)]
        let store = &self.paste_store;
        let read = paste::choose_and_read(snapshot.kinds, |source| match source {
            PasteSource::Text => host.clipboard_read_text().map(Clip::Text),
            PasteSource::FileUrls => {
                let mut paths = host.clipboard_read_file_urls();
                paths.retain(|p| p.is_absolute());
                (!paths.is_empty()).then_some(Clip::Paths(paths))
            }
            PasteSource::Image => {
                // 同一份剪贴板内容存过就直接用那个文件，不再读图（只有 TIFF 时要转 PNG，慢）。
                #[cfg(unix)]
                if let Some(path) = store.saved_for(snapshot.change_count) {
                    return Some(Clip::Saved(path));
                }
                // 不在这里读：只有 TIFF 时要转 PNG，大图要好几秒，交给后台线程。图片是最后一个
                // 来源，读不到也没有别的可换。
                Some(Clip::Image)
            }
        });
        let text = match read {
            Some((_, Clip::Text(text))) => text,
            Some((_, Clip::Paths(paths))) => {
                debug!("pasting {} files", paths.len());
                paste::escape_paths(&paths)
            }
            Some((_, Clip::Image)) => {
                self.read_image_later(win, snapshot.change_count);
                return;
            }
            #[cfg(unix)]
            Some((_, Clip::Saved(path))) => paste::escape_paths(&[path]),
            None => {
                debug!("nothing to paste in {:?}", snapshot.kinds);
                return;
            }
        };
        self.paste_text(win, text);
    }

    /// 现在能不能粘贴（⌘V、拖进文件）。没有活动的 pane、或者它的子进程已经退出（粘贴了也没
    /// 人读）时，不读剪贴板、不存图。
    ///
    /// 确认 sheet 挂着时菜单的 Paste 照样会来（sheet 是 key window，菜单不拦）：不接受，
    /// 免得有风险的粘贴换掉正在问的确认（换掉系统的退出就等于答复不退），或者没风险的
    /// 直接写进 sheet 后面的程序。改名输入框里的 ⌘V 走 text_editing_action，不经过这里。
    pub(super) fn can_paste(&self, win: WindowId) -> bool {
        self.active_pane_id(win)
            .is_some_and(|pane| self.can_paste_into(pane))
    }

    /// 能不能往 `pane` 里粘贴：它的窗口上没有开着的确认，pane 还没退出。
    pub(super) fn can_paste_into(&self, pane: PaneId) -> bool {
        #[cfg(target_os = "macos")]
        if self
            .panes
            .tab_of(pane)
            .and_then(|tab| self.windows.of_tab(tab))
            .and_then(|win| self.windows.view(win))
            .is_some_and(|w| w.sheets.asking())
        {
            debug!("a confirm is open, ignoring paste");
            return false;
        }
        self.panes
            .get(pane)
            .is_some_and(|pane| pane.exited.is_none() && pane.control_label().is_none())
    }

    /// 剪贴板里只有图片：在读图线程上读出来（只有 TIFF 时转成 PNG）、存成临时文件，存好了
    /// 回到主线程把路径粘贴进现在这个 pane（[`Session::image_read`]）。主线程不等：大图转换要
    /// 好几秒（`docs/research/paste-image.md` §12）。
    ///
    /// 同一份剪贴板内容（`change_count` 相同）已经在读，就不再读一次，把这个 pane 也挂上，
    /// 读完一起粘贴；同一个 pane 连按两次只粘贴一次。
    #[cfg(unix)]
    pub(super) fn read_image_later(&mut self, win: WindowId, change_count: Option<i64>) {
        let Some(pane) = self.active_pane_id(win) else {
            return;
        };
        if change_count.is_some()
            && let Some(reading) = self
                .image_pastes
                .iter_mut()
                .find(|p| p.change_count == change_count)
        {
            debug!("already reading this clipboard image");
            if !reading.panes.contains(&pane) {
                reading.panes.push(pane);
            }
            return;
        }
        let id = self.next_image_paste;
        self.next_image_paste += 1;
        let job = ImageJob {
            id,
            read: self.host.clipboard_png_reader(),
            saver: self.paste_store.saver(),
        };
        match self.send_image_job(job) {
            Ok(()) => self.image_pastes.push(ImagePaste {
                id,
                change_count,
                panes: vec![pane],
            }),
            Err(err) => warn!("could not start reading the clipboard image: {err}"),
        }
    }

    /// 交给读图线程，还没有就起一个。只有一个线程：连按 ⌘V 粘贴几张不同的图，不会一次起好几个
    /// 线程、同时转好几张大图（一张 8000² 的 TIFF 峰值约 1.75 GB），结果也按按下的顺序回来。
    ///
    /// 线程意外退出了（发不进去）：排在它那里的读图跟着丢了，它们的记录永远等不到结果，之后
    /// 同一份剪贴板的 ⌘V 都会合并进去、再也粘不出来。所以清掉这些记录、提示一次，起新线程重发
    /// 这一次。
    #[cfg(unix)]
    pub(super) fn send_image_job(&mut self, job: ImageJob) -> std::io::Result<()> {
        let job = match &self.image_worker {
            Some(worker) => match worker.tx.send(job) {
                Ok(()) => return Ok(()),
                Err(mpsc::SendError(job)) => {
                    self.image_worker = None;
                    self.image_reader_lost();
                    job
                }
            },
            None => job,
        };
        let worker = ImageWorker::start(self.main_tx.clone())?;
        worker
            .tx
            .send(job)
            .map_err(|_| std::io::Error::other("the image reader has stopped"))?;
        self.image_worker = Some(worker);
        Ok(())
    }

    /// 读图线程意外没了（[`Session::send_image_job`]）：排在它那里的读图作废。它已经读完、
    /// 结果还在主线程队列里没处理的也一起作废（结果到了找不到记录，存好的文件由 `SavedImage`
    /// 删掉）。
    ///
    /// 作废的都是更早的剪贴板内容（同一份内容的 ⌘V 会合并进已有的记录，不会发新的读图），
    /// 这一次 ⌘V 会重发、照常贴出来。所以提示说的是之前那张图，用户要贴得重新复制它；等着的
    /// pane 都不在了就不提示，和 [`Session::image_read`] 一样。
    #[cfg(unix)]
    pub(super) fn image_reader_lost(&mut self) {
        let lost = std::mem::take(&mut self.image_pastes);
        if lost.is_empty() {
            return;
        }
        warn!(
            "the image reader stopped, {} image pastes are lost",
            lost.len()
        );
        let waiting = lost
            .iter()
            .flat_map(|p| &p.panes)
            .any(|&id| self.panes.get(id).is_some_and(|p| p.exited.is_none()));
        if waiting {
            self.notice(
                NoticeKind::PasteFailed,
                "Kelp couldn't paste an earlier image.",
                "Kelp stopped reading it before it finished. Copy the image again to paste it.",
            );
        }
    }

    /// 后台读完图片（[`Session::read_image_later`]）。粘贴进按过 ⌘V 的每个 pane，切到别的 tab
    /// 了也一样；已经关了、子进程退出了的 pane 跳过。太大或者存不了时提示一次，等着的 pane
    /// 全都不在了就不提示。
    ///
    /// 存好的文件总要登记，退出时才删得到。按发起时的版本号记：读的时候剪贴板已经换了内容
    /// 的话，读到的可能是新的图，记在旧版本号下面也不会被错用，版本号只增不减，旧的不会再来。
    #[cfg(unix)]
    pub(super) fn image_read(&mut self, read: ImageRead) {
        let ImageRead { id, outcome } = read;
        let Some(i) = self.image_pastes.iter().position(|p| p.id == id) else {
            return;
        };
        let ImagePaste {
            change_count,
            panes,
            ..
        } = self.image_pastes.remove(i);
        let saved = match outcome {
            ImageOutcome::Saved(file) => {
                let path = file.take();
                self.paste_store.saved(change_count, path.clone());
                Ok(path)
            }
            other => Err(other),
        };
        let live: Vec<PaneId> = panes
            .into_iter()
            .filter(|&id| self.panes.get(id).is_some_and(|p| p.exited.is_none()))
            .collect();
        if live.is_empty() {
            debug!("the panes that pasted the image are gone");
            return;
        }
        match saved {
            Ok(path) => {
                debug!("pasting an image as a file into {} panes", live.len());
                let text = paste::escape_paths(&[path]);
                for pane in live {
                    self.paste_text_into(pane, text.clone());
                }
            }
            Err(ImageOutcome::Unusable(err)) => self.image_unusable(err),
            Err(ImageOutcome::Failed(err)) => {
                warn!("could not save the pasted image: {err}");
                self.notice(
                    NoticeKind::PasteFailed,
                    "Kelp couldn't paste the image.",
                    &err.to_string(),
                );
            }
            Err(ImageOutcome::Nothing) => debug!("no image in the clipboard after all"),
            Err(ImageOutcome::Saved(_)) => unreachable!("a saved image is taken above"),
        }
    }

    /// 剪贴板里的图片太大（[`paste::PngError`]）：提示，不粘贴。贴了没反应又没提示最让人摸不着
    /// 头脑。
    ///
    /// 大小按 Finder 的口径用十进制 MB（1 MB = 1 000 000 字节），和用户在 Finder 里看到的对得上。
    /// 图片的大小向上取整、上限向下取整：刚过上限的图片显示的数字也比上限大。只有 TIFF、转换前
    /// 就放弃时没有 PNG 的大小，不报数字，建议存成文件拖进来（拖放只粘贴路径，不读图片）。
    pub(super) fn image_unusable(&mut self, err: paste::PngError) {
        debug!("clipboard image is unusable: {err:?}");
        const MB: u64 = 1_000_000;
        let body = match err {
            paste::PngError::TooLarge { bytes } => format!(
                "The image is about {} MB. Images up to {} MB can be pasted.",
                bytes.div_ceil(MB),
                paste::MAX_IMAGE_BYTES as u64 / MB
            ),
            paste::PngError::TooLargeToConvert => "The image is too large to convert for \
                 pasting. Save it as a file and drag the file into the window instead."
                .to_owned(),
        };
        self.notice(
            NoticeKind::PasteFailed,
            "The image is too large to paste.",
            &body,
        );
    }

    /// 别的平台还没有存图的地方（[`paste::PasteStore`] 只在 unix 上）：只有图片时不粘贴。
    #[cfg(not(unix))]
    pub(super) fn read_image_later(&mut self, _win: WindowId, _change_count: Option<i64>) {
        debug!("pasting images is not supported here");
    }

    /// 文件拖进了窗口，一个文件调一次。同一轮事件里拖进来的攒起来，
    /// 到 [`Session::tick`] 合成一次粘贴（[`Session::paste_dropped`]）。
    pub fn file_dropped(&mut self, win: WindowId, path: PathBuf) {
        if !self.is_window(win) {
            return;
        }
        if let Some(w) = self.windows.view_mut(win) {
            w.dropped.push(path);
        }
    }

    /// 把每个窗口攒下的拖放文件当作转义后的路径粘贴进它的活动 tab，用空格分隔（和 Finder
    /// 复制的文件一样）。
    pub(super) fn paste_dropped(&mut self) {
        for win in self.windows.ids() {
            let Some(w) = self.windows.view_mut(win) else {
                continue;
            };
            if w.dropped.is_empty() {
                continue;
            }
            let mut paths = std::mem::take(&mut w.dropped);
            paths.retain(|p| p.is_absolute());
            if paths.is_empty() || !self.can_paste(win) {
                continue;
            }
            debug!("pasting {} dropped files", paths.len());
            self.paste_text(win, paste::escape_paths(&paths));
        }
    }

    /// 文件拖到窗口上松开（Swift 外壳的 `kelp_window_drop_files`）：转义后的路径用空格分隔，
    /// 当场粘贴进落点下面的 pane（[`Session::drop_target`]），不改焦点。返回粘了没有（挂上
    /// 确认也算）。有一个不是绝对路径就整批不粘：少粘一个参数，后面接 rm、mv 时看不出来。
    pub fn files_dropped_at(
        &mut self,
        win: WindowId,
        pos: (f64, f64),
        paths: Vec<PathBuf>,
    ) -> bool {
        if !self.is_window(win) || paths.is_empty() {
            return false;
        }
        let relative = paths.iter().filter(|p| !p.is_absolute()).count();
        if relative > 0 {
            debug!(
                "{relative} of {} dropped paths are relative; none pasted",
                paths.len()
            );
            return false;
        }
        let Some(pane) = self.drop_target(win, pos) else {
            return false;
        };
        debug!("pasting {} dropped files", paths.len());
        self.paste_text_into(pane, paste::escape_paths(&paths));
        true
    }

    /// 文字拖到窗口上松开（`kelp_window_drop_text`）：和粘贴一样，开着 bracketed paste 时包起来，
    /// 有风险时先确认；落点和返回值同 [`Session::files_dropped_at`]。
    pub fn text_dropped_at(&mut self, win: WindowId, pos: (f64, f64), text: String) -> bool {
        if !self.is_window(win) || text.is_empty() {
            return false;
        }
        let Some(pane) = self.drop_target(win, pos) else {
            return false;
        };
        debug!("pasting {} dropped bytes", text.len());
        self.paste_text_into(pane, text);
        true
    }

    /// 拖放粘进哪个 pane：落点（物理像素）下面的；落在分隔线、tab 栏、网格外时是活动 pane。
    /// 不能粘贴时是 None。
    pub(super) fn drop_target(&self, win: WindowId, pos: (f64, f64)) -> Option<PaneId> {
        let pane = self
            .pane_under(win, pos)
            .or_else(|| self.active_pane_id(win))?;
        self.can_paste_into(pane).then_some(pane)
    }

    /// 把文字粘贴进 `win` 的活动 tab。程序没开 bracketed paste、内容又可能被当成命令执行时（见
    /// `kelp_core::paste_risk`），先挂一个确认 sheet，用户选了 Paste 才发出去。
    pub(super) fn paste_text(&mut self, win: WindowId, text: String) {
        if let Some(pane) = self.active_pane_id(win) {
            self.paste_text_into(pane, text);
        }
    }

    /// 粘贴进 `pane_id`（不一定是活动的 pane：后台读完的图片回到发起时的 pane）。
    pub(super) fn paste_text_into(&mut self, pane_id: PaneId, text: String) {
        if self
            .panes
            .get(pane_id)
            .is_none_or(|p| p.control_label().is_some())
        {
            return;
        }
        let Some(tab) = self.panes.tab_of(pane_id) else {
            return;
        };
        let Some(pane) = self.panes.get(pane_id) else {
            return;
        };
        let bracketed = pane.core().lock().modes().bracketed_paste;
        match kelp_core::paste_risk(&text, bracketed) {
            None => self.send_paste(pane_id, &text),
            Some(risk) => {
                let (title, body) = paste_prompt(risk);
                // 同一个 tab 已经在问了：sheet 挡着窗口，不再叠一个（dialog 忽略相同的请求）。
                self.ask(
                    self.windows.of_tab(tab),
                    Pending::Paste {
                        tab,
                        pane: pane_id,
                        text,
                    },
                    confirm_spec(title, body.to_owned(), "Paste"),
                );
            }
        }
    }

    /// 粘到 `id` 这个 pane：确认过的粘贴回到发起时的 pane，确认期间焦点换到别的 pane 也一样。
    pub(super) fn send_paste(&mut self, id: PaneId, text: &str) {
        if let Some(pane) = self.panes.get(id)
            && pane.exited.is_none()
        {
            pane.core().lock().scroll_viewport(ViewportScroll::Bottom);
            pane.paste(text);
            let Some(win) = self
                .panes
                .tab_of(id)
                .and_then(|tab| self.windows.of_tab(tab))
            else {
                return;
            };
            if let Some(w) = self.windows.get_mut(win) {
                w.blink.activity(Instant::now());
            }
            self.redraw(win);
            if self.active_pane_id(win) == Some(id) {
                self.follow_scroll(win);
            }
        }
    }
}
