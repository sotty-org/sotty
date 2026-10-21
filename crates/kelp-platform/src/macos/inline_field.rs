//! 就地编辑：在 view 上按给定的矩形叠一个原生 NSTextField（给 tab 改名）。输入法、选区、
//! 复制粘贴都是系统自带的。
//!
//! 结束方式和 Finder 改名一样：Return、Tab 提交，Esc 取消，输入框失去键盘焦点（点了别处）
//! 提交。窗口失焦、切 tab、窗口 resize 这些 AppKit 不会结束编辑，由调用方调
//! [`InlineField::commit`]；tab 被关时直接 drop，不回调。

use std::cell::{Cell, OnceCell};
use std::ffi::c_void;
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSControl, NSControlTextEditingDelegate, NSFont, NSLineBreakMode, NSResponder, NSText,
    NSTextField, NSTextFieldDelegate, NSTextView, NSView, NSWindow,
};
use objc2_foundation::{NSNotification, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

use crate::Rect;

/// 编辑怎么结束的。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineEdit {
    /// 提交，带输入框里的文字（可能是空串）。
    Commit(String),
    /// 取消（Esc，或者 [`InlineField::cancel`]）。
    Cancel,
}

/// 输入框的字体：系统 UI 字体（SF），和自绘的 tab 标题一样。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InlineFieldFont {
    /// 字号，pt。
    pub size: f64,
    /// NSFontWeight 的值：0 是 Regular，0.23 是 Medium，0.3 是 Semibold。
    pub weight: f64,
}

type OnEnd = Box<dyn FnOnce(InlineEdit)>;

pub(super) struct DelegateIvars {
    on_end: Cell<Option<OnEnd>>,
    field: OnceCell<Retained<NSTextField>>,
    /// 编辑前窗口的第一响应者（另一个输入框正在编辑时是那个输入框），结束时把焦点还给它。
    focus: Retained<NSResponder>,
    /// 叠输入框的那个 view。`focus` 已经不在窗口里时，焦点给它。
    view: Retained<NSView>,
}

define_class!(
    // SAFETY: NSObject 没有子类化要求；FieldDelegate 不实现 Drop。
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KelpInlineFieldDelegate"]
    #[ivars = DelegateIvars]
    pub(super) struct FieldDelegate;

    unsafe impl NSObjectProtocol for FieldDelegate {}

    unsafe impl NSControlTextEditingDelegate for FieldDelegate {
        /// Return 和 Tab 提交，Esc 取消。组字时这些键由输入法处理，不会到这里。
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, _control: &NSControl, _text_view: &NSTextView, command: Sel) -> bool {
            // 宏把方法体的值转成 BOOL，提前 return 的 bool 转不了，所以写成一个表达式。
            match end_for(command) {
                Some(commit) => {
                    self.end(commit);
                    true
                }
                None => false,
            }
        }

        /// 输入框失去键盘焦点：点了别处，或者程序把焦点给了别的视图。
        #[unsafe(method(controlTextDidEndEditing:))]
        fn did_end_editing(&self, _notification: &NSNotification) {
            self.end(true);
        }
    }

    unsafe impl NSTextFieldDelegate for FieldDelegate {}
);

impl FieldDelegate {
    /// 结束编辑：焦点还给原来的视图，移走输入框，再回调。只回调一次，之后什么也不做。
    fn end(&self, commit: bool) {
        let Some(on_end) = self.ivars().on_end.take() else {
            return;
        };
        // 回调里调用方可能 drop 掉 InlineField，也就是这个 delegate；先留一个引用。
        let _keep = self.retain();
        let text = self.field().stringValue().to_string();
        self.dismiss();
        on_end(if commit {
            InlineEdit::Commit(text)
        } else {
            InlineEdit::Cancel
        });
    }

