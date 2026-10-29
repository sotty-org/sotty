//! `include/kelp.h` 里的类型和常量在 Rust 这边的样子。只追加、不重排；布局和常量由下面的测试
//! 和头文件核对（`docs/design/macos-shell.md` §3.8）。

use std::ffi::{c_char, c_void};

pub const ABI_VERSION: u32 = 31;

/// `kelp_string_s`：字节串，不以 \0 结尾。谁分配看用在哪里（头文件里写着）。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpString {
    pub ptr: *const u8,
    pub len: usize,
}

impl KelpString {
    pub const NULL: Self = Self {
        ptr: std::ptr::null(),
        len: 0,
    };

    /// 借用 `bytes`，只在 `bytes` 活着时有效。
    pub fn borrow(bytes: &[u8]) -> Self {
        Self {
            ptr: bytes.as_ptr(),
            len: bytes.len(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KelpRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KelpSize {
    pub w: f64,
    pub h: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KelpBackground {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub opacity: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KelpBackdrop {
    pub blur: bool,
}

/// `kelp_dialog_s`：SHOW_DIALOG 的数据。`json` 借自派发时的缓冲区。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpDialog {
    pub id: u64,
    pub json: KelpString,
}

/// `kelp_popup_menu_s`：POPUP_MENU 的数据。`json` 借自派发时的缓冲区。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpPopupMenu {
    pub x: f64,
    pub y: f64,
    pub json: KelpString,
}

/// `kelp_inline_edit_s`：BEGIN_INLINE_EDIT 的数据，效果里放的是指向它的指针。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpInlineEdit {
    pub id: u64,
    pub rect: KelpRect,
    pub font_size: f32,
    pub font_weight: f32,
    pub text: KelpString,
}

/// `kelp_inline_edit_end_s`：END_INLINE_EDIT 的数据。
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KelpInlineEditEnd {
    pub id: u64,
    pub keep: bool,
}

/// `kelp_pane_drag_s`：BEGIN_PANE_DRAG 的数据，效果里放的是指向它的指针。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpPaneDrag {
    pub pane: u64,
    pub rect: KelpRect,
    pub title: KelpString,
    pub thumb: *const u8,
    pub thumb_w: u32,
    pub thumb_h: u32,
    pub thumb_stride: u32,
}

/// `kelp_tab_drag_s`：BEGIN_TAB_DRAG 的数据，效果里放的是指向它的指针。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpTabDrag {
    pub tab: u64,
    pub rect: KelpRect,
    pub title: KelpString,
    pub thumb: *const u8,
    pub thumb_w: u32,
    pub thumb_h: u32,
    pub thumb_stride: u32,
}

/// `kelp_drag_image_s`：DRAG_IMAGE 的数据，效果里放的是指向它的指针。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpDragImage {
    pub id: u64,
    pub thumb: *const u8,
    pub thumb_w: u32,
    pub thumb_h: u32,
    pub thumb_stride: u32,
    pub kind: u8,
}

/// `kelp_find_bar_s`：FIND_SHOW 的数据。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpFindBar {
    pub query: KelpString,
    pub case_sensitive: bool,
    pub focus: bool,
}

/// `kelp_find_status_s`：FIND_STATUS 的数据。
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KelpFindStatus {
    pub total: u32,
    pub current: u32,
    pub flags: u32,
}

/// `kelp_agent_notify_s`：AGENT_NOTIFY 的数据。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpAgentNotify {
    pub tab: u64,
    pub kind: u8,
    pub title: KelpString,
}

/// `kelp_term_notify_s`：TERM_NOTIFY 的数据，效果里放的是指向它的指针。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpTermNotify {
    pub tab: u64,
    pub title: KelpString,
    pub subtitle: KelpString,
    pub body: KelpString,
    pub silent: bool,
}

/// `kelp_handoff_launch_s`：HANDOFF_LAUNCH 的数据，效果里放的是指向它的指针。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpHandoffLaunch {
    pub socket: KelpString,
    pub nonce: KelpString,
}

/// `kelp_handoff_window_desc_s`：HANDOFF_WINDOWS 的一项。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpHandoffWindowDesc {
    pub index: u64,
    pub bytes: KelpString,
}

/// `kelp_handoff_windows_s`：HANDOFF_WINDOWS 的数据，效果里放的是指向它的指针。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpHandoffWindows {
    pub items: *const KelpHandoffWindowDesc,
    pub count: usize,
}

/// `kelp_handoff_window_s`：`kelp_app_handoff_send` 的一项。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpHandoffWindow {
    pub win: *mut crate::Window,
    pub bytes: *const u8,
    pub len: usize,
}

/// `kelp_effect_s` 的 `data`。读哪一项看 `tag`。
#[repr(C)]
#[derive(Clone, Copy)]
pub union EffectData {
    pub string: KelpString,
    pub size: KelpSize,
    pub appearance: u8,
    pub background: KelpBackground,
    pub backdrop: KelpBackdrop,
    pub cursor: u8,
    pub rect: KelpRect,
    pub ok: bool,
    pub dialog: KelpDialog,
    pub id: u64,
    pub popup_menu: KelpPopupMenu,
    pub inline_edit: *const KelpInlineEdit,
    pub inline_edit_end: KelpInlineEditEnd,
    pub pane_drag: *const KelpPaneDrag,
    pub agent_notify: KelpAgentNotify,
    pub tab_drag: *const KelpTabDrag,
    pub drag_image: *const KelpDragImage,
    pub find_bar: KelpFindBar,
    pub find_status: KelpFindStatus,
    pub term_notify: *const KelpTermNotify,
    pub handoff_launch: *const KelpHandoffLaunch,
    pub handoff_windows: *const KelpHandoffWindows,
}

