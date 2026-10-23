// 原生 tab 栏上的就地改名（KELP_CHROME_NATIVE，docs/design/macos-shell.md §3.6 第 4a 阶段 4a-4）：顶部
// tab 条和侧栏共用。双击 tab 由 Swift 自己开始，菜单的 Rename Tab 经 BEGIN_TAB_RENAME 开始，两条路都
// 预填快照里的标题。输入框是 InlineField（结束方式和 Drawn 模式一样）；提交交给 kelp_tab_rename，
// 取消不调。Rust 不为原生 tab 栏发 END_INLINE_EDIT，下面几种由这里结束：
// - 编辑中那个 tab 从快照里消失了：取消，不调（kelp.h 的 kelp_tab_rename）；
// - 活动 tab 换了（点了别的 tab、⌘} 切 tab）：提交，和 Drawn 模式切 tab 时一样；
// - tab 换了位置（侧栏和顶部 tab 条互换）、侧栏收起：提交；
// - 窗口关了：移走，不提交（ChromeController.abandonRename）。
// 窗口失去焦点时不提交，切回来接着改，和 Finder 改文件名一样（Drawn 模式由 Rust 在失焦时提交，
// 这里有意不同）。
// 标题可能带路径、主机名，不写进日志。

import AppKit

@MainActor
final class TabRename {
    /// 提交：tab、输入框里的文字、预填的标题（TabActions.rename）。
    var commit: @MainActor (UInt64, String, String) -> Void = { _, _, _ in }
    /// 编辑结束了（提交、取消、移走都算），参数是 tab：把藏起来的标题显示回来。
    var ended: @MainActor (UInt64) -> Void = { _ in }
    /// 正在改名的 tab、进入编辑时预填的标题和输入框。
    private(set) var editing: (id: UInt64, prefill: String, field: InlineField)?

    var id: UInt64? { editing?.id }

    /// 在 view 上开始编辑，rect 是标题文字所在的矩形（InlineField.begin）。上一个还没结束的话先
    /// 提交。挂不上（view 不在窗口里）时什么也不做，返回 false。
    @discardableResult
    func begin(_ tab: TabItem, in view: NSView, rect: NSRect, font: NSFont) -> Bool {
        commitNow()
        let id = tab.id
        let prefill = tab.title
        var field: InlineField?
        field = InlineField.begin(in: view, rect: rect, font: font, text: prefill) {
            [weak self] outcome in
            guard let self else { return }
            // 挂不上时 begin 当场回调，那时 field 还是 nil、editing 是上一个（已经清掉了）。
            if let field, self.editing?.field === field { self.editing = nil }
            if case let .commit(text) = outcome { self.commit(id, text, prefill) }
            self.ended(id)
        }
        guard let field else { return false }
        editing = (id, prefill, field)
        return true
    }

    /// 新的快照：编辑中的 tab 没了就取消（不调 commit），活动 tab 换了就提交。
    func follow(old: TabSnapshot, new: TabSnapshot) {
        guard let id else { return }
        if !new.tabs.contains(where: { $0.id == id }) {
            abandon()
        } else if new.active != old.active {
            commitNow()
        }
    }

    /// 标题挪了：输入框跟过去。
    func move(to rect: NSRect) {
        editing?.field.move(to: rect)
    }

    /// 照常提交（和按 Return 一样）。没在编辑时什么也不做。
    func commitNow() {
        editing?.field.commit()
    }

    /// 移走输入框，不提交。
    func abandon() {
        guard let (id, _, field) = editing else { return }
        editing = nil
        field.abandon()
        ended(id)
    }
}