    /// 移走输入框。还在编辑时（焦点在输入框里）先把焦点还给编辑前的第一响应者，它已经不在
    /// 这个窗口里了、或者不肯接，就给叠输入框的 view；焦点已经去了别处（点了别的视图）就不
    /// 抢回来。
    fn dismiss(&self) {
        let field = self.field();
        if field.currentEditor().is_some()
            && let Some(window) = field.window()
        {
            let ivars = self.ivars();
            let focus: &NSResponder = match ivars.focus.downcast_ref::<NSView>() {
                Some(view) if view.window().as_deref() != Some(&*window) => &ivars.view,
                _ => &ivars.focus,
            };
            // 这会让输入框结束编辑，`controlTextDidEndEditing:` 进来时 on_end 已经取走了。
            // 原来的响应者不肯接时焦点给 view，不留在窗口上。实测它的 becomeFirstResponder 返回
            // NO 时 makeFirstResponder 照样返回 YES，第一响应者成了窗口自己，所以两样都看。
            let window_itself: &NSResponder = &window;
            if !window.makeFirstResponder(Some(focus))
                || window
                    .firstResponder()
                    .is_none_or(|responder| *responder == *window_itself)
            {
                window.makeFirstResponder(Some(&ivars.view));
            }
        }
        field.removeFromSuperview();
    }

    fn field(&self) -> &NSTextField {
        self.ivars().field.get().expect("set right after init")
    }
}

/// 编辑命令对应的结束方式：`Some(true)` 提交，`Some(false)` 取消，`None` 照常编辑。
fn end_for(command: Sel) -> Option<bool> {
    if command == sel!(insertNewline:)
        || command == sel!(insertTab:)
        || command == sel!(insertBacktab:)
    {
        Some(true)
    } else if command == sel!(cancelOperation:) {
        Some(false)
    } else {
        None
    }
}

/// 正在进行的就地编辑。drop 时还没结束的话，移走输入框，**不回调**（比如 tab 被关了）。
pub struct InlineField {
    delegate: Retained<FieldDelegate>,
}

impl InlineField {
    /// 从程序这边提交（窗口失焦、切 tab、resize）：和按 Return 一样回调
    /// `InlineEdit::Commit`。已经结束了什么也不做。
    pub fn commit(&self) {
        self.delegate.end(true);
    }

    /// 从程序这边取消：回调 `InlineEdit::Cancel`。已经结束了什么也不做。
    pub fn cancel(&self) {
        self.delegate.end(false);
    }
}

impl Drop for InlineField {
    fn drop(&mut self) {
        if self.delegate.ivars().on_end.take().is_some() {
            self.delegate.dismiss();
        }
    }
}

/// 在 `ns_view` 上叠一个输入框开始就地编辑，键盘焦点给它，文字预填 `initial` 并全选。
///
/// `rect` 是自绘标题文字所在的矩形（逻辑 pt，原点在 view 左上角，y 向下）：输入框里文字的
/// 左边和这个矩形的左边对齐，垂直方向居中对齐。输入框用系统的样式，不染主题色。
///
/// 结束时在主线程上调用一次 `on_end`（见 [`InlineEdit`] 和模块文档）。view 还不在窗口里、
/// 或者不在主线程上时，当场调用 `on_end(InlineEdit::Cancel)`，返回 None。
///
/// 结束时键盘焦点还给编辑前窗口的第一响应者（另一个输入框正在编辑时，还给那个输入框）；它已经
/// 不在窗口里了、或者不肯接，就给 `ns_view`。
///
/// # Safety
///
/// `ns_view` 在调用的那一刻必须指向一个活着的 NSView（之后输入框的 delegate 会 retain 它），
/// 并且它能成为第一响应者（`acceptsFirstResponder` 为 YES，winit 的 view 就是）。
pub unsafe fn inline_text_field(
    ns_view: NonNull<c_void>,
    rect: Rect,
    font: InlineFieldFont,
    initial: &str,
    on_end: impl FnOnce(InlineEdit) + 'static,
) -> Option<InlineField> {
    let Some(mtm) = MainThreadMarker::new() else {
        on_end(InlineEdit::Cancel);
        return None;
    };
    // SAFETY: 调用方保证这是一个活着的 NSView。
    let view: &NSView = unsafe { ns_view.cast().as_ref() };
    let Some(window) = view.window() else {
        on_end(InlineEdit::Cancel);
        return None;
    };

    let field = NSTextField::initWithFrame(mtm.alloc(), NSRect::ZERO);
    field.setStringValue(&NSString::from_str(initial));
    field.setFont(Some(&NSFont::systemFontOfSize_weight(
        font.size,
        font.weight,
    )));
    if let Some(cell) = field.cell() {
        cell.setUsesSingleLineMode(true);
        cell.setScrollable(true);
        cell.setLineBreakMode(NSLineBreakMode::ByClipping);
    }
    field.setFrame(field_frame(&field, view, rect));

    let focus = focus_to_restore(&window).unwrap_or_else(|| Retained::into_super(view.retain()));
    let delegate = FieldDelegate::alloc(mtm).set_ivars(DelegateIvars {
        on_end: Cell::new(Some(Box::new(on_end))),
        field: OnceCell::new(),
        focus,
        view: view.retain(),
    });
    // SAFETY: NSObject 的 init。
    let delegate: Retained<FieldDelegate> = unsafe { msg_send![super(delegate), init] };
    let _ = delegate.ivars().field.set(field.clone());
    // SAFETY: delegate 由 InlineField 持有；输入框对 delegate 是弱引用，InlineField drop 时
    // 先把输入框移走。
    unsafe { field.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };

    view.addSubview(&field);
    // 成为第一响应者时 NSTextField 会全选文字。
    window.makeFirstResponder(Some(&field));
    Some(InlineField { delegate })
}