impl EffectData {
    /// 全 0（不带数据的效果，以及填某一项之前）。
    pub fn zeroed() -> Self {
        // SAFETY: 每一项都是全 0 合法的类型（空指针、0、false）。
        unsafe { std::mem::MaybeUninit::zeroed().assume_init() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct KelpEffect {
    pub tag: u32,
    pub data: EffectData,
}

pub const EFFECT_REQUEST_FRAME: u32 = 1;
pub const EFFECT_QUIT: u32 = 2;
pub const EFFECT_ACTIVATE: u32 = 3;
pub const EFFECT_REPLY_TERMINATE: u32 = 4;
pub const EFFECT_DOCK_BADGE: u32 = 5;
pub const EFFECT_REQUEST_ATTENTION: u32 = 6;
pub const EFFECT_OPEN_TEXT_EDITOR: u32 = 7;
pub const EFFECT_OPEN_SETTINGS_WINDOW: u32 = 8;
pub const EFFECT_SET_TITLE: u32 = 9;
pub const EFFECT_TOGGLE_FULLSCREEN: u32 = 10;
pub const EFFECT_SET_MIN_SIZE: u32 = 11;
pub const EFFECT_SET_APPEARANCE: u32 = 12;
pub const EFFECT_SET_BACKGROUND: u32 = 13;
pub const EFFECT_SET_BACKDROP: u32 = 14;
pub const EFFECT_SET_CURSOR: u32 = 15;
pub const EFFECT_SET_IME_RECT: u32 = 16;
pub const EFFECT_IME_CANCEL: u32 = 17;
pub const EFFECT_SET_TOOLTIP: u32 = 18;
pub const EFFECT_TITLEBAR_PRESS: u32 = 19;
pub const EFFECT_POPUP_MENU: u32 = 20;
pub const EFFECT_SHOW_DIALOG: u32 = 21;
pub const EFFECT_DISMISS_DIALOG: u32 = 22;
pub const EFFECT_BEGIN_INLINE_EDIT: u32 = 23;
pub const EFFECT_END_INLINE_EDIT: u32 = 24;
pub const EFFECT_CLOSE_WINDOW: u32 = 25;
pub const EFFECT_TABS_CHANGED: u32 = 26;
pub const EFFECT_NEW_WINDOW: u32 = 29;
pub const EFFECT_BEGIN_PANE_DRAG: u32 = 30;
pub const EFFECT_AGENT_NOTIFY: u32 = 31;
pub const EFFECT_BEGIN_TAB_DRAG: u32 = 32;
pub const EFFECT_SETTINGS_FAILED: u32 = 33;
pub const EFFECT_DRAG_IMAGE: u32 = 34;
pub const EFFECT_FIND_SHOW: u32 = 35;
pub const EFFECT_FIND_HIDE: u32 = 36;
pub const EFFECT_FIND_STATUS: u32 = 37;
pub const EFFECT_FIND_FRAME: u32 = 38;
pub const EFFECT_RESTORABLE_CHANGED: u32 = 39;
pub const EFFECT_TERM_NOTIFY: u32 = 40;
pub const EFFECT_HANDOFF_LAUNCH: u32 = 41;
pub const EFFECT_HANDOFF_COLLECT: u32 = 42;
pub const EFFECT_HANDOFF_DONE: u32 = 43;
pub const EFFECT_QUIT_RELAUNCH: u32 = 44;
pub const EFFECT_HANDOFF_WINDOWS: u32 = 45;
pub const EFFECT_HANDOFF_COMMITTED: u32 = 46;
pub const EFFECT_HANDOFF_ABANDONED: u32 = 47;
pub const EFFECT_SHORTCUTS_CHANGED: u32 = 48;
pub const EFFECT_OPEN_REMOTE_PANEL: u32 = 49;
pub const EFFECT_REMOTE_STATE: u32 = 50;

pub const HANDOFF_LAUNCH_NOT_FOUND: u8 = 0;
pub const HANDOFF_LAUNCH_SIGNATURE: u8 = 1;
pub const HANDOFF_LAUNCH_FAILED: u8 = 2;

pub const INSTALLED_SAME: u8 = 0;
pub const INSTALLED_NEW_BUILD: u8 = 1;
pub const INSTALLED_NEW_VERSION: u8 = 2;

pub const FIND_SEARCHING: u32 = 1;
pub const FIND_CAPPED: u32 = 2;
pub const FIND_TOO_LONG: u32 = 4;
pub const FIND_STEPPED: u32 = 8;

pub const AGENT_NOTIFY_BLOCKED: u8 = 0;
pub const AGENT_NOTIFY_DONE: u8 = 1;

pub const DROP_TAB: u8 = 0;
pub const DROP_PANE: u8 = 1;
pub const DROP_ACCEPT: u32 = 1;
pub const DROP_HIDE_IMAGE: u32 = 2;

pub const TERMINATE_NOW: u8 = 0;
pub const TERMINATE_CANCEL: u8 = 1;
pub const TERMINATE_LATER: u8 = 2;

pub const RESTORE_SYSTEM: u8 = 0;
pub const RESTORE_NEVER: u8 = 1;
pub const RESTORE_ALWAYS: u8 = 2;

pub const ANSWER_CANCEL: u8 = 0;
pub const ANSWER_CONFIRM: u8 = 1;

pub const COMMAND_DONE: u8 = 0;
pub const COMMAND_CLOSE_KEY_WINDOW: u8 = 1;

pub const APPEARANCE_SYSTEM: u8 = 0;
pub const APPEARANCE_LIGHT: u8 = 1;
pub const APPEARANCE_DARK: u8 = 2;

pub const CURSOR_DEFAULT: u8 = 0;
pub const CURSOR_POINTER: u8 = 1;
pub const CURSOR_COL_RESIZE: u8 = 2;
pub const CURSOR_ROW_RESIZE: u8 = 3;
pub const CURSOR_OPEN_HAND: u8 = 4;

pub const CLIPBOARD_FILE_URLS: u8 = 1;
pub const CLIPBOARD_TEXT: u8 = 2;
pub const CLIPBOARD_PNG: u8 = 4;
pub const CLIPBOARD_TIFF: u8 = 8;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct KelpClipboardSnapshot {
    pub change_count: i64,
    pub kinds: u8,
}

/// `KELP_PANE_ACTIVE`：无障碍查询的 pane 参数，指活动 pane。pane 的编号从 0 起（`PaneId`），所以用
/// 最大值。常量表是 i64，放不下它，由 [`tests`] 里单独和头文件核对。
pub const PANE_ACTIVE: u64 = u64::MAX;

/// `KELP_A11Y_ITEM_*`：tab 条和侧栏上的元素是哪一种（`kelp_window_a11y_chrome`、
/// `kelp_window_a11y_perform`）。编号由 appcore 定，这里只是转述。
pub const A11Y_ITEM_TAB: u8 = kelp_appcore::session::A11yItem::TAB;
pub const A11Y_ITEM_GROUP: u8 = kelp_appcore::session::A11yItem::GROUP;
pub const A11Y_ITEM_NEW_TAB: u8 = kelp_appcore::session::A11yItem::NEW_TAB;
pub const A11Y_ITEM_SIDEBAR_TOGGLE: u8 = kelp_appcore::session::A11yItem::SIDEBAR_TOGGLE;
pub const A11Y_ITEM_GROUP_MENU: u8 = kelp_appcore::session::A11yItem::GROUP_MENU;
pub const A11Y_ITEM_TAKE_CONTROL: u8 = kelp_appcore::session::A11yItem::TAKE_CONTROL;
pub const A11Y_ITEM_RESTART: u8 = kelp_appcore::session::A11yItem::RESTART;
pub const A11Y_ITEM_SHARE: u8 = kelp_appcore::session::A11yItem::SHARE;
/// `kelp_a11y_action_e`（`A11yAction::from_raw` 认的值）。
pub const A11Y_PRESS: u8 = 0;
pub const A11Y_CLOSE: u8 = 1;
pub const A11Y_SHOW_MENU: u8 = 2;
pub const A11Y_SCROLL_TO_VISIBLE: u8 = 3;

/// `kelp_a11y_view_s`（`kelp_window_a11y_view`）。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpA11yView {
    pub text: KelpString,
    pub stamp: u64,
    pub cursor: u64,
    pub sel_location: u64,
    pub sel_length: u64,
}

pub const PNG_REFUSED_NONE: u8 = 0;
pub const PNG_REFUSED_TOO_LARGE: u8 = 1;
pub const PNG_REFUSED_TOO_LARGE_TO_CONVERT: u8 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct KelpPngRefused {
    pub reason: u8,
    pub bytes: u64,
}

pub type WakeupFn = unsafe extern "C" fn(app_ud: *mut c_void);
pub type EffectFn = unsafe extern "C" fn(
    app_ud: *mut c_void,
    win_ud: *mut c_void,
    effect: *const KelpEffect,
) -> bool;
pub type SnapshotFn = unsafe extern "C" fn(app_ud: *mut c_void) -> KelpClipboardSnapshot;
pub type ReadFn = unsafe extern "C" fn(app_ud: *mut c_void) -> KelpString;
pub type ReadPngFn =
    unsafe extern "C" fn(app_ud: *mut c_void, refused: *mut KelpPngRefused) -> KelpString;
pub type FreeStringFn = unsafe extern "C" fn(app_ud: *mut c_void, s: KelpString);
pub type WriteFn = unsafe extern "C" fn(app_ud: *mut c_void, text: KelpString);

/// `kelp_host_s`。每一项都必须给（[`crate::kelp_app_new`] 检查）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct KelpHost {
    pub wakeup: Option<WakeupFn>,
    pub effect: Option<EffectFn>,
    pub clipboard_snapshot: Option<SnapshotFn>,
    pub clipboard_read_text: Option<ReadFn>,
    pub clipboard_read_file_urls: Option<ReadFn>,
    pub clipboard_read_png: Option<ReadPngFn>,
    pub free_string: Option<FreeStringFn>,
    pub clipboard_write: Option<WriteFn>,
}

pub const SURFACE_NSVIEW: u32 = 1;
pub const SURFACE_CA_METAL_LAYER: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpWindowConfig {
    pub surface_kind: u32,
    pub surface: *mut c_void,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    /// `NEW_WINDOW` 的 seed，Swift 自己开的窗口是 0。
    pub seed: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct KelpTitlebar {
    pub height: f64,
    pub has_buttons: bool,
    pub fullscreen: bool,
    pub buttons: KelpRect,
}

pub const MOD_SHIFT: u32 = 1;
pub const MOD_CTRL: u32 = 2;
pub const MOD_ALT: u32 = 4;
pub const MOD_SUPER: u32 = 8;

pub const ACTION_RELEASE: u8 = 0;
pub const ACTION_PRESS: u8 = 1;
pub const ACTION_REPEAT: u8 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct KelpKey {
    pub action: u8,
    pub mods: u32,
    pub consumed_mods: u32,
    pub keycode: u16,
    pub text: *const c_char,
    pub unshifted_codepoint: u32,
    pub composing: bool,
}

pub const MOUSE_RELEASE: u8 = 0;
pub const MOUSE_PRESS: u8 = 1;

pub const SCROLL_PRECISE: u8 = 1;

#[cfg(test)]
pub(crate) mod tests {
    use std::mem::{align_of, offset_of, size_of};

    use super::*;

    const HEADER: &str = include_str!("../include/kelp.h");

    /// Rust 类型在头文件里的写法，C 编译器用 `__builtin_types_compatible_p` 和头文件核对。
    /// 函数指针由参数和返回值拼出来，所以 Rust 这边改了签名，C 那边比的也跟着变。
    pub(crate) trait CType {
        fn c() -> String;
    }

    macro_rules! c_types {
        ($($t:ty => $c:literal),* $(,)?) => {
            $(impl CType for $t {
                fn c() -> String {
                    $c.to_owned()
                }
            })*
        };
    }

    c_types! {
        () => "void",
        bool => "bool",
        u8 => "uint8_t",
        u16 => "uint16_t",
        u32 => "uint32_t",
        u64 => "uint64_t",
        i32 => "int32_t",
        i64 => "int64_t",
        f32 => "float",
        f64 => "double",
        usize => "size_t",
        *const u8 => "const uint8_t *",
        *const c_char => "const char *",
        *const *const c_char => "const char *const *",
        *mut c_void => "void *",
        *mut f64 => "double *",
        KelpString => "kelp_string_s",
        KelpRect => "kelp_rect_s",
        KelpSize => "kelp_size_s",
        KelpBackground => "kelp_background_s",
        KelpBackdrop => "kelp_backdrop_s",
        KelpDialog => "kelp_dialog_s",
        KelpPopupMenu => "kelp_popup_menu_s",
        KelpInlineEdit => "kelp_inline_edit_s",
        KelpInlineEditEnd => "kelp_inline_edit_end_s",
        *const KelpInlineEdit => "const kelp_inline_edit_s *",
        KelpPaneDrag => "kelp_pane_drag_s",
        *const KelpPaneDrag => "const kelp_pane_drag_s *",
        KelpTabDrag => "kelp_tab_drag_s",
        *const KelpTabDrag => "const kelp_tab_drag_s *",
        KelpDragImage => "kelp_drag_image_s",
        *const KelpDragImage => "const kelp_drag_image_s *",
        KelpAgentNotify => "kelp_agent_notify_s",
        KelpFindBar => "kelp_find_bar_s",
        KelpFindStatus => "kelp_find_status_s",
        KelpTermNotify => "kelp_term_notify_s",
        *const KelpTermNotify => "const kelp_term_notify_s *",
        KelpHandoffLaunch => "kelp_handoff_launch_s",
        *const KelpHandoffLaunch => "const kelp_handoff_launch_s *",
        KelpHandoffWindowDesc => "kelp_handoff_window_desc_s",
        *const KelpHandoffWindowDesc => "const kelp_handoff_window_desc_s *",
        KelpHandoffWindows => "kelp_handoff_windows_s",
        *const KelpHandoffWindows => "const kelp_handoff_windows_s *",
        KelpHandoffWindow => "kelp_handoff_window_s",
        *const KelpHandoffWindow => "const kelp_handoff_window_s *",
        *const KelpRect => "const kelp_rect_s *",
        *mut KelpString => "kelp_string_s *",
        KelpClipboardSnapshot => "kelp_clipboard_snapshot_s",
        *const KelpHost => "const kelp_host_s *",
        *const KelpEffect => "const kelp_effect_s *",
        *mut KelpPngRefused => "kelp_png_refused_s *",
        *mut KelpA11yView => "kelp_a11y_view_s *",
        *mut KelpRect => "kelp_rect_s *",
        *mut u64 => "uint64_t *",
        *mut bool => "bool *",
        *const KelpWindowConfig => "const kelp_window_config_s *",
        *const KelpTitlebar => "const kelp_titlebar_s *",
        *const KelpKey => "const kelp_key_s *",
        *mut crate::App => "kelp_app_t",
        *mut crate::Window => "kelp_window_t",
        *mut crate::DrawnSettingsPage => "kelp_settings_page_t",
    }

    /// `R (*)(A, B)`；没有参数时是 `(void)`。
    pub(crate) fn fn_type(ret: String, args: &[String]) -> String {
        let args = if args.is_empty() {
            "void".to_owned()
        } else {
            args.join(", ")
        };
        format!("{ret} (*)({args})")
    }

    macro_rules! fn_ptr_c_types {
        ($(($($a:ident),*)),*) => {
            $(impl<R: CType, $($a: CType),*> CType for Option<unsafe extern "C" fn($($a),*) -> R> {
                fn c() -> String {
                    fn_type(R::c(), &[$($a::c()),*])
                }
            })*
        };
    }

    fn_ptr_c_types!((A), (A, B), (A, B, C));

    /// `kelp_effect_s` 的 data 是匿名 union，没有类型名：只核对它的各项（[`union_members`]）。
    impl CType for EffectData {
        fn c() -> String {
            String::new()
        }
    }

    /// 一个结构体的布局：头文件里的名字、大小、对齐、每个字段的偏移和类型。
    struct Layout {
        name: &'static str,
        size: usize,
        align: usize,
        fields: Vec<(&'static str, usize, String)>,
    }

    macro_rules! layout {
        ($c:literal, $t:ty, [$($f:ident: $ft:ty),* $(,)?]) => {{
            // 字段的 Rust 类型写错时编译不过。
            $(let _: fn(&$t) -> &$ft = |s| &s.$f;)*
            Layout {
                name: $c,
                size: size_of::<$t>(),
                align: align_of::<$t>(),
                fields: vec![$((stringify!($f), offset_of!($t, $f), <$ft as CType>::c())),*],
            }
        }};
    }

    fn layouts() -> Vec<Layout> {
        vec![
            layout!("kelp_string_s", KelpString, [ptr: *const u8, len: usize]),
            layout!("kelp_rect_s", KelpRect, [x: f64, y: f64, w: f64, h: f64]),
            layout!("kelp_size_s", KelpSize, [w: f64, h: f64]),
            layout!(
                "kelp_background_s",
                KelpBackground,
                [r: u8, g: u8, b: u8, opacity: f32]
            ),
            layout!(
                "kelp_backdrop_s",
                KelpBackdrop,
                [blur: bool]
            ),
            layout!("kelp_dialog_s", KelpDialog, [id: u64, json: KelpString]),
            layout!(
                "kelp_popup_menu_s",
                KelpPopupMenu,
                [x: f64, y: f64, json: KelpString]
            ),
            layout!(
                "kelp_inline_edit_s",
                KelpInlineEdit,
                [
                    id: u64,
                    rect: KelpRect,
                    font_size: f32,
                    font_weight: f32,
                    text: KelpString,
                ]
            ),
            layout!("kelp_inline_edit_end_s", KelpInlineEditEnd, [id: u64, keep: bool]),
            layout!(
                "kelp_pane_drag_s",
                KelpPaneDrag,
                [
                    pane: u64,
                    rect: KelpRect,
                    title: KelpString,
                    thumb: *const u8,
                    thumb_w: u32,
                    thumb_h: u32,
                    thumb_stride: u32,
                ]
            ),
            layout!(
                "kelp_tab_drag_s",
                KelpTabDrag,
                [
                    tab: u64,
                    rect: KelpRect,
                    title: KelpString,
                    thumb: *const u8,
                    thumb_w: u32,
                    thumb_h: u32,
                    thumb_stride: u32,
                ]
            ),
            layout!(
                "kelp_drag_image_s",
                KelpDragImage,
                [
                    id: u64,
                    thumb: *const u8,
                    thumb_w: u32,
                    thumb_h: u32,
                    thumb_stride: u32,
                    kind: u8,
                ]
            ),
            layout!(
                "kelp_agent_notify_s",
                KelpAgentNotify,
                [tab: u64, kind: u8, title: KelpString]
            ),
            layout!(
                "kelp_find_bar_s",
                KelpFindBar,
                [query: KelpString, case_sensitive: bool, focus: bool]
            ),
            layout!(
                "kelp_find_status_s",
                KelpFindStatus,
                [total: u32, current: u32, flags: u32]
            ),
            layout!(
                "kelp_term_notify_s",
                KelpTermNotify,
                [
                    tab: u64,
                    title: KelpString,
                    subtitle: KelpString,
                    body: KelpString,
                    silent: bool,
                ]
            ),
            layout!(
                "kelp_handoff_launch_s",
                KelpHandoffLaunch,
                [socket: KelpString, nonce: KelpString]
            ),
            layout!(
                "kelp_handoff_window_desc_s",
                KelpHandoffWindowDesc,
                [index: u64, bytes: KelpString]
            ),
            layout!(
                "kelp_handoff_windows_s",
                KelpHandoffWindows,
                [items: *const KelpHandoffWindowDesc, count: usize]
            ),
            layout!(
                "kelp_handoff_window_s",
                KelpHandoffWindow,
                [win: *mut crate::Window, bytes: *const u8, len: usize]
            ),
            layout!("kelp_effect_s", KelpEffect, [tag: u32, data: EffectData]),
            layout!(
                "kelp_clipboard_snapshot_s",
                KelpClipboardSnapshot,
                [change_count: i64, kinds: u8]
            ),
            layout!("kelp_png_refused_s", KelpPngRefused, [reason: u8, bytes: u64]),
            layout!(
                "kelp_a11y_view_s",
                KelpA11yView,
                [text: KelpString, stamp: u64, cursor: u64, sel_location: u64, sel_length: u64]
            ),
            layout!(
                "kelp_host_s",
                KelpHost,
                [
                    wakeup: Option<WakeupFn>,
                    effect: Option<EffectFn>,
                    clipboard_snapshot: Option<SnapshotFn>,
                    clipboard_read_text: Option<ReadFn>,
                    clipboard_read_file_urls: Option<ReadFn>,
                    clipboard_read_png: Option<ReadPngFn>,
                    free_string: Option<FreeStringFn>,
                    clipboard_write: Option<WriteFn>,
                ]
            ),
            layout!(
                "kelp_window_config_s",
                KelpWindowConfig,
                [
                    surface_kind: u32,
                    surface: *mut c_void,
                    width: f64,
                    height: f64,
                    scale: f64,
                    seed: u64,
                ]
            ),
            layout!(
                "kelp_titlebar_s",
                KelpTitlebar,
                [height: f64, has_buttons: bool, fullscreen: bool, buttons: KelpRect]
            ),
            layout!(
                "kelp_key_s",
                KelpKey,
                [
                    action: u8,
                    mods: u32,
                    consumed_mods: u32,
                    keycode: u16,
                    text: *const c_char,
                    unshifted_codepoint: u32,
                    composing: bool,
                ]
            ),
        ]
    }

    /// `kelp_effect_s.data` 的各项：名字和类型。
    fn union_members() -> Vec<(&'static str, String)> {
        macro_rules! members {
            ($($f:ident: $ft:ty),* $(,)?) => {{
                // SAFETY: 只取地址、不读。类型写错时编译不过。
                $(let _: fn(&EffectData) -> &$ft = |d| unsafe { &d.$f };)*
                vec![$((stringify!($f), <$ft as CType>::c())),*]
            }};
        }
        members![
            string: KelpString,
            size: KelpSize,
            appearance: u8,
            background: KelpBackground,
            backdrop: KelpBackdrop,
            cursor: u8,
            rect: KelpRect,
            ok: bool,
            dialog: KelpDialog,
            id: u64,
            popup_menu: KelpPopupMenu,
            inline_edit: *const KelpInlineEdit,
            inline_edit_end: KelpInlineEditEnd,
            pane_drag: *const KelpPaneDrag,
            agent_notify: KelpAgentNotify,
            tab_drag: *const KelpTabDrag,
            drag_image: *const KelpDragImage,
            find_bar: KelpFindBar,
            find_status: KelpFindStatus,
            term_notify: *const KelpTermNotify,
            handoff_launch: *const KelpHandoffLaunch,
            handoff_windows: *const KelpHandoffWindows,
        ]
    }

    /// 用 cc 对 `src`（会先 include 头文件）做语法检查，里面的 `_Static_assert` 不成立时失败。
    /// macOS 上有 Xcode 或 Command Line Tools。
    #[cfg(target_os = "macos")]
    pub(crate) fn check_with_cc(asserts: &str) {
        let src = format!("#include <stddef.h>\n#include \"kelp.h\"\n{asserts}");
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("check.c");
        std::fs::write(&file, src).unwrap();
        let include = concat!(env!("CARGO_MANIFEST_DIR"), "/include");
        let out = std::process::Command::new("cc")
            .args([
                "-std=c11",
                "-Wall",
                "-Werror",
                "-fsyntax-only",
                "-I",
                include,
            ])
            .arg(&file)
            .output()
            .expect("run cc");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// `_Static_assert` 一条：`expr` 成立。
    pub(crate) fn static_assert(expr: &str, what: &str) -> String {
        format!("_Static_assert({expr}, \"{what}\");\n")
    }

    /// 两个类型相容（`__builtin_types_compatible_p`，clang 和 gcc 都有）。
    pub(crate) fn same_type(a: &str, b: &str) -> String {
        format!("__builtin_types_compatible_p({a}, {b})")
    }

    /// 头文件里的常量（枚举值和 #define），名字去掉 `KELP_` 以外和 Rust 一一对应。
    fn constants() -> Vec<(&'static str, i64)> {
        let c = |name, v: u32| (name, i64::from(v));
        let b = |name, v: u8| (name, i64::from(v));
        vec![
            c("KELP_ABI_VERSION", ABI_VERSION),
            c("KELP_EFFECT_REQUEST_FRAME", EFFECT_REQUEST_FRAME),
            c("KELP_EFFECT_QUIT", EFFECT_QUIT),
            c("KELP_EFFECT_ACTIVATE", EFFECT_ACTIVATE),
            c("KELP_EFFECT_REPLY_TERMINATE", EFFECT_REPLY_TERMINATE),
            c("KELP_EFFECT_DOCK_BADGE", EFFECT_DOCK_BADGE),
            c("KELP_EFFECT_REQUEST_ATTENTION", EFFECT_REQUEST_ATTENTION),
            c("KELP_EFFECT_OPEN_TEXT_EDITOR", EFFECT_OPEN_TEXT_EDITOR),
            c(
                "KELP_EFFECT_OPEN_SETTINGS_WINDOW",
                EFFECT_OPEN_SETTINGS_WINDOW,
            ),
            c("KELP_EFFECT_SET_TITLE", EFFECT_SET_TITLE),
            c("KELP_EFFECT_TOGGLE_FULLSCREEN", EFFECT_TOGGLE_FULLSCREEN),
            c("KELP_EFFECT_SET_MIN_SIZE", EFFECT_SET_MIN_SIZE),
            c("KELP_EFFECT_SET_APPEARANCE", EFFECT_SET_APPEARANCE),
            c("KELP_EFFECT_SET_BACKGROUND", EFFECT_SET_BACKGROUND),
            c("KELP_EFFECT_SET_BACKDROP", EFFECT_SET_BACKDROP),
            c("KELP_EFFECT_SET_CURSOR", EFFECT_SET_CURSOR),
            c("KELP_EFFECT_SET_IME_RECT", EFFECT_SET_IME_RECT),
            c("KELP_EFFECT_IME_CANCEL", EFFECT_IME_CANCEL),
            c("KELP_EFFECT_SET_TOOLTIP", EFFECT_SET_TOOLTIP),
            c("KELP_EFFECT_TITLEBAR_PRESS", EFFECT_TITLEBAR_PRESS),
            c("KELP_EFFECT_POPUP_MENU", EFFECT_POPUP_MENU),
            c("KELP_EFFECT_SHOW_DIALOG", EFFECT_SHOW_DIALOG),
            c("KELP_EFFECT_DISMISS_DIALOG", EFFECT_DISMISS_DIALOG),
            c("KELP_EFFECT_BEGIN_INLINE_EDIT", EFFECT_BEGIN_INLINE_EDIT),
            c("KELP_EFFECT_END_INLINE_EDIT", EFFECT_END_INLINE_EDIT),
            c("KELP_EFFECT_CLOSE_WINDOW", EFFECT_CLOSE_WINDOW),
            c("KELP_EFFECT_TABS_CHANGED", EFFECT_TABS_CHANGED),
            c("KELP_EFFECT_NEW_WINDOW", EFFECT_NEW_WINDOW),
            c("KELP_EFFECT_BEGIN_PANE_DRAG", EFFECT_BEGIN_PANE_DRAG),
            c("KELP_EFFECT_AGENT_NOTIFY", EFFECT_AGENT_NOTIFY),
            c("KELP_EFFECT_BEGIN_TAB_DRAG", EFFECT_BEGIN_TAB_DRAG),
            c("KELP_EFFECT_SETTINGS_FAILED", EFFECT_SETTINGS_FAILED),
            c("KELP_EFFECT_DRAG_IMAGE", EFFECT_DRAG_IMAGE),
            c("KELP_EFFECT_FIND_SHOW", EFFECT_FIND_SHOW),
            c("KELP_EFFECT_FIND_HIDE", EFFECT_FIND_HIDE),
            c("KELP_EFFECT_FIND_STATUS", EFFECT_FIND_STATUS),
            c("KELP_EFFECT_FIND_FRAME", EFFECT_FIND_FRAME),
            c("KELP_EFFECT_RESTORABLE_CHANGED", EFFECT_RESTORABLE_CHANGED),
            c("KELP_EFFECT_TERM_NOTIFY", EFFECT_TERM_NOTIFY),
            c("KELP_EFFECT_HANDOFF_LAUNCH", EFFECT_HANDOFF_LAUNCH),
            c("KELP_EFFECT_HANDOFF_COLLECT", EFFECT_HANDOFF_COLLECT),
            c("KELP_EFFECT_HANDOFF_DONE", EFFECT_HANDOFF_DONE),
            c("KELP_EFFECT_QUIT_RELAUNCH", EFFECT_QUIT_RELAUNCH),
            c("KELP_EFFECT_HANDOFF_WINDOWS", EFFECT_HANDOFF_WINDOWS),
            c("KELP_EFFECT_HANDOFF_COMMITTED", EFFECT_HANDOFF_COMMITTED),
            c("KELP_EFFECT_HANDOFF_ABANDONED", EFFECT_HANDOFF_ABANDONED),
            c("KELP_EFFECT_SHORTCUTS_CHANGED", EFFECT_SHORTCUTS_CHANGED),
            c("KELP_EFFECT_OPEN_REMOTE_PANEL", EFFECT_OPEN_REMOTE_PANEL),
            c("KELP_EFFECT_REMOTE_STATE", EFFECT_REMOTE_STATE),
            b("KELP_HANDOFF_LAUNCH_NOT_FOUND", HANDOFF_LAUNCH_NOT_FOUND),
            b("KELP_HANDOFF_LAUNCH_SIGNATURE", HANDOFF_LAUNCH_SIGNATURE),
            b("KELP_HANDOFF_LAUNCH_FAILED", HANDOFF_LAUNCH_FAILED),
            b("KELP_INSTALLED_SAME", INSTALLED_SAME),
            b("KELP_INSTALLED_NEW_BUILD", INSTALLED_NEW_BUILD),
            b("KELP_INSTALLED_NEW_VERSION", INSTALLED_NEW_VERSION),
            c("KELP_FIND_SEARCHING", FIND_SEARCHING),
            c("KELP_FIND_CAPPED", FIND_CAPPED),
            c("KELP_FIND_TOO_LONG", FIND_TOO_LONG),
            c("KELP_FIND_STEPPED", FIND_STEPPED),
            b("KELP_AGENT_NOTIFY_BLOCKED", AGENT_NOTIFY_BLOCKED),
            b("KELP_AGENT_NOTIFY_DONE", AGENT_NOTIFY_DONE),
            b("KELP_DROP_TAB", DROP_TAB),
            b("KELP_DROP_PANE", DROP_PANE),
            c("KELP_DROP_ACCEPT", DROP_ACCEPT),
            c("KELP_DROP_HIDE_IMAGE", DROP_HIDE_IMAGE),
            b("KELP_TERMINATE_NOW", TERMINATE_NOW),
            b("KELP_TERMINATE_CANCEL", TERMINATE_CANCEL),
            b("KELP_TERMINATE_LATER", TERMINATE_LATER),
            b("KELP_RESTORE_SYSTEM", RESTORE_SYSTEM),
            b("KELP_RESTORE_NEVER", RESTORE_NEVER),
            b("KELP_RESTORE_ALWAYS", RESTORE_ALWAYS),
            b("KELP_ANSWER_CANCEL", ANSWER_CANCEL),
            b("KELP_ANSWER_CONFIRM", ANSWER_CONFIRM),
            b("KELP_COMMAND_DONE", COMMAND_DONE),
            b("KELP_COMMAND_CLOSE_KEY_WINDOW", COMMAND_CLOSE_KEY_WINDOW),
            b("KELP_APPEARANCE_SYSTEM", APPEARANCE_SYSTEM),
            b("KELP_APPEARANCE_LIGHT", APPEARANCE_LIGHT),
            b("KELP_APPEARANCE_DARK", APPEARANCE_DARK),
            b("KELP_CURSOR_DEFAULT", CURSOR_DEFAULT),
            b("KELP_CURSOR_POINTER", CURSOR_POINTER),
            b("KELP_CURSOR_COL_RESIZE", CURSOR_COL_RESIZE),
            b("KELP_CURSOR_ROW_RESIZE", CURSOR_ROW_RESIZE),
            b("KELP_CURSOR_OPEN_HAND", CURSOR_OPEN_HAND),
            b("KELP_CLIPBOARD_FILE_URLS", CLIPBOARD_FILE_URLS),
            b("KELP_CLIPBOARD_TEXT", CLIPBOARD_TEXT),
            b("KELP_CLIPBOARD_PNG", CLIPBOARD_PNG),
            b("KELP_CLIPBOARD_TIFF", CLIPBOARD_TIFF),
            b("KELP_A11Y_ITEM_TAB", A11Y_ITEM_TAB),
            b("KELP_A11Y_ITEM_GROUP", A11Y_ITEM_GROUP),
            b("KELP_A11Y_ITEM_NEW_TAB", A11Y_ITEM_NEW_TAB),
            b("KELP_A11Y_ITEM_SIDEBAR_TOGGLE", A11Y_ITEM_SIDEBAR_TOGGLE),
            b("KELP_A11Y_ITEM_GROUP_MENU", A11Y_ITEM_GROUP_MENU),
            b("KELP_A11Y_ITEM_RESTART", A11Y_ITEM_RESTART),
            b("KELP_A11Y_ITEM_TAKE_CONTROL", A11Y_ITEM_TAKE_CONTROL),
            b("KELP_A11Y_ITEM_SHARE", A11Y_ITEM_SHARE),
            b("KELP_A11Y_PRESS", A11Y_PRESS),
            b("KELP_A11Y_CLOSE", A11Y_CLOSE),
            b("KELP_A11Y_SHOW_MENU", A11Y_SHOW_MENU),
            b("KELP_A11Y_SCROLL_TO_VISIBLE", A11Y_SCROLL_TO_VISIBLE),
            b("KELP_PNG_REFUSED_NONE", PNG_REFUSED_NONE),
            b("KELP_PNG_REFUSED_TOO_LARGE", PNG_REFUSED_TOO_LARGE),
            b(
                "KELP_PNG_REFUSED_TOO_LARGE_TO_CONVERT",
                PNG_REFUSED_TOO_LARGE_TO_CONVERT,
            ),
            c("KELP_SURFACE_NSVIEW", SURFACE_NSVIEW),
            c("KELP_SURFACE_CA_METAL_LAYER", SURFACE_CA_METAL_LAYER),
            c("KELP_MOD_SHIFT", MOD_SHIFT),
            c("KELP_MOD_CTRL", MOD_CTRL),
            c("KELP_MOD_ALT", MOD_ALT),
            c("KELP_MOD_SUPER", MOD_SUPER),
            b("KELP_ACTION_RELEASE", ACTION_RELEASE),
            b("KELP_ACTION_PRESS", ACTION_PRESS),
            b("KELP_ACTION_REPEAT", ACTION_REPEAT),
            b("KELP_MOUSE_RELEASE", MOUSE_RELEASE),
            b("KELP_MOUSE_PRESS", MOUSE_PRESS),
            b("KELP_SCROLL_PRECISE", SCROLL_PRECISE),
        ]
    }

    /// 头文件里布局注释的写法：`kelp_effect_s: size 40, align 8; tag 0, data 8`。
    fn comment_of(l: &Layout) -> String {
        let fields: Vec<String> = l
            .fields
            .iter()
            .map(|(f, o, _)| format!("{f} {o}"))
            .collect();
        format!(
            "{}: size {}, align {}; {}",
            l.name,
            l.size,
            l.align,
            fields.join(", ")
        )
    }

    /// 头文件里所有注释，折行的接起来、空白压成一个空格。
    fn header_comments() -> Vec<String> {
        HEADER
            .split("/*")
            .skip(1)
            .filter_map(|rest| rest.split_once("*/").map(|(c, _)| c))
            .map(|c| {
                c.lines()
                    .map(|line| line.trim().trim_start_matches('*').trim())
                    .collect::<Vec<_>>()
                    .join(" ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    /// `KELP_X = 1,` 和 `#define KELP_X 1`。
    fn header_constants() -> Vec<(String, i64)> {
        let mut out = Vec::new();
        for line in HEADER.lines() {
            let line = line.trim();
            let (name, value) = if let Some(rest) = line.strip_prefix("#define ") {
                let mut parts = rest.split_whitespace();
                match (parts.next(), parts.next()) {
                    (Some(n), Some(v)) => (n, v),
                    _ => continue,
                }
            } else if let Some((n, v)) = line.split_once(" = ") {
                (n, v.split([',', ' ']).next().unwrap_or(""))
            } else {
                continue;
            };
            if name.starts_with("KELP_")
                && let Ok(v) = value.parse()
            {
                out.push((name.to_owned(), v));
            }
        }
        out
    }

    #[test]
    fn struct_layouts_match_the_header_comments() {
        let comments = header_comments();
        for l in layouts() {
            let want = comment_of(&l);
            assert!(
                comments.contains(&want),
                "include/kelp.h has no comment `{want}`"
            );
        }
        // 反过来：头文件里每条布局注释都有 Rust 的结构体对应。
        let names: Vec<_> = layouts()
            .iter()
            .map(|l| format!("{}: size", l.name))
            .collect();
        for c in comments.iter().filter(|c| c.contains(": size ")) {
            assert!(
                names.iter().any(|n| c.starts_with(n.as_str())),
                "no Rust struct for `{c}`"
            );
        }
    }

    #[test]
    fn constants_match_the_header() {
        let mut header = header_constants();
        let mut rust: Vec<(String, i64)> = constants()
            .into_iter()
            .map(|(n, v)| (n.to_owned(), v))
            .collect();
        header.sort();
        rust.sort();
        assert_eq!(header, rust);
    }

    /// 布局注释只说明 Rust 和注释一致；再让 C 编译器按头文件本身核对一遍：大小、对齐、偏移、
    /// 字段类型、union 各项的类型、常量。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_c_compiler_agrees_with_the_layouts_and_constants() {
        let mut src = String::new();
        for l in layouts() {
            let t = l.name;
            src += &static_assert(
                &format!("sizeof({t}) == {} && _Alignof({t}) == {}", l.size, l.align),
                t,
            );
            for (f, o, ty) in &l.fields {
                src += &static_assert(&format!("offsetof({t}, {f}) == {o}"), &format!("{t}.{f}"));
                if !ty.is_empty() {
                    let field = format!("__typeof__((({t} *)0)->{f})");
                    src += &static_assert(&same_type(&field, ty), &format!("{t}.{f}: {ty}"));
                }
            }
        }
        for (f, ty) in union_members() {
            let member = format!("__typeof__(((kelp_effect_s *)0)->data.{f})");
            src += &static_assert(&same_type(&member, &ty), &format!("data.{f}: {ty}"));
        }
        for (name, v) in constants() {
            src += &static_assert(&format!("{name} == {v}"), name);
        }
        // 常量表放不下的 u64。
        src += &static_assert(
            &format!("KELP_PANE_ACTIVE == {PANE_ACTIVE}ULL"),
            "KELP_PANE_ACTIVE",
        );
        check_with_cc(&src);
    }
}