/// 结束编辑时要把焦点还给谁：窗口现在的第一响应者。另一个输入框正在编辑时，第一响应者是窗口
/// 共用的 field editor，就地编辑开始后它会转去编辑我们的输入框、最后跟着移走，所以记它的
/// delegate，也就是那个输入框。拿不到时返回 None。
fn focus_to_restore(window: &NSWindow) -> Option<Retained<NSResponder>> {
    let responder = window.firstResponder()?;
    match responder.downcast_ref::<NSText>() {
        Some(text) if text.isFieldEditor() => {
            // SAFETY: field editor 的 delegate 是正在用它编辑的控件，控件在窗口的视图层级里，
            // 活着。
            let delegate = unsafe { text.delegate() }?;
            let delegate: &AnyObject = delegate.as_ref();
            delegate.downcast_ref::<NSResponder>().map(|r| r.retain())
        }
        _ => Some(responder),
    }
}

/// 输入框在 view 坐标里的 frame：文字左边对齐 `rect` 的左边，文字区域和 `rect` 垂直居中对齐。
/// `rect` 相对 view 看得见的左上角，所以要加上 bounds 的原点（winit 的 view 是 0，这里不依赖）。
fn field_frame(field: &NSTextField, view: &NSView, rect: Rect) -> NSRect {
    let height = field.fittingSize().height;
    // 边框和文字之间的内边距：文字区域相对输入框左边的偏移。
    let inset = field
        .cell()
        .map(|cell| {
            cell.titleRectForBounds(NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(rect.w.max(1.0) + 100.0, height),
            ))
            .origin
            .x
        })
        .unwrap_or(0.0);
    let bounds = view.bounds();
    let top = rect.y + (rect.h - height) / 2.0;
    let y = if view.isFlipped() {
        bounds.origin.y + top
    } else {
        bounds.origin.y + bounds.size.height - top - height
    };
    NSRect::new(
        NSPoint::new(bounds.origin.x + rect.x - inset, y),
        NSSize::new(rect.w + 2.0 * inset, height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_and_tab_commit_and_escape_cancels() {
        assert_eq!(end_for(sel!(insertNewline:)), Some(true));
        assert_eq!(end_for(sel!(insertTab:)), Some(true));
        assert_eq!(end_for(sel!(insertBacktab:)), Some(true));
        assert_eq!(end_for(sel!(cancelOperation:)), Some(false));
        assert_eq!(end_for(sel!(moveLeft:)), None);
        assert_eq!(end_for(sel!(deleteBackward:)), None);
    }
}
