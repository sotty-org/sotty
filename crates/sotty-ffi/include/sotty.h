/*
 * Sotty 的 C ABI：Swift 外壳（macOS）调 Rust 的 sotty-appcore。设计见
 * docs/design/macos-shell.md §3。手写，不用生成器（§3.8）。
 *
 * 规则（详见 §3.2、§3.3、§3.7）：
 * - 除 sotty_abi_version 外，所有 sotty_* 都只能在主线程调。不在主线程时 debug 构建 panic，
 *   release 构建打日志后返回失败值。
 * - 回调：host.wakeup 可能在任意线程；clipboard_read_png 和 free_string 也可能在任意线程；
 *   其余都在主线程，在某个 sotty_* 调用里触发。
 * - 效果（host.effect）在 sotty_* 调用末尾派发，这时可以同步调回 sotty_*。调回产生的效果排在
 *   队尾，由同一次派发接着取完，不会嵌套派发。
 * - 同步回调（clipboard_*）在 Rust 借用内部状态期间调用：里面不能调回 sotty_*，也不能转
 *   run loop。debug 构建检测到就 panic。只往队列里发消息的几个例外，任何回调里都可以调：
 *   sotty_dialog_result、sotty_sheet_ended、sotty_app_command、sotty_window_command、
 *   sotty_app_context_command、sotty_inline_edit_ended、sotty_app_settings_failed、
 *   sotty_app_handoff_launched、sotty_app_handoff_launch_failed、sotty_app_set_installed_version，
 *   sotty_app_set_network，以及 sotty_string_free。
 * - 句柄：只往队列里发消息的函数传 app（sotty_app_t）和 id，作用在某个窗口上的同步调用才传
 *   window（sotty_window_t）。例外是 sotty_window_command：菜单命令是在窗口还活着时同步发出的，
 *   它只取窗口的 id 放进消息。这样窗口释放以后迟到的回报（sheet 的完成回调等）不会用到已经
 *   释放的窗口句柄；id 对应的窗口已经不在时 Rust 丢掉，记 debug（这是预期的路径）。
 * - 传进来的指针（字符串、结构体）只在这次调用期间有效，Rust 要用会自己拷贝。效果里的指针只在
 *   这次 effect 回调期间有效。
 * - 枚举值和结构体只追加、不重排。改了 ABI 就加 SOTTY_ABI_VERSION。
 * - 结构体的布局注释由 Rust 测试核对（crates/sotty-ffi/src/abi.rs），按 64 位平台写。
 *
 * ABI 19 破了"只追加"：原生 tab 栏和侧栏删了（2026-10-24 用户定，tab 条和侧栏回到 Rust 自绘），
 * 只给它们用的接口一起删掉：效果 TAB_LAYOUT_CHANGED（27）、BEGIN_TAB_RENAME（28），
 * sotty_tab_layout_s、sotty_tab_position_e、sotty_chrome_e、sotty_window_config_s 的 chrome、
 * sotty_menu_anchor_e 和 sotty_popup_menu_s 的 anchor，sotty_tab_new、sotty_tab_close、sotty_tab_move、
 * sotty_tab_rename、sotty_tab_context_menu、sotty_tab_bar_context_menu、sotty_window_sidebar_changed。
 * 玻璃侧栏（配置的 window.sidebar_glass，2026-10-25 用户定删）也删了：sotty_backdrop_s 的
 * has_glass 和 glass。sotty_window_config_s、sotty_popup_menu_s、sotty_backdrop_s 的布局因此变了，
 * sotty_effect_s 也从 48 字节变成 40。可以这样删，是因为 Swift 外壳和
 * libsotty_ffi.a 一起构建、一起发布，启动时要求两边的 SOTTY_ABI_VERSION 相等（AppDelegate），
 * 没有要兼容的旧宿主；宿主和 Rust 必须一起升级。删掉的效果号 27、28 空着，不再分给别的效果；
 * 留下的值都没变。
 *
 * ABI 20 也没守"只追加"（拖放的阶段 B1，同样的理由）：sotty_tab_move_to_window、
 * sotty_pane_move_to_tab 删了，松手改由 sotty_window_drop_perform 按落点决定；sotty_window_drop_hover
 * 的返回值从格子号改成 SOTTY_DROP_ACCEPT 等标志位；sotty_pane_drag_s、sotty_tab_drag_s 在末尾加了缩略图
 * （size 56 变成 80）；BEGIN_PANE_DRAG 从"在抓手上按下"改成"拖出窗口"才发；加了效果 DRAG_IMAGE（34）和
 * sotty_drag_image_s。
 *
 * ABI 21（阶段 B1c）只改了行为，布局都没变：BEGIN_PANE_DRAG 改成在抓手上按下、拖过 4 pt 就发，
 * 窗口里重排 pane 也走系统的拖动会话；pane 的会话松在不收的地方时图像不滑回去，和 tab 一样。
 *
 * ABI 22（侧栏分组）：菜单栏和 POPUP_MENU 的 JSON 加了 submenu 项，POPUP_MENU 的 command 项
 * 加了 checked；sotty_app_validate_command、sotty_window_validate_command 在 title 后面加了出参
 * bool *checked。结构体布局都没变。
 *
 * ABI 23 加了查找（S1）：效果 FIND_SHOW（35）、FIND_HIDE（36）、FIND_STATUS（37）、FIND_FRAME（38），
 * sotty_find_bar_s、sotty_find_status_s、SOTTY_FIND_* 标志位，sotty_window_find_query、find_step、
 * find_close、find_bar_rect。只追加。
 *
 * ABI 24 加了会话恢复（S2）：效果 RESTORABLE_CHANGED（39），sotty_restore_e、
 * sotty_app_restore_mode、sotty_window_restorable_state、sotty_window_restore。只追加。
 *
 * ABI 25（tab 拖出改成边拉边变成小窗）只改了行为，布局都没变：BEGIN_TAB_DRAG 的阈值从 24 pt 改成
 * 48 pt；sotty_tab_drag_s 的 rect 从"原位的 tab 挪过指针走的距离"改成"这一刻 Rust 画着的矩形"，
 * 拖出时它已经是拖动图像的大小，Swift 按它摆图，不再自己定图像的大小和位置；DRAG_IMAGE 到了以后
 * 图像的大小换成缩略图的大小。
 *
 * ABI 27 加了终端通知：效果 TERM_NOTIFY（40）、sotty_term_notify_s，union 加了指针成员
 * term_notify。只追加。
 *
 * ABI 28 加了升级交接和角落的重启按钮（docs/design/upgrade-handoff.md）：效果 HANDOFF_LAUNCH（41）到
 * HANDOFF_ABANDONED（47）和 QUIT_RELAUNCH（44），sotty_handoff_launch_s、sotty_handoff_window_s、
 * sotty_handoff_window_desc_s、sotty_handoff_windows_s，union 加了指针成员 handoff_launch、
 * handoff_windows，sotty_handoff_launch_error_e、sotty_installed_e，8 个函数（"升级交接"一节），
 * 菜单 JSON 的 restart 键、argv_json 的 handoff 键，SOTTY_A11Y_ITEM_RESTART 和 a11y chrome 的 help 键。
 * 只追加。
 * 交接 2026-10-27 起暂停（交接设计 §12），这些还是存根，各自的注释里写着存根时的行为：Rust 不发
 * 41–43 和 45–47，不认 argv_json 的 handoff 键。已经是真的：QUIT_RELAUNCH（44）、菜单的 restart 键、
 * sotty_app_set_installed_version、SOTTY_A11Y_ITEM_RESTART。重启现在是普通重启：问过以后退出再打开，
 * shell 不保留。
 *
 * ABI 29 加了可配置的快捷键（docs/design/shortcuts-runtime.md）：效果 SHORTCUTS_CHANGED（48），
 * sotty_window_perform_key_equivalent，菜单 JSON 的 native_edit_commands 键，restart 项可以带快捷键。
 * 只追加。
 *
 * ABI 30 加了共享给 iPhone：远程控制的收回按钮 SOTTY_A11Y_ITEM_TAKE_CONTROL（6）；扫码配对
 * （docs/design/remote-qr-pairing.md）的效果 OPEN_REMOTE_PANEL（49）、REMOTE_STATE（50），
 * SOTTY_A11Y_ITEM_SHARE（7），sotty_remote_open、sotty_remote_event、sotty_remote_close、
 * sotty_app_set_network，argv_json 的 remote_store 键，应用菜单多一项 "Share to iPhone…"（菜单 JSON
 * 的格式不变，app_items 里可以有 separator）。只追加。
 *
 * ABI 32 加了检查更新（交接设计 §2.5.6）：SOTTY_INSTALLED_DOWNLOADED（3）。只追加。
 */

#ifndef SOTTY_H
#define SOTTY_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SOTTY_ABI_VERSION 32

/* ---- 句柄 ---------------------------------------------------------------------------- */

typedef struct sotty_app_s *sotty_app_t;       /* 一个进程一个 */
typedef struct sotty_window_s *sotty_window_t; /* 一个窗口（NSView + surface）一个 */

/* ---- 字符串 -------------------------------------------------------------------------- */

/*
 * 字节串，不以 \0 结尾。谁分配、谁释放看用在哪里：
 * - 效果里的、clipboard_write 收到的：借用，只在这次回调期间有效；
 * - host 的 clipboard_read_* 返回的：Swift 用 malloc 分配，Rust 用完调 host.free_string；
 *   没有内容一律返回 {NULL, 0}；
 * - sotty_* 返回的（sotty_app_menu_spec、sotty_window_selection_text、sotty_window_visible_text、
 *   sotty_a11y_view_s 的 text、sotty_window_a11y_chrome 的 *out、sotty_window_restorable_state、
 *   sotty_config_open、sotty_config_event）：Rust 分配，Swift 用完一定要调 sotty_string_free，不能
 *   用 free() 或 host.free_string。反过来，clipboard_read_* 返回给 Rust 的（Swift 分配）也不能
 *   交给 sotty_string_free。
 * - 拿错释放函数：debug 构建查两种，sotty_string_free 收到的不是 Rust 分配、还没释放的（Swift
 *   分配的、释放过的、len 改过的），以及 clipboard_read_* 交回了 Rust 的字符串；查到时 panic，
 *   在 extern "C" 里变成进程中止（先打印原因）。Swift 拿 Rust 的字符串去 free() 的错 Rust 查
 *   不到。release 构建都不查。拿错了是未定义行为：Rust 的全局分配器（sotty-alloc）把 2 MiB 以上
 *   的块直接 mmap，交给 free() 会崩；小块底层仍是 malloc，拿错了不一定当场崩。反方向更隐蔽：把
 *   malloc 分配的 2 MiB 以上的块交给 sotty_string_free（release 构建），sotty-alloc 会把它当成
 *   自己的映射 munmap 掉，悄悄拆掉 malloc 的页，进程不崩，之后 malloc 再用到那些页时才出错
 *   【实测，ac7 复查 sotty-alloc 时；"之后才出错"是推断】。
 */
/* sotty_string_s: size 16, align 8; ptr 0, len 8 */
typedef struct {
    const uint8_t *ptr;
    size_t len;
} sotty_string_s;

/* 矩形，点，原点在 view 左上角，y 向下。 */
/* sotty_rect_s: size 32, align 8; x 0, y 8, w 16, h 24 */
typedef struct {
    double x;
    double y;
    double w;
    double h;
} sotty_rect_s;

/* ---- 效果 ---------------------------------------------------------------------------- */

/*
 * 效果的种类。整个 app 的效果 win_ud 是 NULL，窗口上的效果带那个窗口的 win_ud（§3.6）。
 * 标了"预留"的第 1 阶段 Rust 不发，数据格式到时候再定。
 */
typedef enum {
    /* 窗口：内容脏了，要画一帧。Swift 恢复 display link，在下一个 vsync 的回调里调
     * sotty_window_frame（关掉 display link 时是下一轮 run loop）。一轮里请求多少次都只发一次。
     * display link 正在跑时也可能收到（派发效果时嵌套的调用又要了帧），当成"确保在跑"，
     * 不要因此在同一个 vsync 里多画一帧。 */
    SOTTY_EFFECT_REQUEST_FRAME = 1,
    /* app：退出（已经问过了）。Swift 在下一轮 run loop 调 NSApp.terminate（sotty_app_free 不能在
     * 派发中调）：sotty_app_should_terminate 这时返回 NOW，不会再问一次；
     * applicationWillTerminate 里先 sotty_window_free 全部窗口，再 sotty_app_free。
     * 只剩一个窗口时，关掉它（最后一个 tab 退出、红灯）发的是它，不是 CLOSE_WINDOW。 */
    SOTTY_EFFECT_QUIT = 2,
    /* app：把 app 带到前面（系统发起的退出要确认时）。 */
    SOTTY_EFFECT_ACTIVATE = 3,
    /* app：答复 sotty_app_should_terminate 返回过的 LATER。data.ok（bool）：true 退出，false 不退。
     * Swift 照着调 NSApp.reply(toApplicationShouldTerminate: ok)。 */
    SOTTY_EFFECT_REPLY_TERMINATE = 4,
    /* app：Dock 角标。data.string，ptr 为 NULL 时去掉角标。 */
    SOTTY_EFFECT_DOCK_BADGE = 5,
    /* app：让 Dock 图标跳一下。 */
    SOTTY_EFFECT_REQUEST_ATTENTION = 6,
    /* app：用文本编辑器打开文件。data.string 是路径的字节（不一定是 UTF-8）。 */
    SOTTY_EFFECT_OPEN_TEXT_EDITOR = 7,
    /* app：打开设置窗口。 */
    SOTTY_EFFECT_OPEN_SETTINGS_WINDOW = 8,
    /* 窗口：标题。data.string，UTF-8。 */
    SOTTY_EFFECT_SET_TITLE = 9,
    /* 窗口：切换原生全屏。 */
    SOTTY_EFFECT_TOGGLE_FULLSCREEN = 10,
    /* 窗口：最小内容尺寸，点。data.size。只在变化时发。 */
    SOTTY_EFFECT_SET_MIN_SIZE = 11,
    /* 窗口：外观。data.appearance（SOTTY_APPEARANCE_*）。 */
    SOTTY_EFFECT_SET_APPEARANCE = 12,
    /* 窗口：背景色和不透明度。data.background。opacity 为 1 时窗口 opaque；小于 1 时设成
     * 非 opaque，背景几乎全透明。 */
    SOTTY_EFFECT_SET_BACKGROUND = 13,
    /* 窗口：Metal 层下面的模糊。data.backdrop。只在变化时发。 */
    SOTTY_EFFECT_SET_BACKDROP = 14,
    /* 窗口：指针形状。data.cursor（SOTTY_CURSOR_*）。 */
    SOTTY_EFFECT_SET_CURSOR = 15,
    /* 窗口：输入法候选窗对准的矩形。data.rect，逻辑 pt，相对 view 左上角。只在变化时发。
     * 有预编辑时是插入点所在的格子，没有时是终端光标所在的格子；每帧画完后才算。Swift 记下
     * 最近一次，在 firstRectForCharacterRange 里换成屏幕坐标返回。所以 setMarkedText 之后
     * 马上来的 firstRect 拿到的是上一帧的位置：第一次输入时是光标格子，也就是预编辑开始的
     * 地方；下一帧才跟到插入点。 */
    SOTTY_EFFECT_SET_IME_RECT = 16,
    /* 窗口：取消组字（切走 tab、关掉 pane 时）。Rust 已经清掉了预编辑，Swift 调
     * inputContext.discardMarkedText、清掉自己存的 marked text，不用再调
     * sotty_window_ime_preedit。之后输入法再给的预编辑和提交是被取消的那次组字的，交给 Rust
     * 会落进切换后的 tab，两层挡住：
     * - Swift：discardMarkedText 期间输入法同步回调的 setMarkedText 和 insertText 都忽略（用一个
     *   标志包住这次调用）。
     * - Rust：派发这个效果之前就关上这个窗口的 sotty_window_ime_preedit 和
     *   sotty_window_ime_commit，丢掉（第三方输入法可能在 discard 之后异步再调 insertText），
     *   到下面的恢复点再开：sotty_window_key_began（keyDown；flagsChanged 只在 fn 按下时）、
     *   sotty_window_set_focus(true)、sotty_window_mouse_button 的按下。恢复时丢过的话记一条
     *   debug，只记次数。别的修饰键不算恢复点：IME_CANCEL 多半来自 ⌘T、⌘{、⌘}，松开 ⌘ 就
     *   解除的话只挡得住按着 ⌘ 的那一会儿；按 Shift 让输入法上屏的残留字母也是被取消的那次
     *   组字的，同样要挡。新的组字总是从 keyDown 开始。
     * 代价：不经过这些恢复点的插入，在取消之后的第一次会被丢掉。【推断，没测】
     * - 字符检视器：面板不会成为 key window，点 emoji 也不让 view 收到鼠标按下，所以"组字时
     *   切 tab、接着不打字直接用字符检视器"会丢这一次。
     * - 听写的快捷键改成"按两下 Control"或"按两下 Command"时不经过 fn，"组字时切 tab、接着
     *   不打字直接这样听写"的第一次提交同样会丢。
     * Swift 漏调 sotty_window_key_began 的话，取消组字以后输入法的输入一直被丢，直到窗口重新拿
     * 到焦点或者鼠标按下。
     * winit 前端的 ime_suppressed 不一样：它从取消一直挡到 winit 发 Ime::Disabled。 */
    SOTTY_EFFECT_IME_CANCEL = 17,
    /* 窗口：view 上的 tooltip。data.string，ptr 为 NULL 时去掉。只在变化时发。可能带 agent 给的
     * 说明（见 TABS_CHANGED 的 detail），不要写进日志。 */
    SOTTY_EFFECT_SET_TOOLTIP = 18,
    /* 窗口：在标题栏的拖动区按下了。要在这次 mouseDown 的处理里同步做
     * （performWindowDragWithEvent: 或按系统设置缩放）。 */
    SOTTY_EFFECT_TITLEBAR_PRESS = 19,
    /* 窗口：弹右键菜单。data.popup_menu：位置和项（见 sotty_popup_menu_s）。不要在效果回调里
     * 同步弹：popUp 会转嵌套的 run loop，期间 tick 产生的效果（包括 REQUEST_FRAME）要等它返回
     * 才派发，终端停止刷新。数据（json）只在这次回调期间有效：先拷下来，在这次 sotty_* 调用返回
     * 后弹（RunLoop.main.perform 或 DispatchQueue.main.async）。选中了调
     * sotty_app_context_command，没选不用回报。菜单关掉后按指针的当前位置补一次
     * sotty_window_mouse_move（跟踪期间 view 收不到移动，链接下划线和指针形状要更新）；不用补
     * 右键的 mouse_up：弹菜单的那次按下 Rust 没有开始任何手势。 */
    SOTTY_EFFECT_POPUP_MENU = 20,
    /* 窗口：挂一个 sheet。data.dialog：id 和 JSON（见 sotty_dialog_s）。一个窗口同时只发一个，
     * 收起时一定要回报一次：确认框调 sotty_dialog_result，提示调 sotty_sheet_ended。挂不上
     * （窗口不在了）也当场回报（确认框按取消），就在这次效果回调里调。 */
    SOTTY_EFFECT_SHOW_DIALOG = 21,
    /* 窗口：收起正在显示的这个确认框。data.id。Rust 已经当它按取消收起了，Swift 只管
     * endSheet；之后完成回调里照常调 sotty_dialog_result 也没关系（id 已经过期）。 */
    SOTTY_EFFECT_DISMISS_DIALOG = 22,
    /* 窗口：就地改 tab 的名字。data.inline_edit 是指针（见 sotty_inline_edit_s），它指的结构和
     * 里面的 text 都只在这次回调期间有效，Swift 先拷下来（.pointee）。结束时一定要调一次
     * sotty_inline_edit_ended（END_INLINE_EDIT 的 keep 为 false 时除外）。 */
    SOTTY_EFFECT_BEGIN_INLINE_EDIT = 23,
    /* 窗口：结束就地编辑。data.inline_edit_end。keep：照常提交（结果照常经
     * sotty_inline_edit_ended 回报）；否则直接去掉输入框，不回报（tab 被关了）。id 对不上或者
     * 已经结束了就什么也不做。AppKit 不会自己结束编辑的情况由 Rust 发 keep 为 true 的这个效果：
     * 窗口失焦、切 tab、tab 栏的布局变了、执行了命令、在 view 上按下鼠标。Swift 只处理
     * Return、Tab、Esc 和输入框失去 first responder，不要自己监听 resignKey，免得两边都提交。 */
    SOTTY_EFFECT_END_INLINE_EDIT = 24,
    /* 窗口：关掉这个窗口（已经问过了，tab 和 pane 已经关了）。还有别的窗口时才发，最后一个
     * 窗口发 QUIT。Swift 在效果回调里先 sotty_window_free，再 close()（windowShouldClose: 不会
     * 再来）。可能在别的窗口的调用里派发（sotty_window_drop_perform 把它的 tab 或 pane 挪空了），照样
     * 在回调里 free 再 close：派发另一个窗口的效果时释放这个窗口是允许的。 */
    SOTTY_EFFECT_CLOSE_WINDOW = 25,
    /* 窗口：tab 列表。tab 条和侧栏由 Rust 画，Swift 收到它不用画 tab，用来建无障碍元素、播报
     * tab 变化、点通知时找 tab。data.string：UTF-8 的 JSON，只在这次回调期间有效：
     *   {"active": 5 或 null,
     *    "tabs": [{"id": 5, "title": "zsh", "status": "working" 或 null,
     *              "tooltip": "Working\nPermissions bypassed" 或 null,
     *              "detail": "Run /login to authenticate" 或 null, "exited": false}, …]}
     * id 是 tab 的编号（uint64），之后的 sotty_tab_* 都按它。active 是活动 tab，没有 tab 时是
     * null。title 已经去掉了 agent 的状态字形，原样显示；可能带路径、主机名，不要写进日志。
     * status：null 不显示图标，"working" spinner（开了 Reduce Motion 换成静态图标），"blocked"
     * 强调色的圆点，"done" 中性色的圆点，"done_seen" 淡色的勾，"error" 叹号三角；不认识的值当
     * null（旧版 Rust 还会发 "bell"，表示响过铃）。tab 上只有一个状态，先后顺序由 Rust 定，Swift 照
     * status 显示。tooltip 是状态的说明（Rust 画的 tab 上，指针停在 tab 上、右边那一格以外时显示），可能两行，status 为 null 时也是 null；
     * VoiceOver 读的 label 是 title 接上 tooltip 的每一行（TabAccessibility.swift）。detail 是 agent
     * 给的说明（OSC 7501 的 msg 等），清理过的一行字，最多 120 个字符，是程序给的原文，不翻译；
     * status 为 null 或 "working" 时是 null。tooltip 不带它：Rust 画的 tooltip 在状态
     * 那一行后面另起一行显示它；无障碍放进 tab 元素的 help，不放进 label，也不播报（A2b）。
     * detail 和 title 一样可能带路径、命令行、主机名，不要写进日志。旧版的 Rust 不发这个键：没有这个键时当
     * null（decodeIfPresent）。exited：所有 pane 都退出了，标题用淡色。
     * 整份替换 Swift 的模型，按 id 对比。每次派发前 Rust 比一次，变了才发，所以每次 sotty_* 调用
     * 最多发一次。拖 tab（BEGIN_TAB_DRAG）期间被拖的 tab 原位收起（窗口里只有它一个时画淡），列表
     * 没变，不因此发；源窗口切到相邻的 tab、拖完切回来时活动 tab 变了，照常发。 */
    SOTTY_EFFECT_TABS_CHANGED = 26,
    /* 27（TAB_LAYOUT_CHANGED）、28（BEGIN_TAB_RENAME）是原生 tab 栏的，ABI 19 删了，号不再用。 */
    /* app：开一个新窗口（菜单的 New Window，没有窗口时的 New Tab）。data.id 是 seed，建窗口时
     * 原样放进 sotty_window_config_s.seed：Rust 按它决定新窗口里先放什么。不能在这个效果回调里
     * 调 sotty_window_new（派发中被调回时 flush 直接返回，外观效果要等返回以后才发）：排到下一轮
     * run loop 再建。29 原来留给 4a-6 的 BEGIN_PANE_DRAG，它还没合进来，先给了 NEW_WINDOW
     * （sotty-f6 定），BEGIN_PANE_DRAG 用下一个空号。 */
    SOTTY_EFFECT_NEW_WINDOW = 29,
    /* 窗口：开始拖 pane，要开系统的拖动会话。data.pane_drag 是指针（见 sotty_pane_drag_s），它指的
     * 结构、title 和 thumb 只在这次回调期间有效。
     * 拖 pane 从 pane 的抓手开始：Rust 画在 pane 顶边中间的三个点，看得到两个以上 pane 时显示；放大
     * （zoom）着、只有一个 pane 时不显示。左键在抓手上按下（Ctrl+点击是右键，不算）、拖过 4 pt 时，
     * 在那次 sotty_window_mouse_move 里同步发这个效果，每次按下最多发一次；没按着键的移动、按着别的键
     * 的拖动都不发。Swift 当场用这次 leftMouseDragged 调 beginDraggingSession。之后同一个 tab 里重排
     * pane、拖到自己窗口的 tab 条上、拖到别的窗口，都是这一个会话，落点见"tab 和 pane 的拖放"一节；
     * Esc 归会话管。pane 留在原位，直到 sotty_window_drop_perform 挪走它。会话取消、松在不收的地方
     * （包括所有终端窗口外面）时什么也不做，图像不滑回去（animatesToStartingPositionsOnCancelOrFail
     * 设成 false，和 tab 一样）。会话结束时源窗口调 sotty_window_drag_end。Swift 不开会话（窗口没
     * 显示时的测试缝、当前事件不是这个窗口的 leftMouseDragged）也合法：就在这次效果回调里调
     * sotty_window_drag_end。没拖过 4 pt 就松开什么也不做。
     * 从在抓手上按下起，Rust 不开始选区、不报给程序、不切焦点，打断连击计数（和在标题栏上按下
     * 一样）。pane 右上角的放大、关闭按钮也由 Rust 画、经 sotty_window_mouse_* 处理，Swift 不管。 */
    SOTTY_EFFECT_BEGIN_PANE_DRAG = 30,
    /* 窗口：agent 要用户处理（blocked）或者做完了（done），发一条系统通知。data.agent_notify
     * （见 sotty_agent_notify_s）。什么时候发由 Rust 判断（appcore 的 attention.rs），Swift 不再判断：
     * Sotty 在后台、这个 pane 用户没在看、新变成 blocked 或 done，并且这个 pane 上次发这一种通知
     * 之后用户看过它（blocked 和 done 各记各的）。Sotty 在前台时变成的不补发；从 done 直接变成的
     * blocked（idle_prompt）不发。同一批里一个 tab 最多一条（几个 pane 同时有时 blocked 优先）。
     * 同一批里有 blocked，就接着发一个 REQUEST_ATTENTION（几个 tab 同时 blocked 时也只发一个）；
     * 只有 done 时不发。
     * 点通知：把 app 带到前面，调 sotty_tab_select(win, tab)。窗口已经 free 了就别调；tab 已经关了
     * 的话 sotty_tab_select 什么也不做。分屏时只切 tab，不切焦点 pane。 */
    SOTTY_EFFECT_AGENT_NOTIFY = 31,
    /* 窗口：tab 被拖出了 tab 条，要开系统的拖动会话（拖到别的窗口、拖出所有窗口开新窗口）。
     * data.tab_drag 是指针（见 sotty_tab_drag_s），它指的结构和 title 只在这次回调期间有效。
     * 什么时候发：左键在 tab 上按下（Ctrl+点击是右键，不算；别的修饰键不影响）、拖过 4 pt 开始
     * 排序以后，指针沿垂直于 tab 条的方向离开 tab 条超过 48 pt（上方的 tab 条是上下，侧栏是
     * 左右），或者沿 tab 条的方向越过 view 的边超过 48 pt（上方的 tab 条是左右两边，侧栏是上下两边；
     * 在 view 里面越过列表的两头不算）。只在这时的 sotty_window_mouse_move 里同步发出，每次按下最多发一次；没按着键的移动、
     * 按着别的键的拖动都不发。Swift 当场用这次 leftMouseDragged 调 beginDraggingSession。
     * 拖动图像：开会话时图像的 frame 就是 sotty_tab_drag_s 的 rect，和 Rust 在源窗口里画的最后一帧
     * 重合。rect 是 pt，原点在 view 左上角，y 向下；终端 view 不是 flipped 的，Swift 要把 y 换成
     * view 的 bounds 高度 - rect.y - rect.h，换成 view 自己的坐标再用。有缩略图（thumb 不是 NULL）时
     * 图像是缩略图，没有时 Swift 用 title 画标题图，大小都按 rect。之后重摆图像（藏起再放回、
     * DRAG_IMAGE）时，指针在图像里的比例位置和开会话时在 rect 里的一样。缩略图在拖出前不久才画好时，
     * Rust 画的还没长到缩略图那么大，rect 比缩略图小：Swift 先按 rect 摆，再按 DRAG_IMAGE 的做法
     * 换成缩略图的大小。
     * 拖出之前（在 tab 条里排序、往外拉着变形的时候）按 Esc，由 Rust 取消：Swift 照常把这次按键交给
     * sotty_window_key，Rust 不交给终端程序；被拖的 tab 从当时画着的样子滑回原位，直到松开鼠标都不再
     * 跟着指针。
     * 发出时 Rust 就结束了 tab 条里的排序拖动（会话开起来以后 view 收不到 mouseUp），不再画被拖的
     * tab：这一刻它已经变成了 rect 那块拖动图像，由会话接手。tab 条里给它留着的空位合上，源窗口切到
     * 相邻的 tab（侧栏分组时是侧栏上看到的下一行，没有就上一行；不分组时是右边一个，没有就左边
     * 一个）；窗口里只有它一个时，tab 条里留着它、画淡。直到 sotty_window_drag_end。
     * Esc 这时归拖动会话管。
     * 窗口里只有这一个 tab 时也发：落在别的窗口上照常挪过去（源窗口空了收到 CLOSE_WINDOW），
     * 松在所有窗口外面时 sotty_tab_move_to_new_window 什么也不做。
     * Swift 不开会话（窗口没显示时的测试缝）也合法：就在这次效果回调里调 sotty_window_drag_end。
     * 松在终端窗口上时，目标窗口调 sotty_window_drop_perform，收不收、做什么见 sotty_window_drop_hover；
     * 松在所有终端窗口外面时（没有窗口的地方、别的 app 的窗口上，包括盖住终端窗口的别的 app）开新
     * 窗口放它，和 Safari、Chrome 一样：调 sotty_tab_move_to_new_window(源窗口, tab)；按 Esc 是取消。
     * 每种结局都要接着调 sotty_window_drag_end(源窗口)。 */
    SOTTY_EFFECT_BEGIN_TAB_DRAG = 32,
    /* app：Open Settings File 在交给编辑器之前就失败了（没有配置路径、写不了模板）。data.string
     * 是给用户看的原因，UTF-8，可能带路径，只在这次回调期间有效，不要写进日志。必须处理：
     * Settings 窗口显示着、上面没挂 sheet 时弹在它上面（"Sotty couldn't open the settings
     * file."，文案是 view 的 labels），不然调 sotty_app_settings_failed(app, reason) 交回 Rust，
     * 弹在终端窗口上。效果回调里可以调它。 */
    SOTTY_EFFECT_SETTINGS_FAILED = 33,
    /* 窗口：拖动图像画好了，换掉系统拖动会话的图像。data.drag_image 是指针（见 sotty_drag_image_s），
     * 它指的结构和 thumb 只在这次回调期间有效。只发给开会话的源窗口。
     * 什么时候发：BEGIN_TAB_DRAG、BEGIN_PANE_DRAG 发出时缩略图还没画好（thumb 是 NULL），之后在后台
     * 画好了就发，同一次拖动最多一次；BEGIN_* 已经带了图的不发。拖动会话已经结束（源窗口调过
     * sotty_window_drag_end）、窗口已经 free、画不出来（GPU 丢了）时不发。画好以后经主线程队列回来，
     * 在之后的某次 sotty_app_tick 里发（wakeup 唤醒），不在拖动的 mouse 事件里。
     * kind 和 id 对得上正在拖的东西时，Swift 换掉会话里那个 NSDraggingItem 的图像，大小换成缩略图的
     * 大小（thumb_w、thumb_h 除以源窗口的 backingScaleFactor），指针在图像里的比例位置不变；一次换掉
     * 还是逐帧长过去由 Swift 定，Rust 不管；指针在 tab 条上、
     * 图像藏着（SOTTY_DROP_HIDE_IMAGE）时先存着，放回图像时用新图。对不上时不管。 */
    SOTTY_EFFECT_DRAG_IMAGE = 34,
    /*
     * 查找（S1）。一个窗口一个查找会话，查的是活动 tab 的活动 pane（放大着就是放大的那个）；状态都在
     * Rust（查询串、大小写开关、匹配、当前项、查找栏开没开），Swift 只按这四个效果显示、摆放、收起
     * 查找栏，把输入经 sotty_window_find_* 交给 Rust。查找栏是原生的，浮在被查 pane 的右上角，网格
     * 不改大小（改大小会重排，要整个重扫，内容也会跳一下）。
     */
    /* 窗口：显示查找栏，或者更新正显示的查找栏的文字。data.find_bar（见 sotty_find_bar_s）。
     * query 设成输入框的文字（借用，只在这次回调期间有效），case_sensitive 设成 Match Case 开关。
     * focus 为 true（⌘F、关着时的 ⌘G、⇧⌘G）：把输入框设成 first responder 并全选；false（⌘E 改了
     * 查询串）：只换文字，焦点不动。两种都先看输入框里有没有没确认的字（hasMarkedText），有就先
     * discardMarkedText 再换。程序设进去的文字不再回报 sotty_window_find_query。
     * 打开时同一次派发里接着发 FIND_FRAME 和 FIND_STATUS。 */
    SOTTY_EFFECT_FIND_SHOW = 35,
    /* 窗口：收起查找栏，焦点还给终端 view。没显示时什么也不做。之后不再发 FIND_STATUS、FIND_FRAME，
     * 直到下一次 FIND_SHOW；Rust 自己把挡住的区域当成没有，Swift 不用报 NULL。 */
    SOTTY_EFFECT_FIND_HIDE = 36,
    /* 窗口：查找的进度。data.find_status（见 sotty_find_status_s）。每次 sotty_* 调用最多发一次。平时
     * 变了才发，有两个例外：FIND_SHOW 打开查找栏以后一定发一次（哪怕和收起前一样：Swift 收起时已经
     * 清掉了显示）；跳了一步（上一个、下一个）以后带 SOTTY_FIND_STEPPED，没变也发。结果在后台扫，经 host.wakeup 以后的某次 sotty_* 调用
     * 送到，不在 sotty_window_find_query 里同步送。 */
    SOTTY_EFFECT_FIND_STATUS = 37,
    /* 窗口：查找栏可以放的区域。data.rect（pt，原点在 view 左上角，y 向下，和 BEGIN_PANE_DRAG 的
     * rect 一样）。是被查 pane 的矩形；这个 tab 显示 pane 顶边的控件时（两个以上 pane，或者放大着），
     * 顶边往下让出控件的命中区（24 pt），免得盖住放大、关闭按钮。Swift 把查找栏放在区域的右上角
     * （边距 Swift 定）；区域比查找栏的最小宽度还窄时，以区域右边对齐、往左伸出区域，但不超出 view。
     * 打开时发一次；区域变了（分屏、关 pane、放大还原、侧栏开合、tab 条换位置、窗口大小、换了被查的
     * pane）再发。布局变了只发这个，不重发 FIND_SHOW：FIND_SHOW 会换掉输入框的文字。 */
    SOTTY_EFFECT_FIND_FRAME = 38,
    /* 窗口：这个窗口要恢复的内容变了，Swift 调 window.invalidateRestorableState()，由系统挑时间
     * 写（Rust 不加定时器）。没有数据。
     * 什么时候发：开关 tab，tab 挪进挪出这个窗口、换顺序、换活动 tab；分屏、关 pane、换焦点 pane、
     * 放大还原；拖分隔线松手的时候发（拖的过程中不发）；用户改 tab 标题；pane 报了新的工作目录；
     * 侧栏里收起、展开组。同一次派发里每个窗口最多发一次。tab 在两个窗口之间挪动时，两个窗口都发。
     * [window] restore 是 never 时不发。 */
    SOTTY_EFFECT_RESTORABLE_CHANGED = 39,
    /* 窗口：终端里的程序要发一条系统通知（OSC 9、777、99）。data.term_notify 是指针（见
     * sotty_term_notify_s），它指的结构和里面的字符串只在这次回调期间有效。
     * 发不发由 Rust 判断（appcore 的 term_notice.rs）：Sotty 在后台、这个 pane 用户没在看、这个
     * tab 没有用户还没看到的 agent 通知、没和 agent 通知重复、没超限频。Swift 收到就发，不再判断。
     * 不跟着发 REQUEST_ATTENTION，Swift 也不要自己跳 Dock。
     * identifier 和 AGENT_NOTIFY 用同一个（"agent-<tab>"）：同一个 tab 只留一条，新的替换旧的。
     * 还没看到的 agent 通知不会被终端通知替换（Rust 那时不发终端通知）；agent 通知会替换终端通知。
     * 点通知和 AGENT_NOTIFY 一样：把 app 带到前面，调 sotty_tab_select(win, tab)。窗口已经 free 了就别调；
     * tab 已经关了的话 sotty_tab_select 什么也不做。 */
    SOTTY_EFFECT_TERM_NOTIFY = 40,
    /* app：起新版本的 Sotty 来接手（交接设计 §3.2）。data.handoff_launch 是指针，它指的结构和里面的
     * 字符串只在这次回调期间有效。Swift：
     * 1. 验 Bundle.main.bundleURL 上的包（设计 §3.2、D6）：bundle id 和自己一样；
     *    SecStaticCodeCheckValidity 通过；自己是证书签的，就要求新包的证书和自己是同一个 team id；
     *    自己是 ad-hoc 签的（开发构建），只要求新包签名有效。
     * 2. NSWorkspace.openApplication(at:configuration:)：createsNewApplicationInstance = true，
     *    activates = false，arguments = ["--sotty-handoff", socket, nonce, "<自己的 pid>"]。
     * 3. completion handler 不在主线程上：回到主线程以后，成功调 sotty_app_handoff_launched，
     *    失败调 sotty_app_handoff_launch_failed。每个 HANDOFF_LAUNCH 只报一次。
     * socket、nonce，以及带着它们的 openApplication 的 arguments，都不要写进日志。
     * 存根：不发。交接暂停期间 RESTART 命令走普通重启（QUIT_RELAUNCH）。 */
    SOTTY_EFFECT_HANDOFF_LAUNCH = 41,
    /* app：新进程连上来了，版本两边都认（设计 §3.4 第 2 步）。Swift 马上调 sotty_app_handoff_send，
     * 交出每个终端窗口的几何。没有数据。
     * Rust 发出以后等 2 s：Swift 一直不调 sotty_app_handoff_send（主线程卡住了之类）时放弃这次交接。
     * 这时还没停读，pane 一直照常读写，所以直接放弃：按 pid 杀掉新进程，删掉 socket，按设计 §5.3
     * 发 SHOW_DIALOG。超时以后再调 sotty_app_handoff_send，Rust 什么也不做，记 debug。存根：不发。 */
    SOTTY_EFFECT_HANDOFF_COLLECT = 42,
    /* app：新进程已经接手（收到 STARTED，设计 §3.4 第 8 步）。Swift 把所有窗口 orderOut（不 close，
     * close 在 AppKit 看来是用户关的），然后在下一轮 run loop 调 sotty_app_handoff_exit。没有数据。
     * 存根：不发。 */
    SOTTY_EFFECT_HANDOFF_DONE = 43,
    /* app：退出，然后再起一次 Sotty。RESTART 命令（菜单的 Restart Sotty、角落的重启按钮）发它，规则
     * 和 ⌘Q 一样：有任务在跑的 tab 时先 SHOW_DIALOG（"Restart Sotty?"，按钮 "Restart"），确认了才发；
     * 没有就直接发。和 QUIT 一样已经问过了，处理也一样（在下一轮 run loop 调 NSApp.terminate，
     * 之后的 sotty_app_should_terminate 返回 NOW），只是 Swift 在 applicationWillTerminate 的最后用
     * NSWorkspace 起 Bundle.main.bundleURL（createsNewApplicationInstance = true，不带交接的参数）。
     * 起新进程是异步的：Swift 在主线程上最多等 5 s，等 completion handler 回来再返回（handler 不在
     * 主线程上，不会死锁）。窗口和 tab 怎么带到新进程归 Swift（交接设计 §12.1）。没有数据。 */
    SOTTY_EFFECT_QUIT_RELAUNCH = 44,
    /* app（新进程）：收齐了，请 Swift 建窗口。data.handoff_windows 是指针，它指的结构、数组和字节
     * 只在这次回调期间有效：在回调里拷下 index 和 bytes。不能在这个效果回调里调 sotty_window_new
     * （同 NEW_WINDOW）：排到下一轮 run loop，对每一项：建 NSWindow（先不显示，不 orderFront）→
     * sotty_window_new → sotty_window_adopt(win, index) → 按 bytes 恢复几何 →
     * sotty_window_set_titlebar。都建完以后调 sotty_app_handoff_windows_ready。
     * bytes 是旧进程的 Swift 编的那份窗口描述（可能是空的：旧进程没给，用默认的几何）。存根：不发。 */
    SOTTY_EFFECT_HANDOFF_WINDOWS = 45,
    /* app（新进程）：旧进程回了 COMMIT，Rust 已经开始读写。Swift 按窗口描述里的顺序 orderFront
     * 所有窗口，让原来的 key 窗口成为 key，然后 NSApp.activate()；再调 sotty_app_start（交接模式下
     * 它不开 tab，见 sotty_app_new 的 handoff 键）。之后 Rust 自己回 STARTED，Swift 不用管：可见的
     * 窗口都画出第一帧以后再过 1 s；最小化、被遮住、在别的 Space 上的窗口不等；最多等 5 s，到时间
     * 照样回。旧进程已经没了、状态收齐了的时候（设计 §5.2 的 D5）也发这个，Swift 不用分辨。
     * 没有数据。存根：不发。 */
    SOTTY_EFFECT_HANDOFF_COMMITTED = 46,
    /* app（新进程）：交接放弃了（版本不认、旧进程没了而且什么都没收到、超时，设计 §5.2）。Swift
     * 不再建窗口，在下一轮 run loop 调 NSApp.terminate，和 QUIT 一样不能在效果回调里调：
     * applicationWillTerminate 要调 sotty_app_free，派发中调它 debug 构建 panic、release 构建 abort。
     * 已经建了的窗口照常在 applicationWillTerminate 里 sotty_window_free。收到的 fd Rust 已经关掉，
     * 没有挂断 shell：旧进程手里还有一份，或者旧进程已经回退接着用了。没有数据。
     * 存根：sotty_app_handoff_accept 当场发它（Rust 还不会接手），也就是在 accept 的这次派发里。 */
    SOTTY_EFFECT_HANDOFF_ABANDONED = 47,
    /* app：有效快捷键已经切换。无数据；Swift 在当前回调中重新获取 sotty_app_menu_spec，
     * 同步更新菜单快捷键，并刷新已打开的 Settings（refresh 事件）。不得打开新窗口或改变焦点。 */
    SOTTY_EFFECT_SHORTCUTS_CHANGED = 48,
    /* app：打开 Share to iPhone 面板，开着时提到前面（应用菜单的 "Share to iPhone…"）。没有数据。
     * 面板显示出来以后调 sotty_remote_open 取状态。 */
    SOTTY_EFFECT_OPEN_REMOTE_PANEL = 49,
    /* app：面板的状态变了。data.string 是整窗状态（UTF-8 JSON，格式同 sotty_remote_open 的返回），
     * 只在这次回调期间有效。只在 sotty_remote_open 之后、sotty_remote_close 之前发；一次 tick 里
     * 的变化合并成一次，和上次给出的状态（sotty_remote_open、sotty_remote_event 的返回也算）一样时不发。
     * 可能带配对 token：不要写进日志。 */
    SOTTY_EFFECT_REMOTE_STATE = 50,
} sotty_effect_tag_e;

typedef enum {
    SOTTY_APPEARANCE_SYSTEM = 0, /* 交还给系统，跟随系统明暗 */
    SOTTY_APPEARANCE_LIGHT = 1,
    SOTTY_APPEARANCE_DARK = 2,
} sotty_appearance_e;

typedef enum {
    SOTTY_CURSOR_DEFAULT = 0,
    SOTTY_CURSOR_POINTER = 1,    /* 指着链接 */
    SOTTY_CURSOR_COL_RESIZE = 2, /* 左右拖 */
    SOTTY_CURSOR_ROW_RESIZE = 3, /* 上下拖 */
    SOTTY_CURSOR_OPEN_HAND = 4,  /* pane 的抓手：可以拖。拖动开始以后的手形由拖动会话管 */
} sotty_cursor_e;

/* sotty_size_s: size 16, align 8; w 0, h 8 */
typedef struct {
    double w;
    double h;
} sotty_size_s;

/* sotty_background_s: size 8, align 4; r 0, g 1, b 2, opacity 4 */
typedef struct {
    uint8_t r;
    uint8_t g;
    uint8_t b;
    float opacity;
} sotty_background_s;

/* sotty_backdrop_s: size 1, align 1; blur 0 */
typedef struct {
    bool blur; /* 整个窗口下面垫一层模糊 */
} sotty_backdrop_s;

/*
 * SHOW_DIALOG 的数据。json 是 UTF-8 的 JSON 对象，两种：
 *   确认框 {"kind": "confirm", "title": "…", "body": "…", "confirm": "Quit", "cancel": "Cancel"}
 *   提示   {"kind": "notice", "title": "…", "body": "…"}
 * 做成 NSAlert 的 sheet，样式 warning（和现在的 winit 前端一样）：
 *   确认框先加取消按钮（最右边），它的 keyEquivalent 设成 Esc；再加确认按钮，keyEquivalent
 *   设成回车（默认按钮）。按了确认是 SOTTY_ANSWER_CONFIRM，其余都是取消。
 *   提示只有一个 "OK" 按钮。
 * 正文可能有链接全文、粘贴内容的摘要，Swift 不要写进日志。
 */
/* sotty_dialog_s: size 24, align 8; id 0, json 8 */
typedef struct {
    uint64_t id;
    sotty_string_s json;
} sotty_dialog_s;

/*
 * POPUP_MENU 的数据。x、y 是逻辑 pt，原点在 view 左上角，y 向下（菜单的左上角放在这里）。json
 * 是 UTF-8 的 JSON 数组，只在这次回调期间有效，每项是下面三种之一：
 *   {"kind": "command", "id": 3, "title": "Copy", "shortcut": <shortcut> 或 null, "enabled": true,
 *    "checked": false}
 *   {"kind": "separator"}
 *   {"kind": "submenu", "title": "Group Tabs", "enabled": true, "items": [<command 或 separator>…]}
 * 每个 command 项都有 checked，不是可选字段；Swift 设 item.state = checked ? .on : .off。
 * submenu 只有一层，items 里只有 command 和 separator。它的 enabled 由 Rust 算：items 里至少
 * 一项能用时是 true。
 * shortcut 的格式见 sotty_app_menu_spec，只用来显示（菜单弹出期间按键由菜单跟踪处理）。
 * 弹出时的状态已经算进 enabled 和 checked 了：autoenablesItems 设成 false，不用再问 Rust。
 * 终端区、tab 条、侧栏上的右键菜单都弹在这个 view 的 (x, y)。
 */
/* sotty_popup_menu_s: size 32, align 8; x 0, y 8, json 16 */
typedef struct {
    double x;
    double y;
    sotty_string_s json;
} sotty_popup_menu_s;

/*
 * BEGIN_INLINE_EDIT 的数据：在 rect（tab 标题文字所在的矩形；逻辑 pt，原点在 view 左上角，
 * y 向下，和 SET_IME_RECT 一样）上叠一个输入框，预填 text、
 * 全选。字体是系统 UI 字体，font_size pt、NSFontWeight 为 font_weight，和 Rust 画的 tab 标题
 * 一样。Return、Tab 提交，Esc 取消，点了别处（输入框失去 first responder）提交。text 可能
 * 带路径、主机名，Swift 不要写进日志。行为照 sotty-platform 的 macos/inline_field.rs。
 */
/* sotty_inline_edit_s: size 64, align 8; id 0, rect 8, font_size 40, font_weight 44, text 48 */
typedef struct {
    uint64_t id;
    sotty_rect_s rect;
    float font_size;
    float font_weight;
    sotty_string_s text;
} sotty_inline_edit_s;

/* sotty_inline_edit_end_s: size 16, align 8; id 0, keep 8 */
typedef struct {
    uint64_t id;
    bool keep;
} sotty_inline_edit_end_s;

/*
 * BEGIN_PANE_DRAG 的数据。pane 的编号在整个 app 里唯一（不按窗口编，关掉的号不重用），拖到
 * 别的窗口松手时也用它。
 */
/* sotty_pane_drag_s: size 80, align 8; pane 0, rect 8, title 40, thumb 56, thumb_w 64, thumb_h 68, thumb_stride 72 */
typedef struct {
    uint64_t pane;
    sotty_rect_s rect;    /* 整个 pane（含 padding），pt，原点在 view 左上角 */
    sotty_string_s title; /* pane 的标题（不一定是焦点 pane），没有缩略图时的拖动图像用；Swift 不要
                          * 写进日志 */
    /* 拖动图像：被拖内容的缩略图（拖 pane 是这个 pane，拖 tab 是 tab 里的所有 pane），开始拖的那一刻
     * 的画面。像素按 R、G、B、A 四个字节排，sRGB（和窗口 layer 同一个颜色空间 kCGColorSpaceSRGB，
     * sotty-render 的 gpu/layer.rs 设的），不透明，alpha 恒为 255：Swift 用 kCGImageAlphaNoneSkipLast
     * 建 CGImage，圆角、阴影在 Swift 里加。内存归 Rust，只在这次回调期间有效，要留就拷一份。发效果时
     * 还没画好、或者画不出来（GPU 丢了）时为 NULL，下面三个数是 0，Swift 先用 title 画标题图；还没画好
     * 的，画好以后经 SOTTY_EFFECT_DRAG_IMAGE 补发。Rust 不为它等。 */
    const uint8_t *thumb;
    uint32_t thumb_w;      /* 物理像素。长边约 200 pt 乘窗口的 backingScale */
    uint32_t thumb_h;      /* 物理像素 */
    uint32_t thumb_stride; /* 一行的字节数，>= thumb_w * 4 */
} sotty_pane_drag_s;

/* BEGIN_TAB_DRAG 的数据。布局同 sotty_pane_drag_s。 */
/* sotty_tab_drag_s: size 80, align 8; tab 0, rect 8, title 40, thumb 56, thumb_w 64, thumb_h 68, thumb_stride 72 */
typedef struct {
    uint64_t tab;        /* tab 的编号，和 TABS_CHANGED 里的 id 是同一套（全局唯一） */
    sotty_rect_s rect;    /* 这一刻 Rust 在源窗口里画着的被拖的 tab：拖出 tab 条的过程中，它从 tab 一点点
                          * 变成拖动图像。有缩略图时一般是缩略图的大小（thumb_w、thumb_h 除以源窗口的
                          * backingScaleFactor）；缩略图在拖出前不久才画好时，可能还没长到那么大，见
                          * BEGIN_TAB_DRAG。没有缩略图时是标题图的大小（宽是 tab 的宽夹到 80–240 pt，
                          * 高 28 pt）。pt，原点在 view 左上角，y 向下，和 sotty_window_mouse_move 同一个
                          * 坐标系。拖动图像的 frame 就是它 */
    sotty_string_s title; /* 同 TABS_CHANGED 的 title，没有缩略图时的拖动图像用；可能带路径，Swift
                          * 不要写进日志 */
    const uint8_t *thumb;  /* 缩略图，同 sotty_pane_drag_s */
    uint32_t thumb_w;
    uint32_t thumb_h;
    uint32_t thumb_stride;
} sotty_tab_drag_s;

/* DRAG_IMAGE 的数据。 */
/* sotty_drag_image_s: size 32, align 8; id 0, thumb 8, thumb_w 16, thumb_h 20, thumb_stride 24, kind 28 */
typedef struct {
    uint64_t id;           /* kind 是 SOTTY_DROP_TAB 时是 tab 的编号，SOTTY_DROP_PANE 时是 pane 的编号，同
                            * BEGIN_TAB_DRAG、BEGIN_PANE_DRAG */
    const uint8_t *thumb;  /* 格式同 sotty_pane_drag_s 的 thumb，不为 NULL */
    uint32_t thumb_w;      /* 物理像素 */
    uint32_t thumb_h;      /* 物理像素 */
    uint32_t thumb_stride; /* 一行的字节数，>= thumb_w * 4 */
    uint8_t kind;          /* SOTTY_DROP_TAB 或 SOTTY_DROP_PANE（定义在后面拖放那一节） */
} sotty_drag_image_s;

/* FIND_SHOW 的数据。 */
/* sotty_find_bar_s: size 24, align 8; query 0, case_sensitive 16, focus 17 */
typedef struct {
    sotty_string_s query; /* UTF-8，只在这次回调期间有效；可能是用户的输入，不要写进日志 */
    bool case_sensitive;
    bool focus;
} sotty_find_bar_s;

/* sotty_find_status_s 的 flags（位标志）。 */
typedef enum {
    SOTTY_FIND_SEARCHING = 1, /* 还在扫，total 还会变 */
    SOTTY_FIND_CAPPED = 2,    /* 到了 1000 个，不再扫，在这 1000 处里循环 */
    SOTTY_FIND_TOO_LONG = 4,  /* 查询串太长（折过大小写以后超过 4096 个码点），什么都不匹配 */
    SOTTY_FIND_STEPPED = 8,   /* 这一次是跳了一步（Return、按钮、⌘G、⇧⌘G）以后发的：VoiceOver 播报
                              * 一次。只在那一次带 */
} sotty_find_flag_e;

/*
 * FIND_STATUS 的数据。查找栏上的文字由 Swift 按它拼（title-style，数字按英文千分位，current
 * 显示时加 1）：查询串为空不显示；TOO_LONG "Text Too Long"；SEARCHING 而 current 是 UINT32_MAX
 * 不显示；SEARCHING "3 of 120+"；CAPPED "3 of 1,000+"；扫完、total 为 0 "No Matches"；扫完
 * "3 of 120"。
 */
/* sotty_find_status_s: size 12, align 4; total 0, current 4, flags 8 */
typedef struct {
    uint32_t total;   /* 到现在找到的匹配数，最多 1000 */
    uint32_t current; /* 当前项按位置（从旧到新）排第几，0 起；UINT32_MAX 表示没有 */
    uint32_t flags;   /* sotty_find_flag_e 的组合 */
} sotty_find_status_s;

typedef enum {
    SOTTY_AGENT_NOTIFY_BLOCKED = 0, /* 在等用户：权限确认、提问 */
    SOTTY_AGENT_NOTIFY_DONE = 1,    /* 这一轮做完了 */
} sotty_agent_notify_kind_e;

/* AGENT_NOTIFY 的数据。不带 agent 的提示文字（通知在锁屏上也看得到）。 */
/* sotty_agent_notify_s: size 32, align 8; tab 0, kind 8, title 16 */
typedef struct {
    uint64_t tab;        /* tab 的编号，和 TABS_CHANGED 里的 id 是同一套 */
    uint8_t kind;        /* sotty_agent_notify_kind_e；不认识的值当 blocked */
    sotty_string_s title; /* tab 的标题，同 TABS_CHANGED 的 title（焦点 pane 的，已经去掉状态字形），
                          * UTF-8，只在这次回调期间有效。可能带路径、主机名，不要写进日志 */
} sotty_agent_notify_s;

/* TERM_NOTIFY 的数据。title、subtitle、body 是程序给的文字或 tab 标题，可能带路径、命令行、
 * 主机名，不要写进日志。字符串都是 UTF-8，已经清理过：去掉控制字符和看不见的字符，组合字符
 * 叠加有上限。长度按字符（Unicode 标量）算：程序给的标题超过 120 个、body 超过 512 个时截断，
 * 末尾补一个 "…"（所以最多 121、513 个）；tab 标题（用作 title 或 subtitle 时）最多 256 个，
 * 截断时不补 "…"，同 TABS_CHANGED 的 title。body 里的连续空白已经压成一个空格。Swift 不用再
 * 截断或清理。空的是 {NULL, 0}。 */
/* sotty_term_notify_s: size 64, align 8; tab 0, title 8, subtitle 24, body 40, silent 56 */
typedef struct {
    uint64_t tab;           /* tab 的编号，和 TABS_CHANGED 里的 id 是同一套 */
    sotty_string_s title;    /* 通知的标题，不会是空的：程序给的标题，没给时是 tab 标题
                             * （tab 标题不会是空的） */
    sotty_string_s subtitle; /* 程序给了标题时是 tab 标题（好知道是哪个 tab），否则是空的 */
    sotty_string_s body;     /* 正文，可能是空的 */
    bool silent;            /* true：不出声（OSC 99 的 s=silent）。Swift 把 sound 设成 nil */
} sotty_term_notify_s;

/* HANDOFF_LAUNCH 的数据。 */
/* sotty_handoff_launch_s: size 32, align 8; socket 0, nonce 16 */
typedef struct {
    sotty_string_s socket; /* 交接 socket 的绝对路径（UTF-8），不超过 103 字节 */
    sotty_string_s nonce;  /* 32 个十六进制字符 */
} sotty_handoff_launch_s;

/* HANDOFF_WINDOWS 的一项。 */
/* sotty_handoff_window_desc_s: size 24, align 8; index 0, bytes 8 */
typedef struct {
    uint64_t index;      /* 传给 sotty_window_adopt */
    sotty_string_s bytes; /* 窗口描述，见 sotty_handoff_window_s；没有时是 {NULL, 0} */
} sotty_handoff_window_desc_s;

/* HANDOFF_WINDOWS 的数据。 */
/* sotty_handoff_windows_s: size 16, align 8; items 0, count 8 */
typedef struct {
    const sotty_handoff_window_desc_s *items; /* 从前到后 */
    size_t count;
} sotty_handoff_windows_s;

/* sotty_effect_s: size 40, align 8; tag 0, data 8 */
typedef struct {
    uint32_t tag; /* sotty_effect_tag_e */
    union {
        sotty_string_s string;
        sotty_size_s size;
        uint8_t appearance; /* sotty_appearance_e */
        sotty_background_s background;
        sotty_backdrop_s backdrop;
        uint8_t cursor;     /* sotty_cursor_e */
        sotty_rect_s rect;
        bool ok;
        sotty_dialog_s dialog;
        uint64_t id;
        sotty_popup_menu_s popup_menu;
        const sotty_inline_edit_s *inline_edit; /* 只在这次回调期间有效 */
        sotty_inline_edit_end_s inline_edit_end;
        const sotty_pane_drag_s *pane_drag; /* 只在这次回调期间有效 */
        sotty_agent_notify_s agent_notify;
        const sotty_tab_drag_s *tab_drag; /* 只在这次回调期间有效 */
        const sotty_drag_image_s *drag_image; /* 只在这次回调期间有效 */
        sotty_find_bar_s find_bar;
        sotty_find_status_s find_status;
        const sotty_term_notify_s *term_notify; /* 只在这次回调期间有效 */
        const sotty_handoff_launch_s *handoff_launch;   /* 只在这次回调期间有效 */
        const sotty_handoff_windows_s *handoff_windows; /* 只在这次回调期间有效 */
    } data;
} sotty_effect_s;

/* ---- host 回调 ----------------------------------------------------------------------- */

/* 剪贴板里有哪些类型（位标志）。 */
#define SOTTY_CLIPBOARD_FILE_URLS 1
#define SOTTY_CLIPBOARD_TEXT 2
#define SOTTY_CLIPBOARD_PNG 4
#define SOTTY_CLIPBOARD_TIFF 8

/* sotty_clipboard_snapshot_s: size 16, align 8; change_count 0, kinds 8 */
typedef struct {
    int64_t change_count; /* NSPasteboard.changeCount */
    uint8_t kinds;        /* SOTTY_CLIPBOARD_* */
} sotty_clipboard_snapshot_s;

#define SOTTY_PNG_REFUSED_NONE 0
#define SOTTY_PNG_REFUSED_TOO_LARGE 1            /* PNG 超过 64 MiB；bytes 是 PNG 的字节数 */
#define SOTTY_PNG_REFUSED_TOO_LARGE_TO_CONVERT 2 /* 只有 TIFF，太大不转；不填 bytes */

/* sotty_png_refused_s: size 16, align 8; reason 0, bytes 8 */
typedef struct {
    uint8_t reason; /* SOTTY_PNG_REFUSED_* */
    uint64_t bytes;
} sotty_png_refused_s;

/* sotty_host_s: size 64, align 8; wakeup 0, effect 8, clipboard_snapshot 16,
 * clipboard_read_text 24, clipboard_read_file_urls 32, clipboard_read_png 40, free_string 48,
 * clipboard_write 56 */
typedef struct {
    /* 任意线程。叫醒主线程，之后在主线程调 sotty_app_tick。Rust 会合并：上一次还没被
     * sotty_app_tick 消费时不再调。sotty_app_free 返回后不会再调。
     * 只做通知（CFRunLoopSourceSignal 加 CFRunLoopWakeUp），不能阻塞、不能等主线程：Rust 拿着
     * 一把锁调它，sotty_app_free 在主线程上等这把锁。 */
    void (*wakeup)(void *app_ud);
    /* 主线程。返回是否处理了（第 1 阶段 Rust 只记日志）。可以调回 sotty_*。 */
    bool (*effect)(void *app_ud, void *win_ud, const sotty_effect_s *effect);
    /* 主线程，同步：只看类型，不读数据。 */
    sotty_clipboard_snapshot_s (*clipboard_snapshot)(void *app_ud);
    /* 主线程，同步：第一个带文字的 item 的 UTF-8。 */
    sotty_string_s (*clipboard_read_text)(void *app_ud);
    /* 主线程，同步：本地文件路径（fileSystemRepresentation），每条后面跟一个 \0。 */
    sotty_string_s (*clipboard_read_file_urls)(void *app_ud);
    /* 任意线程：PNG 字节，只有 TIFF 时 Swift 转好。超限时返回 {NULL, 0} 并填 *refused，
     * 其他情况不碰 *refused（Rust 调用前置零）。不能依赖 app_ud 指向的对象（§3.6）。 */
    sotty_string_s (*clipboard_read_png)(void *app_ud, sotty_png_refused_s *refused);
    /* 任意线程：释放 clipboard_read_* 返回的字符串（free）。len 为 0 但 ptr 不是 NULL 时也调。 */
    void (*free_string)(void *app_ud, sotty_string_s s);
    /* 主线程，同步：把 UTF-8 文字写进剪贴板，立即写入（不用延迟提供数据）。 */
    void (*clipboard_write)(void *app_ud, sotty_string_s text);
} sotty_host_s;

/* ---- app ----------------------------------------------------------------------------- */

/* 任意线程。和 SOTTY_ABI_VERSION 不同时不要继续。 */
uint32_t sotty_abi_version(void);

/*
 * 建 app：初始化日志、读配置。argv_json 可以是 NULL，内容是 JSON 对象，现在认这些键（都可以
 * 省略或写 null，不认识的键忽略）：
 *   "paths": {"resources_dir": "…", "cli_path": "…"}
 *       bundle 的 Resources 目录和命令行工具（§3.9）。不合格的记成没有，写 warn。
 *   "config_dir": "…"  配置读 <config_dir>/config.toml，用户主题在 <config_dir>/themes。
 *   "state_dir": "…"   侧栏状态读写 <state_dir>/state.toml。
 *       这两项省略时走 XDG 默认路径（~/.config/sotty、~/.local/state/sotty）。进程内测试
 *       指到临时目录，不碰用户的文件。
 *   "remote_store": "keychain" | "file" | "memory"（ABI 30）
 *       共享给 iPhone 的配对身份（证书、私钥、token）存在哪里。Release 传 "keychain"（登录钥匙串的
 *       generic password，service com.hjdmlabs.sotty.remote，account identity），"上次在不在共享、
 *       用哪个网络"记在 state.toml 的 [remote]；Debug 传 "file"（<state_dir>/remote-debug.json，
 *       0600，状态目录别人能改时不读不写），记在 state.toml 的 [remote_debug]。省略、null、不认识的
 *       值是 "memory"：都只放内存，退出就丢，不碰用户的钥匙串和文件（测试用）。
 *   "handoff": {"socket": "…", "nonce": "…", "pid": 123}（ABI 28）
 *       这个进程是升级交接起的（见"升级交接"一节）。Swift 在命令行参数里看到
 *       --sotty-handoff <socket> <nonce> <pid> 时原样填进来。这时 argv_json 带着 nonce：Rust 不把
 *       argv_json 写进日志（和 SOTTY_TOKEN 一样处理），Swift 也不打印命令行参数。有这个键时 Rust：
 *       sotty_app_start 不开默认的 tab，不建 IPC 的 socket，不建命令行工具目录，不清别的实例留下的
 *       目录（这些都从旧进程接过来，设计 §4.1）；sotty_window_restore 一律返回 false。
 *       Swift 这边也一样：restoreWindow 交回来的窗口不建（completionHandler 给 nil），
 *       applicationDidFinishLaunching 不开默认窗口，改调 sotty_app_handoff_accept。
 *       存根：Rust 不认这个键，照没有处理（sotty_app_handoff_accept 发 HANDOFF_ABANDONED）。
 * host 在调用期间拷走，app_ud 原样传回给每个回调。失败返回 NULL，原因写日志。
 */
sotty_app_t sotty_app_new(const sotty_host_s *host, void *app_ud, const char *argv_json);
/* 先 sotty_window_free 全部窗口，否则 abort。不能在效果回调和同步回调里调（派发还在用 app）：
 * debug 构建 panic，release 构建 abort。返回后不会再有回调，后台线程可能还在调
 * clipboard_read_png 或 free_string（§3.6）。 */
void sotty_app_free(sotty_app_t app);

/*
 * 调用顺序：sotty_app_new → sotty_app_set_system_appearance（以及另外三个 set）→
 * sotty_window_new（返回前派发外观和背景色）→ 显示窗口 → sotty_window_set_titlebar →
 * sotty_app_start。sotty_app_start 只调一次：开始监视配置、探测进程，建命令行工具目录和
 * socket，开第一个 tab。在窗口和标题栏几何之前调、或者调第二次时 debug 构建 panic（release
 * 构建第二次忽略）。
 */
void sotty_app_start(sotty_app_t app);

/*
 * 收到 wakeup 后调；每次有输入的 sotty_* 调用也会请求一次 wakeup，相当于 winit 的
 * about_to_wait（这一轮事件处理完再 tick）。处理后台线程发来的消息、到点的定时事情。
 * 返回 true 时 *delay_s 是下次要醒来的时间（距现在的秒数，>= 0），Swift 用一个
 * CFRunLoopTimer 定时，到点再调 sotty_app_tick；返回 false 时只等 wakeup。
 * wakeup 的 run loop source 和这个定时器（之后还有 display link）都注册在 common modes（AppKit
 * 里含 default、modal panel、event tracking）。sotty_app_should_terminate 返回 LATER 以后 AppKit
 * 在 NSModalPanelRunLoopMode 里跑 run loop，拖窗口改大小时在 NSEventTrackingRunLoopMode：只挂
 * default mode 的话这期间不 tick，确认框和 REPLY_TERMINATE 都发不出来，app 卡住。
 */
bool sotty_app_tick(sotty_app_t app, double *delay_s);

typedef enum {
    SOTTY_TERMINATE_NOW = 0,
    SOTTY_TERMINATE_CANCEL = 1,
    SOTTY_TERMINATE_LATER = 2,
} sotty_terminate_e;

/*
 * applicationShouldTerminate: 里调，返回值照着回 NSApplicationTerminateReply。Dock 的 Quit、
 * 注销、关机走这里。⌘Q 不走这里：菜单的 Quit 和别的菜单项一样调 sotty_window_command（或 sotty_app_command），Rust 问过
 * 以后发 QUIT，Swift 再调 NSApp.terminate，这时这里返回 NOW。
 * - 已经发过 QUIT（问过了）：NOW。
 * - 没有任务在跑：NOW。当场看每个 pane 的前台进程组（每个两次系统调用，不拿终端内核的锁）。
 * - 否则 LATER：Rust 在下一次 tick 里弹确认框（SHOW_DIALOG），之后用 REPLY_TERMINATE 效果答复，
 *   Swift 照着调 reply(toApplicationShouldTerminate: ok)；ok 时随后 applicationWillTerminate
 *   里释放窗口和 app。这两个效果都在这次调用返回之后、在 tick 里才来，tick 要能在
 *   NSModalPanelRunLoopMode 里跑（见 sotty_app_tick）。弹框前任务已经结束时直接答复 ok。
 * NOW 时 Rust 不发 QUIT，Swift 照常在 applicationWillTerminate 里释放。CANCEL 现在不返回。
 */
uint8_t sotty_app_should_terminate(sotty_app_t app);

/* 系统的明暗（NSApp.effectiveAppearance）。第一次要在 sotty_window_new 之前调：窗口建好时
 * 按它选主题（顺序错了 debug 构建 panic）。之后变化时调。 */
void sotty_app_set_system_appearance(sotty_app_t app, bool dark);
/* app 在不在前台（applicationDidBecomeActive / DidResignActive）。默认 true。 */
void sotty_app_set_active(sotty_app_t app, bool active);
/* NSEvent.doubleClickInterval，秒。启动时和变化时调。 */
void sotty_app_set_double_click_interval(sotty_app_t app, double seconds);
/* 系统设置的"减弱动态效果"。 */
void sotty_app_set_reduce_motion(sotty_app_t app, bool reduce);
/* 系统设置的"减少透明度"（accessibilityDisplayShouldReduceTransparency）。第一次在 sotty_window_new
 * 之前调（窗口的第一帧就对），之后 accessibilityDisplayOptionsDidChangeNotification 时调。开着时
 * 所有窗口的透明背景退回不透明；窗口在原生全屏里（sotty_window_set_titlebar 的 fullscreen）时也
 * 一样。画不画透明由 Rust 定。 */
void sotty_app_set_reduce_transparency(sotty_app_t app, bool reduce);

/* ---- 窗口 ---------------------------------------------------------------------------- */

typedef enum {
    /* view 是默认的 layer-backed NSView：不重写 makeBackingLayer，也不自己设 layer。
     * wgpu 在它的 layer 上插一个 CAMetalLayer 子 layer，并用 KVO 跟着 view 的尺寸和 scale。 */
    SOTTY_SURFACE_NSVIEW = 1,
    /* CAMetalLayer，wgpu 直接用。Swift 外壳用这个：view 在 makeBackingLayer 里返回它（§3.5）。
     * contentsScale 由宿主设（viewDidChangeBackingProperties 里，在 sotty_window_resize 之前），
     * drawableSize 由 Rust 在改尺寸时设。网格（终端内容）由 Rust 画在这个 layer 里。
     * Rust 在这个 layer 上挂一个自己的 sublayer（CAMetalLayer），tab 条和侧栏画在它上面，盖在网格
     * 上面，约定：
     * - sublayer 归 Rust 管：建立、frame、contentsScale、drawableSize，sotty_window_free 返回前
     *   removeFromSuperlayer。改 sublayer 的 frame、position、bounds、contentsScale 时，Rust 关掉
     *   隐式动画（CATransaction setDisableActions，或者给 sublayer 设空的 actions）。
     * - Rust 每次摆 sublayer 时读这个 layer 的 geometryFlipped 换算上下，Swift 不用为它设。
     * - Swift 不替换、不清空这个 layer 的 sublayers，不给它设 mask。
     * - 窗口存活期间（sotty_window_new 到 sotty_window_free）这个 layer 不换：Swift 重建 view 或者
     *   换 layer 的话，Rust 的 sublayer 会跟着没掉。
     * - scale 变了时，sublayer 的 contentsScale 由 Rust 在 sotty_window_resize 这次调用里跟着改，
     *   Swift 只设这个 layer 自己的。
     * - sublayer 只在主线程改（sotty_window_* 本来就只在主线程调）。 */
    SOTTY_SURFACE_CA_METAL_LAYER = 2,
} sotty_surface_kind_e;

/* sotty_window_config_s: size 48, align 8; surface_kind 0, surface 8, width 16, height 24,
 * scale 32, seed 40 */
typedef struct {
    uint32_t surface_kind; /* sotty_surface_kind_e */
    void *surface;         /* NSView* 或 CAMetalLayer*，要活到 sotty_window_free 返回 */
    double width;          /* 内容尺寸，点 */
    double height;
    double scale;          /* backingScaleFactor */
    uint64_t seed;         /* NEW_WINDOW 的 data.id；Swift 自己开的窗口（启动时的第一个）传 0 */
} sotty_window_config_s;

/*
 * 建窗口的渲染器。窗口这时还隐藏着：返回前已经派发了外观和背景色的效果，设好再显示，
 * 第一帧就是对的颜色。之后显示窗口，调 sotty_window_set_titlebar；第一个窗口再调 sotty_app_start。
 * sotty_app_start 之后建的窗口在第一次 sotty_window_set_titlebar 时按 seed 开 tab（seed 是 0、
 * 不认识或者已经过期时开一个工作目录在 home 的 tab）。
 * 失败返回 NULL，原因写日志，Swift 关掉那个 NSWindow。返回 NULL 时丢掉 cfg->seed；release 构建里
 * panic 被接住、或者在同步回调里调用时丢不掉，最迟 10 s 后过期丢掉。
 * 不能在效果回调里调（见 NEW_WINDOW）。
 */
sotty_window_t sotty_window_new(sotty_app_t app, const sotty_window_config_s *cfg, void *win_ud);
/* 同步释放渲染器。返回后不会再有带这个 win_ud 的回调，view 可以释放了。Swift 在 close()
 * 之前调：收到 CLOSE_WINDOW 时在效果回调里，退出时在 applicationWillTerminate 里对全部窗口。
 * 效果回调里可以调；同步回调里不行（渲染器放不掉）：debug 构建 panic，
 * release 构建 abort。先处理队列里已经到的消息：用户刚点了确认、sotty_dialog_result 还在队列
 * 里时，按用户的回答。之后窗口上还挂着的确认按取消回答：等着答复的系统退出在返回前收到
 * REPLY_TERMINATE（在效果回调里调时，由外层这次派发接着发）。 */
void sotty_window_free(sotty_window_t win);
void *sotty_window_userdata(sotty_window_t win);

/*
 * 画一帧：收到 REQUEST_FRAME 后，在 display link 的回调里调（关掉 display link 时是下一轮
 * run loop）。target_ts 是 CADisplayLink.targetTimestamp（秒，CACurrentMediaTime 的时基），
 * 没有 display link 时传 0；现在只用于测量。
 * 返回 true：下一个 vsync 还要画（侧栏逐帧滑动、失败帧马上重试），display link 接着跑
 * （关掉 display link 时排到下一轮 run loop），这时 Rust 不另发 REQUEST_FRAME。
 * 返回 false：暂停 display link。自己有节拍的动画（tab 上的 spinner、光标闪烁）和退避后的
 * 重试按 sotty_app_tick 给的时间定时，到点再发 REQUEST_FRAME。
 */
bool sotty_window_frame(sotty_window_t win, double target_ts);

/*
 * view 的尺寸（点）或 scale 变了：在 setFrameSize:（或 frame-changed 通知）里调，scale 变化
 * （viewDidChangeBackingProperties）也调这个，带新的 scale。函数里已经画好这一帧，和尺寸
 * 变化落在同一个 CA 事务里，之后不要再调 sotty_window_frame。像素尺寸由 Rust 按 scale
 * 四舍五入。
 */
void sotty_window_resize(sotty_window_t win, double w_pt, double h_pt, double scale);

/* 用户开始或结束拖动窗口边缘改尺寸：TerminalView 的 viewWillStartLiveResize 里传 true，
 * viewDidEndLiveResize 里传 false。拖动期间网格两个方向都停在开始拖时的位置（不再居中，放不下
 * 时夹住），结束时重新居中，并经 REQUEST_FRAME 要一帧（sotty-render.md §5）。状态没变时什么也
 * 不做；不调它时一直居中。窗口在拖动中被释放（sotty_window_free）时不用再调 false。 */
void sotty_window_live_resize(sotty_window_t win, bool active);

/* 标题栏压在内容视图上的部分。点，原点在 view 左上角。 */
/* sotty_titlebar_s: size 48, align 8; height 0, has_buttons 8, fullscreen 9, buttons 16 */
typedef struct {
    double height;       /* 内容视图顶部被标题栏盖住的高度，全屏时是系统标题栏盖住的高度 */
    bool has_buttons;    /* 红绿灯在内容视图里时为 true */
    bool fullscreen;     /* 在原生全屏里 */
    sotty_rect_s buttons; /* 红绿灯三个按钮的并集，has_buttons 为 false 时无意义 */
} sotty_titlebar_s;

/* 窗口显示后至少调一次（定下网格），之后尺寸、全屏状态变化时调（在 sotty_window_resize
 * 之前）。第一次调用告诉 Rust 窗口显示出来了，定下网格、提示启动时的配置问题。 */
void sotty_window_set_titlebar(sotty_window_t win, const sotty_titlebar_s *titlebar);
/* 用户要关窗口（windowShouldClose: 里调，然后返回 NO）。Rust 决定：这个窗口里有任务在跑时
 * 在它上面挂确认（"Close window?"），确认后关掉它的 tab，发 CLOSE_WINDOW；是最后一个窗口时
 * 发 QUIT，不再问一次。 */
void sotty_window_close_requested(sotty_window_t win);

#define SOTTY_ANSWER_CANCEL 0
#define SOTTY_ANSWER_CONFIRM 1

/* 确认框收起了，answer 是 SOTTY_ANSWER_*（不认识的值按取消）。sheet 的完成回调里调，挂不上时
 * 在 SHOW_DIALOG 的效果回调里调。只往队列里发消息，不碰内部状态，所以任何回调里都可以调；
 * Rust 在下一次 tick 处理，接着可能发下一个 SHOW_DIALOG。窗口释放以后也可以调：
 * sotty_window_free 先处理队列里已经到的回报，之后还挂着的确认按取消回答（系统发起的退出答复
 * 不退），再迟到的回报 Rust 丢掉，记 debug。 */
void sotty_dialog_result(sotty_app_t app, uint64_t id, uint8_t answer);
/* 提示收起了。和 sotty_dialog_result 一样只发消息，窗口释放以后也可以调。用它回报确认框是
 * Swift 的错，debug 构建在下一次 tick 时 panic。 */
void sotty_sheet_ended(sotty_app_t app, uint64_t id);

/* 窗口是不是 key window（windowDidBecomeKey / DidResignKey）。 */
void sotty_window_set_focus(sotty_window_t win, bool focused);
/* 窗口被完全挡住（occlusionState 不含 visible）。 */
void sotty_window_set_occluded(sotty_window_t win, bool occluded);

/* ---- 输入 ---------------------------------------------------------------------------- */

#define SOTTY_MOD_SHIFT 1
#define SOTTY_MOD_CTRL 2
#define SOTTY_MOD_ALT 4
#define SOTTY_MOD_SUPER 8

typedef enum {
    SOTTY_ACTION_RELEASE = 0,
    SOTTY_ACTION_PRESS = 1,
    SOTTY_ACTION_REPEAT = 2,
} sotty_action_e;

/*
 * 一次按键（keyDown、keyUp、flagsChanged）。
 * - mods：用户实际按着的修饰键（SOTTY_MOD_*），不管左右。
 * - consumed_mods：参与产生 text 的修饰键。现在 Rust 只看 ALT：右 Option 打出了可打印
 *   字符时带上 ALT，Rust 交给终端编码时去掉 ALT（字符已经是 Option 组合出来的）。
 *   左 Option 当 Alt（和现在的 winit 前端一样）：只按着左 Option 时，text 取去掉 Option
 *   之后的字符，consumed_mods 不带 ALT。
 * - keycode：NSEvent.keyCode。Rust 用它判断方向键、回车、F 键、小键盘、修饰键的左右，以及
 *   物理键在 US 布局下的字符。
 * - text：UTF-8，以 \0 结尾，可为 NULL。没按 Ctrl、⌘ 时是 NSEvent.characters（按上面的
 *   Option 规则）；按着 Ctrl 或 ⌘ 时是 charactersIgnoringModifiers（只算 Shift）。松开时也照
 *   这个规则给。
 * - unshifted_codepoint：characters(byApplyingModifiers: []) 的第一个标量，没有时为 0。
 * - composing：处于组字中或这次按键刚结束组字。为 true 时按下不交给终端。
 * flagsChanged：单按修饰键也调，keycode 是那个修饰键，text 为 NULL，按下还是松开由 Swift
 * 比较前后的 modifierFlags 判断。
 */
/* sotty_key_s: size 32, align 8; action 0, mods 4, consumed_mods 8, keycode 12, text 16,
 * unshifted_codepoint 24, composing 28 */
typedef struct {
    uint8_t action; /* sotty_action_e */
    uint32_t mods;
    uint32_t consumed_mods;
    uint16_t keycode;
    const char *text;
    uint32_t unshifted_codepoint;
    bool composing;
} sotty_key_s;

/* 返回是否处理了。第 1 阶段窗口在就返回 true。 */
bool sotty_window_key(sotty_window_t win, const sotty_key_s *key);
/* ABI 29：仅在终端 view 是 firstResponder 时，于 performKeyEquivalent 中调用。
 * 只处理带 Command 的 press/repeat；未绑定返回 false，且不向 PTY 写入。命中返回 true，
 * 执行或吞掉（不可用/不允许重复）这次事件，Swift 不得再交给菜单或 keyDown。
 * composing 原样传入：普通应用命令可执行；兼容文字编辑映射交还输入法。
 * 功能键/字符转换与 sotty_window_key 相同；该调用可同步产生窗口效果，返回后不再用旧窗口句柄。
 * 无副作用的拒绝也返回 false（无效句柄/输入、非 Command、release）。 */
bool sotty_window_perform_key_equivalent(sotty_window_t win, const sotty_key_s *key);


/*
 * 输入法的预编辑（setMarkedText:selectedRange:replacementRange:）。text 是 marked text 的
 * UTF-8，NULL 或空串表示没有预编辑（清掉）；unmarkText 里调 (win, NULL, 0, 0)。
 * sel_location、sel_length 原样传 selectedRange（UTF-16 单位），Rust 换成字节偏移：越界的
 * 截到末尾（原生拼音会给越界的值），location 是 NSNotFound 时插入点在末尾，落在代理对中间的
 * 往前取整。起止相同是插入点，不同是输入法选中的分句（画粗下划线，插入点在分句末尾）。
 * replacementRange 不传：终端里没有可以让输入法替换的已提交文本。
 * text 不是 UTF-8 时 warn，当作清掉。
 */
void sotty_window_ime_preedit(sotty_window_t win, const char *text, uint64_t sel_location,
                             uint64_t sel_length);
/*
 * 输入法提交文字：组字结束时的 insertText:，以及不在 keyDown 里的 insertText:（表情符号与
 * 符号面板、听写）。keyDown 里不组字时的 insertText 走 sotty_window_key 的 text，不调这里。
 * Rust 先清掉预编辑，把视口滚到底，再把文字的字节原样写给活动 pane：不当作按键，不走快捷键，
 * 也不按粘贴处理（不加 bracketed paste）。所以文字里的换行就是回车，shell 会执行这一行；
 * Ghostty 也是原样发（765ea37a 的 src/input/key_encode.zig：legacy 和 kitty 都直接写
 * UTF-8，197-200、549；文字里有控制字符或者开着 report_all 时 kitty 走的是 225-232，没有对应
 * 键的纯文字事件同样原样写出）。
 * NULL、空串、不是 UTF-8 时什么也不做。
 *
 * 这两个函数和别的输入一样：可以在效果回调里调（效果排在队尾，不嵌套派发），不能在同步回调
 * （clipboard_*）里调。
 */
void sotty_window_ime_commit(sotty_window_t win, const char *text);

/*
 * 一次按键开始了。keyDown 里在 KeyTranslation 之后、interpretKeyEvents 之前调，
 * KeyTranslation 给不出字段、直接 return 的按键不调。flagsChanged 只在 fn 按下时调（keyCode
 * 为 0x3F，即 kVK_Function，地球键也是它；并且 modifierFlags 含 .function）：听写从这里开始。
 * 别的修饰键的按下和松开、松开 fn 都不调。现在只用来结束 IME_CANCEL 之后的屏蔽（见
 * IME_CANCEL），不交给终端。
 */
void sotty_window_key_began(sotty_window_t win);

typedef enum {
    SOTTY_MOUSE_RELEASE = 0,
    SOTTY_MOUSE_PRESS = 1,
} sotty_mouse_state_e;

/*
 * 坐标一律是点，原点在 view 左上角，y 向下；Rust 乘 scale。
 * button 是 NSEvent.buttonNumber：0 左、1 右、2 中、3 后退、4 前进，其余忽略。
 * click_count 是 NSEvent.clickCount，只看按下的；不知道时传 0，Rust 自己数。
 */
void sotty_window_mouse_button(sotty_window_t win, uint8_t state, uint8_t button, uint32_t mods,
                              double x, double y, uint8_t click_count);
/* 不到 1 像素的移动 Rust 丢掉。 */
void sotty_window_mouse_move(sotty_window_t win, double x, double y, uint32_t mods);
/* 指针离开 view（mouseExited:）。 */
void sotty_window_mouse_exit(sotty_window_t win);

/*
 * 拖放：东西拖到 view 上松开（performDragOperation:）。x、y 是松开的位置，和鼠标函数一样。
 * Rust 粘进落点下面的 pane（落在分隔线、tab 栏、网格外时是焦点 pane，落在别的 tab 的标签上
 * 也是当前 tab 的），不改焦点；和 ⌘V 一样，窗口上开着确认、或者那个 pane 已经退出时不粘。
 * 返回粘了没有（有风险、挂上了确认也算 true），performDragOperation 照它返回。
 * - Swift 注册 .fileURL 和 .string。draggingEntered/Updated 只在 pasteboard 里有其中一种时
 *   返回 .copy，否则返回 []（指针不显示可以放）。
 * - 有文件 URL 就只交文件（Finder 拖文件时也带文字），用 readObjects(forClasses: [NSURL.self],
 *   options: [.urlReadingFileURLsOnly: true]) 取，一次交完：sotty_window_drop_files。
 * - 没有文件 URL、有文字时交第一项文字（别的 app 里选中的文字、浏览器拖出来的链接）：
 *   sotty_window_drop_text。
 * - 第一版不收：只有图片数据的（从浏览器拖一张图）和 file promise（Mail 附件、照片、截图
 *   缩略图）。performDragOperation 返回 false。
 * - 就地改名的输入框开着时，拖到它上面的由 NSTextField 自己接，不经过这里。
 */
/* paths 是 count 个以 \0 结尾的文件系统路径（URL.withUnsafeFileSystemRepresentation），数组和
 * 字符串只在调用期间有效，Rust 当场拷走。粘贴的是转义后的路径，用空格分隔，和 Finder 复制
 * 文件后粘贴一样：空格和 shell 的特殊字符前加反斜杠；有控制字符、双向控制符或者不是 UTF-8 的
 * 写成 $'…'（只保证 POSIX 类 shell：bash、zsh、ksh）。整批收或者整批不收：超过 1024 个，或者
 * 有一个是 NULL、空串、长度达到 PATH_MAX、不是绝对路径时一个都不粘，返回 false，只记一条
 * debug（只记个数）。少粘一个参数，后面接 rm、mv 时看不出来。 */
bool sotty_window_drop_files(sotty_window_t win, double x, double y, const char *const *paths,
                            size_t count);
/* text 是 UTF-8（不是的话不粘，记 warn），只在调用期间有效。和粘贴一样处理：开着 bracketed
 * paste 时包起来；没开、内容又有风险（多行等）时先挂确认 sheet。 */
bool sotty_window_drop_text(sotty_window_t win, double x, double y, const char *text);

/*
 * tab 和 pane 的拖放（第 2 步，macos-shell.md）。tab 条、侧栏归 Rust 画，点、右键、改名、在
 * tab 条里拖动排序都经 sotty_window_mouse_* 交给 Rust，Swift 不用分辨点在了哪里。下面这些都只在
 * 主线程上调，不能在同步回调里调（效果回调里可以）。id 是 TABS_CHANGED 里的编号；id 已经不在
 * 列表里时什么也不做，记 debug。调用里改了的 tab 列表在这次调用返回前就发出新的 TABS_CHANGED。
 *
 * 跨窗口的拖动走系统的拖动会话：源窗口收到 BEGIN_TAB_DRAG 或 BEGIN_PANE_DRAG 时开会话，
 * pasteboard 里只放编号。拖的是哪个 tab、哪个 pane，Rust 从这两个效果起记着，到
 * sotty_window_drag_end 为止。目标窗口这一侧：
 *   draggingEntered、draggingUpdated：sotty_window_drop_hover，没有 SOTTY_DROP_ACCEPT 时返回 []，否则
 *   .move；有 SOTTY_DROP_HIDE_IMAGE 时藏起拖动图像，没有时显示；
 *   draggingExited：sotty_window_drop_exit；
 *   performDragOperation：sotty_window_drop_perform，原样返回它的结果。
 * 源窗口这一侧：draggingSession(_:endedAt:operation:) 里调 sotty_window_drag_end，所有结局都调。会话的
 * animatesToDestination 关掉：松手时 Rust 当场画出结果，不要图像飞过去的动画。
 * 窗口里的拖动只有 tab 条里排序不开会话，由 sotty_window_mouse_* 处理。拖 pane 从一开始就是会话，
 * 源窗口自己也是目标窗口（同一个 tab 里重排 pane、拖到自己的 tab 条上）。
 */
#define SOTTY_DROP_TAB 0  /* 拖的是 BEGIN_TAB_DRAG 的 tab */
#define SOTTY_DROP_PANE 1 /* 拖的是 BEGIN_PANE_DRAG 的 pane */

/* sotty_window_drop_hover 的返回值，按位或。0 是不收。 */
#define SOTTY_DROP_ACCEPT 1     /* 收：draggingUpdated 返回 .move */
#define SOTTY_DROP_HIDE_IMAGE 2 /* 指针在 tab 条上：Rust 在指针处画被拖的 tab（拖 pane 时画成一个带
                               * pane 标题的 tab），Swift 藏起系统的拖动图像。只和 ACCEPT 一起出现 */

/* 切到这个 tab，和用户点了它一样（点了 agent 的通知、无障碍的 press）。 */
void sotty_tab_select(sotty_window_t win, uint64_t id);
/* 拖动中指针在 win 上。x、y 和 sotty_window_mouse_move 是同一个坐标系（pt，view 左上角为原点）。
 * kind 是 SOTTY_DROP_*。返回 SOTTY_DROP_* 标志位，0 是不收。Rust 在 win 上画松手以后的样子（"提示"）：
 * - 指针在 tab 条上：TAB、PANE 都收，带 SOTTY_DROP_HIDE_IMAGE。指针在哪一格，Rust 就在那里让出一格、
 *   画虚线框；被拖的 tab 在 win 里时它原位收起，落在它前后那一格就是不动。
 *   侧栏分组时按组找落点：指针在哪个组里，就在那个组里让出一行；指针在收起的组的标题上时标题
 *   高亮，不让空位。
 * - 指针在 pane 上：在 pane 上铺一层新内容要占的那一半（半透明强调色、圆角边框）。
 *   - TAB：任何窗口里看得见的 pane 都收，按离指针最近的边分（没有中间区）。源窗口这时显示的是
 *     相邻的 tab，也收；源窗口只有被拖的这一个 tab 时不收。
 *   - PANE：只收源窗口当前 tab 里的别的 pane：离边不到三分之一就分到那一边，中间区是两个 pane
 *     换位置。拖到自己身上不收。别的窗口的 pane 不收（下一阶段再开）。
 *   - 目标 tab 放大（zoom）着时 pane 上都不收（tab 条照收）。分完以后哪一边放不下最小尺寸，那条边
 *     不算；四条边都不行就不收。
 * - 指针在分隔线、留白、标题栏这些不在 tab 条也不在 pane 上的地方：取离指针最近的 pane，再按上面的
 *   规则。
 * win 正在关、win 上挂着 sheet（发了 SHOW_DIALOG、还没回报）、kind 不认识、或者 kind 和正在拖的
 * 东西对不上（没有 BEGIN_TAB_DRAG 就问 TAB）时也是 0。返回 0 时清掉 win 的提示。
 * 指针在 tab 条两端 24 pt 以内、tab 条又滚得动时，Rust 按时间自己滚（拖动排序时也一样），滚动期间
 * 照常发 REQUEST_FRAME；落点按滚过以后的位置算。调得多频繁都可以（AppKit 在指针不动时也定期调
 * draggingUpdated），落点没变时不重画。这次调用只会发 REQUEST_FRAME。 */
uint32_t sotty_window_drop_hover(sotty_window_t win, double x, double y, uint8_t kind);
/* 拖动离开了 win（draggingExited）：清掉 win 的提示，停下自动滚动。没有提示时什么也不做。 */
void sotty_window_drop_exit(sotty_window_t win);
/* 拖动会话结束了（源窗口的 draggingSession(_:endedAt:operation:)）。win 是源窗口，所有结局都调：
 * 放下了、取消了、松在所有窗口外面（可以紧跟在 sotty_tab_move_to_new_window 后面调）。Swift 没开
 * 会话时就在 BEGIN_TAB_DRAG、BEGIN_PANE_DRAG 的效果回调里调，也合法。作用：
 * - 源窗口：被拖的 tab 不再收起或画淡，清掉 tab 条和侧栏上的按下、拖动排序和悬停状态；拖出时切到
 *   了相邻的 tab、被拖的 tab 还在源窗口里（取消了，或者放回了自己的 tab 条）时切回它；刚调过
 *   sotty_tab_move_to_new_window 的不切回（它等新窗口建好才挪走）；
 * - 所有窗口：清掉提示、停下自动滚动（取消时 AppKit 不一定先给目标窗口发 draggingExited）；
 * - 忘掉正在拖的 tab 或 pane。
 * 兜底：漏调了的话，源窗口下一次 sotty_window_mouse_button 按下时 Rust 自己清。源窗口在拖动中被
 * free 了（tab 挪走以后它空了，收到过 CLOSE_WINDOW）就不调：收起跟着窗口释放，sotty_window_free
 * 清掉所有窗口的提示和自动滚动，并忘掉正在拖的 tab 或 pane。没在拖时什么也不做。 */
void sotty_window_drag_end(sotty_window_t win);
/* 拖动会话在 win 上松手（performDragOperation）：按松手的位置做 sotty_window_drop_hover 描述的那件事，
 * 返回值原样交给 performDragOperation。Swift 不用先调 drop_hover，Rust 按 x、y 自己再算一次。
 * - tab 条上，TAB：挪进 win 的那一格。从别的窗口挪来的成为 win 的活动 tab；同一个窗口里挪时活动
 *   tab 不变。
 * - tab 条上，PANE：从它的 tab 里拆出来，成为 win 那一格的新 tab，新 tab 成为活动 tab，焦点在这个
 *   pane 上；原来的 tab 的焦点照关 pane 的规则交给相邻的 pane。pane 是它的 tab 里唯一的 pane 时
 *   整个 tab 挪过去。
 * - 侧栏分组时，TAB 和 PANE 都放进落点那个组：插在让出的那一行，落在收起的组的标题上时排在这个组
 *   的最后。和它本来该在的组不同时，记住它被放进了这个组（和在侧栏里拖动排序一样）。
 * - pane 上，TAB：tab 的整棵分屏树分进目标 pane 的那一边，tab 本身消失；目标 tab 成为活动 tab，
 *   焦点在挪进来的那棵树原来的焦点 pane 上。
 * - pane 上，PANE：从原位拿下来（兄弟占满原位），再分进目标 pane 的那一边；中间区是两个 pane 换
 *   位置，两边大小不变。焦点在被拖的 pane 上。
 * PTY 不重启，分完以后各 pane 照常收到新的尺寸。清掉 win 的提示。别的窗口因此空了时，那个窗口收到
 * CLOSE_WINDOW（可能在这次调用的派发里，带它的 win_ud），不问：什么也没关。
 * drop_hover 会返回 0 的情况（包括 tab 或 pane 已经不在了），什么也不做，返回 false，记 debug。
 * 挂着 sheet 时不收：确认框（例如 "Close window?"）确认以后会连刚挪进来的内容一起关掉，而里面
 * 的任务用户没被问过。之后照常由源窗口调 sotty_window_drag_end。 */
bool sotty_window_drop_perform(sotty_window_t win, double x, double y, uint8_t kind);
/* tab 拖出窗口、松在所有终端窗口外面：开一个新窗口放它。win 是 tab 现在所在的窗口。在这次调用里
 * 发 NEW_WINDOW（data.id 是 seed），Swift 照常排到下一轮 run loop 建窗口、把 seed 传回。
 * tab 在新窗口第一次定下网格之前一直留在 win 里（还在 TABS_CHANGED 的列表里，tab 条上照拖动时
 * 那样收起），那时挪过去，成为新窗口唯一的 tab；win 空了发 CLOSE_WINDOW。新窗口没来（建不了、
 * 定下网格之前就关了、10 s 内没来建）时 tab 在 win 的 tab 条上重新露出来。这期间 tab 被关掉或者被挪出了 win，新窗口就开一个
 * 工作目录在主目录的 tab。什么也不做（不发 NEW_WINDOW，记 debug）：tab 不在 win 里；win 正在
 * 关；tab 是 win 唯一的 tab（窗口也不跟着动）；这个 tab 已经有一个还没建出来的新窗口在等。 */
void sotty_tab_move_to_new_window(sotty_window_t win, uint64_t tab);

#define SOTTY_SCROLL_PRECISE 1 /* hasPreciseScrollingDeltas */

/*
 * 滚动：dx、dy 是 scrollingDeltaX/Y。精确滚动（触控板）时是点，Rust 乘 scale；否则是格数。
 * x、y 是这时指针的位置（点），滚哪个 pane 看它。phase、momentum_phase 是 NSEvent 的
 * phase、momentumPhase 原值，第 1 阶段 Rust 不用。
 */
void sotty_window_scroll(sotty_window_t win, double x, double y, double dx, double dy,
                        uint8_t flags, uint8_t phase, uint8_t momentum_phase, uint32_t mods);

/* ---- 菜单和命令 ---------------------------------------------------------------------- */

/* 释放 Rust 分配的字符串（sotty_app_menu_spec、sotty_window_selection_text、
 * sotty_window_visible_text、sotty_window_restorable_state、sotty_config_open、sotty_config_event
 * 的返回值），原样传回 ptr 和
 * len。{NULL, 0} 什么也不做。任意线程，任何回调里都可以调。拿错了的后果见上面"字符串"一节：
 * debug 构建当场中止，release 构建不查。 */
void sotty_string_free(sotty_string_s s);

/*
 * 菜单栏的 JSON（UTF-8），用完调 sotty_string_free。sotty_app_new 之后、建菜单时（
 * applicationWillFinishLaunching）调一次；SHORTCUTS_CHANGED 后重新读取。
 * {
 *   "app_name": "Sotty",
 *   "native_edit_commands": {"copy": <id>, "paste": <id>, "select_all": <id>},
 *       原生文本框的编辑命令身份，不得按用户修改后的快捷键猜测操作。
 *   "app_items": [<item>…],              应用菜单里 About 下面那组，空就不加这组和分隔线
 *   "quit": {"id": 40, "shortcut": <shortcut> 或 null},   标题由 Swift 拼成 "Quit Sotty"
 *   "restart": {"id": <命令号>, "shortcut": <shortcut> 或 null},        （ABI 28）见下
 *   "menus": [{"title": "Shell", "role": "normal" 或 "window", "items": [<item>…]}, …]
 * }
 * <item>：
 *   {"kind": "command", "id": 3, "title": "New Tab", "shortcut": <shortcut> 或 null}
 *   {"kind": "separator"}
 *   {"kind": "text_edit", "action": "undo" 或 "redo", "title": "Undo", "shortcut": <shortcut> 或 null}
 *       发给正在编辑文字的输入框（就地改名），不走 sotty_app_command。
 *   {"kind": "submenu", "title": "Group Tabs", "items": [<item>…]}
 *       只有一层：items 里只有 command 和 separator，没有 submenu 和 text_edit。不带 enabled 和
 *       勾选：子项和别的 command 项一样，在 validateMenuItem: 里问 Rust 能不能用、打不打勾。
 *       子项里至少一项能用时父项能用，否则父项变灰；AppKit 里怎么做到由 Swift 定。
 * <shortcut>：{"key": "T", "shift": true, "option": false, "control": false}。⌘ 总是带着：不带 ⌘
 *   的快捷键（Shift+PageUp）不放进菜单，由 sotty_window_key 匹配。key 是一个字符，带 Shift 的
 *   字母已经是大写、带 Shift 的符号已经是 Shift 之后的字符（"{"），原样设成 keyEquivalent，
 *   不要转小写；方向键、翻页键是 AppKit 的功能键码位（U+F700 等）。
 * 标题按 AGENTS.md 的 HIG title-style 写，Swift 原样用。
 * restart：Swift 在应用菜单里 Quit 的上面加一项，标题拼成 "Restart Sotty"，和 Quit 之间不加分隔线。
 *   没有这个键时不加这一项（Rust 现在一直给）。能不能用照常问 sotty_app_validate_command，选中照常走
 *   sotty_app_command / sotty_window_command。角落按钮走同一条命令。确认和退出见 QUIT_RELAUNCH。
 *
 * JSON 里没有系统自己的项，Swift 用 AppKit 的标准 action 自己加，标题同样是 title-style：
 *   应用菜单的 About Sotty（orderFrontStandardAboutPanel:）、Services（NSApp.servicesMenu）、
 *   Hide Sotty（hide:，⌘H）、Hide Others（hideOtherApplications:，⌥⌘H）、Show All
 *   （unhideAllApplications:）；role 为 window 的菜单前面的 Minimize（performMiniaturize:，⌘M）、
 *   Zoom（performZoom:），后面的 Bring All to Front（arrangeInFront:），以及 AppKit 维护的窗口
 *   列表（设成 NSApp.windowsMenu）。以后 JSON 里出现了这些项，也照普通的 command 项处理。
 * Enter Full Screen 不是系统项：它是 Sotty 的命令（View 菜单，⌃⌘F，标题随状态变），在 JSON 里，
 *   走 sotty_window_command，Rust 发 TOGGLE_FULLSCREEN。【未验证】AppKit 会不会在 View 菜单里再自动
 *   加一个 Enter Full Screen（sotty-shell.md 手动清单里的待验证项）；重复的话 Swift 在
 *   NSApplication 启动前把 UserDefaults 的 NSFullScreenMenuItemEverywhere 设成 false。
 *
 * 怎么建（只差 Shift 的项严格匹配、编辑文字时的快捷键）见 docs/design/macos-shell.md §3
 * 第四组，照 sotty-platform 的 macos/menu.rs。
 *
 * 终端视图优先调用 sotty_window_perform_key_equivalent，支持同一命令的备用 Command 组合。
 * Settings 和原生文本框不调用该入口，保留 responder 的原生编辑行为。
 */
sotty_string_s sotty_app_menu_spec(sotty_app_t app);

typedef enum {
    SOTTY_COMMAND_DONE = 0,             /* 交给 Rust 了，或者这次不执行 */
    SOTTY_COMMAND_CLOSE_KEY_WINDOW = 1, /* Swift 关掉 key window（performClose:） */
} sotty_command_e;

/*
 * 菜单栏的命令项被选中（点击或者快捷键），responder chain 上没有终端窗口的时候（Settings 或
 * About 是 key、没有窗口、Dock 菜单）。终端窗口接住的命令走 sotty_window_command。
 * id 是 JSON 里的 id；repeat 是按住快捷键产生的自动重复（NSApp.currentEvent 是 keyDown 且
 * isARepeat）。
 * 命令分 app 的（New Window、Settings…、Reload Configuration、Quit、Restart Sotty、字号的三项、
 * Group Tabs 的三项）和窗口的（其余）。这里 app 的命令照常执行；窗口的命令一律按"在别处"处理：Close 返回
 * CLOSE_KEY_WINDOW（⌘W 关在前面的那个窗口），其余不执行。没有窗口时 New Tab 开一个新窗口
 * （NEW_WINDOW）。key_window_elsewhere 不再使用（ABI 11 起），传什么都一样。
 * 只往队列里发消息，任何回调里都可以调；命令在下一次 tick 执行，执行前 Rust 按自己的状态
 * 再查一次能不能用、自动重复要不要执行。
 */
uint8_t sotty_app_command(sotty_app_t app, uint32_t id, bool repeat, bool key_window_elsewhere);

/*
 * validateMenuItem: 里调，返回这一项能不能用，规则同 sotty_app_command（窗口的命令除了
 * Close 和没有窗口时的 New Tab 都是 false）。key_window_elsewhere 不再使用。*title 写入随状态变
 * 的标题（Hide Sidebar / Show Sidebar、Enter Full Screen / Exit Full Screen），{NULL, 0} 表示
 * 用 JSON 里的标题；和现在显示的不同时 Swift 才 setTitle:。*title 是借用的：只在这次调用返回
 * 后、下一次调用任何 sotty_* 之前有效（不是整个 run loop 周期），Swift 当场拷成 String，不要
 * sotty_string_free。不认识的 id 返回 false，*title 是 {NULL, 0}。
 * *checked 写入这一项要不要打勾（现在只有 Group Tabs 的三项会勾当前的分组方式），总是写入：
 * 不能勾的项、不认识的 id 都写 false。Swift 每次都设 item.state = checked ? .on : .off。title 和
 * checked 都可以是 NULL，是 NULL 就不写。
 * 要查 Rust 的状态（会锁活动 pane 的内核看有没有选区）：效果回调里可以调，同步回调里不行。
 */
bool sotty_app_validate_command(sotty_app_t app, uint32_t id, bool key_window_elsewhere,
                               sotty_string_s *title, bool *checked);

/* 终端窗口在 responder chain 上接住的菜单命令。规则同 sotty_app_command，只是命令作用在这个
 * 窗口上（tab 数、活动 pane 的选区、侧栏、全屏都读它的）；app 的命令照常执行，所以窗口可以把
 * 所有命令都转过来，不用自己分。不会返回 CLOSE_KEY_WINDOW。窗口在命令执行前关了，Rust 丢掉。 */
uint8_t sotty_window_command(sotty_window_t win, uint32_t id, bool repeat);
/* 终端窗口的 validateMenuItem:。规则同 sotty_app_validate_command，按这个窗口求值。 */
bool sotty_window_validate_command(sotty_window_t win, uint32_t id, sotty_string_s *title,
                                  bool *checked);

/* 右键菜单（POPUP_MENU）的项被选中。只往队列里发消息，任何回调里都可以调，窗口释放以后也
 * 可以。作用在弹菜单时点的 tab 或网格上；那个 tab 已经关了、窗口已经不在了时 Rust 丢掉。 */
void sotty_app_context_command(sotty_app_t app, uint32_t id);

/* OPEN_TEXT_EDITOR 没打开，或者 SETTINGS_FAILED 弹不到 Settings 窗口上：弹 "Sotty couldn't
 * open the settings file."，正文是 reason。弹在 key 的终端窗口上（Settings 窗口这类不算）；
 * 没有时弹在第一个没在关的终端窗口上，一个都没有时等下一个窗口出来再弹。Settings 窗口显示着时
 * 外壳自己在它上面弹，不调这个。只在主线程调；只往队列里发消息，任何回调里都可以调，下一次
 * tick 处理。reason 是以 \0 结尾的 UTF-8，只在这次调用期间有效；它原样显示给用户（可能带路径，
 * Rust 不写进日志）。不是合法 UTF-8 的字节换成 U+FFFD；NULL 换成一句通用的话。 */
void sotty_app_settings_failed(sotty_app_t app, const char *reason);

/* 就地编辑结束了（BEGIN_INLINE_EDIT 的 id）：提交时 text 是输入框里的 UTF-8（可以是空串），
 * 取消时是 NULL。每次编辑报一次。只往队列里发消息，任何回调里都可以调，窗口释放以后也可以
 * （Rust 丢掉，记 debug）；挂不上输入框时就在 BEGIN_INLINE_EDIT 的效果回调里按取消报。text
 * 不是 UTF-8 时按取消。 */
void sotty_inline_edit_ended(sotty_app_t app, uint64_t id, const char *text);

/* ---- 文本查询 ------------------------------------------------------------------------ */

/*
 * Services 和无障碍用，查的是活动 pane。返回的字符串 Rust 分配，用完调 sotty_string_free；
 * 没有时是 {NULL, 0}。效果回调里可以调，同步回调里不行。
 * - has_selection：读上一帧画出来的快照里有没有选区，不拼文字，也不拿内核的锁（validRequestor
 *   会在主线程上频繁地问）。所以最多落后一帧；选区整个滚出了屏幕时是 false（快照里的选区只算
 *   屏幕上的部分）；窗口没在画时停在最后画的那一帧。只选中了空白时是 true，selection_text
 *   却是 {NULL, 0}。菜单的 Copy 能不能点不走这里，仍然看内核。
 * - selection_text：选区的文字（writeSelectionToPasteboard）。拿着活动 pane 的内核锁拼选区
 *   文字（和 ⌘C 是同一条路径），选区越大拿锁越久。【实测，release 构建，2026-10-22，机器负载
 *   7.5–8.7】选中整个视口：200x50 约 0.1 ms，1000x300 约 0.9 ms；Select All 加满回滚
 *   （上限 10 MiB 时量的）：200x50 约 2.4 ms（1.1 MB），1000x300 带组合字符约 3.6 ms（1.5 MB）。
 *   默认上限现在是 50 MiB，【推断】回滚写满时约是这里的 5 倍，压着的页还要先解开。
 * - visible_text：屏幕上看得到的文字，行之间是 \n，行尾的空格去掉（accessibilityValue）。读的是
 *   上一帧画出来的快照，不拿终端内核的锁，所以不挡 PTY 线程。正在画这一帧时是 {NULL, 0}
 *   （AppKit 不会在画的时候问，只是兜底）。耗时【实测，release 构建，2026-10-22，两次测量，
 *   低的是取 20 次里最快的，高的是在机器负载 7.5–8.7 时量的】：200x50 约 12–35 µs；1000x300
 *   约 0.24–0.51 ms（300 KB），每 10 格一个组合字符时约 0.30–0.44 ms（360 KB）。主线程上调，
 *   频繁问时 Swift 自己限频。
 * 选区可能有密码之类，Swift 不要写进日志。
 */
bool sotty_window_has_selection(sotty_window_t win);
sotty_string_s sotty_window_selection_text(sotty_window_t win);
/* A2 以后 Swift 改用 sotty_window_a11y_view，A4（分屏）时删掉（sotty-f6 定）。 */
sotty_string_s sotty_window_visible_text(sotty_window_t win);

/*
 * 查找栏（S1，效果见 SOTTY_EFFECT_FIND_SHOW）。都只在主线程调，效果回调里可以调，同步回调里不行。
 * 查找栏没开时 Rust 丢掉这几个调用。
 * - find_query：输入框的文字或者 Match Case 开关变了（每次编辑都调）。text 是以 \0 结尾的 UTF-8，
 *   只在这次调用期间有效，可能是用户的输入，不要写进日志。输入框里有没确认的字（hasMarkedText）时
 *   不调，确认以后再调。只记下来交给后台扫，结果以 FIND_STATUS 送到。空串清掉匹配和高亮。
 * - find_step：查找栏里的 Return（backward false）、Shift-Return（true），以及栏上的 Previous
 *   Match、Next Match 按钮。往新（往下）是下一个，到头循环。菜单的 ⌘G、⇧⌘G 走 sotty_window_command。
 * - find_close：焦点在查找栏里时的 Esc、Close 按钮。Rust 收起高亮，把当前匹配设成选区（只含空白的
 *   不设），再发 FIND_HIDE；Swift 不自己收起，等 FIND_HIDE。焦点在终端 view 上时，Esc 照常交给
 *   sotty_window_key：查找栏开着时，Rust 把不带修饰键的 Esc 当成 find_close，不交给终端程序；
 *   查找栏关着、或者带修饰键时，照常交给程序。拖着 tab 时 Esc 先取消拖动。
 * - find_bar_rect：查找栏现在实际占的矩形（pt，原点在 view 左上角，伸出 FIND_FRAME 区域的部分也
 *   算）。每次放好查找栏（收到 FIND_FRAME 以后、自己改了宽度以后）调一次；NULL 表示不挡。Rust 跳到
 *   匹配时让当前项不落在这块下面（alt screen 没有历史可滚，挡住就挡住）。
 */
void sotty_window_find_query(sotty_window_t win, const char *text, bool case_sensitive);
void sotty_window_find_step(sotty_window_t win, bool backward);
void sotty_window_find_close(sotty_window_t win);
void sotty_window_find_bar_rect(sotty_window_t win, const sotty_rect_s *rect);

/*
 * 无障碍（docs/design/macos-accessibility.md §2）。下标都是 text 里的 UTF-16 下标（NSRange 的单位）。
 * 坐标都是点，原点在 view 左上角，y 向下，和鼠标一样：网格的 padding、tab 栏、分屏时 pane 的位置
 * 都已经算在里面，backing scale 由 Rust 换算。
 * 只能在主线程调。效果回调里可以调；宿主的同步回调（clipboard_*）里不能调：debug 构建 panic，
 * release 构建返回 false（和别的 sotty_* 一样）。
 * pane 现在只能是 SOTTY_PANE_ACTIVE（活动 tab 的焦点 pane），别的值返回 false；分屏（A4）时给 pane 的
 * 编号。pane 的编号从 0 起，所以"活动 pane"用最大值。
 * 读的都是那个 pane 上一帧画出来的快照（和 visible_text 同一份），不拿内核的锁。
 */
#define SOTTY_PANE_ACTIVE UINT64_MAX

/* sotty_a11y_view_s: size 48, align 8; text 0, stamp 16, cursor 24, sel_location 32, sel_length 40 */
typedef struct {
    /* 可见文本：和 sotty_window_visible_text 一样，只是光标那一行的行尾空白保留到光标为止。Rust
     * 分配，用完调 sotty_string_free；视口是 0 行时是 {NULL, 0}。可能有密码之类，不要写进日志。 */
    sotty_string_s text;
    /* 快照的编号，不透明：快照每刷新一次（新输出、滚动视口、改尺寸、换 pane，不管有没有新的写入）
     * 都换新的。range_rect、index_at 带上它，对不上就返回 false。 */
    uint64_t stamp;
    /* 光标；藏起来（DECTCEM）或者不在视口里时是 UINT64_MAX。 */
    uint64_t cursor;
    /* 选区，截在视口里；没有选区时 sel_location 是 UINT64_MAX、sel_length 是 0。矩形选区给的是从
     * 起点到终点的连续范围，确切的文字仍然用 selection_text。 */
    uint64_t sel_location;
    uint64_t sel_length;
} sotty_a11y_view_s;

/* 文本、光标和选区，出自同一份快照。没有这个 pane、快照正借给渲染端（只是兜底）、out 是 NULL 时
 * 返回 false，*out 不动。 */
bool sotty_window_a11y_view(sotty_window_t win, uint64_t pane, sotty_a11y_view_s *out);
/* [loc, loc + len) 盖住的格子的外框（宽字符两格；下标落在 surrogate pair 或 cluster 中间时算整个
 * 字符；几行时是并集；包含行尾的 \n 时算上文字后面那一格）。len 为 0 时是 loc 那一格（插入点）：
 * loc 可以等于 text 的长度（光标在文本末尾），末尾本身不算超出。stamp 对不上、loc + len 超出 text
 * 的长度、这个 pane 不在屏幕上（放大时被藏起来）时返回 false。 */
bool sotty_window_a11y_range_rect(sotty_window_t win, uint64_t pane, uint64_t stamp, uint64_t loc,
                                 uint64_t len, sotty_rect_s *out);
/* 一点落在 text 的哪个下标上：网格外的点贴到最近的格子；一行文字后面的格子给行尾（\n 的位置）；
 * 宽字符的占位格给那个字符。stamp 对不上、坐标不是有限数时返回 false。 */
bool sotty_window_a11y_index_at(sotty_window_t win, uint64_t pane, uint64_t stamp, double x,
                               double y, uint64_t *index);

/* ---- 无障碍：tab 条和侧栏（A2b，macos-accessibility.md §7.2） ---------------------------- */

/*
 * tab 条和侧栏由 Rust 画在这个 view 里，VoiceOver 要的元素由 Swift 照 sotty_window_a11y_chrome
 * 建，动作经 sotty_window_a11y_perform 交回 Rust。坐标都是点，原点在 view 左上角，y 向下，和
 * sotty_window_mouse_move、sotty_window_a11y_range_rect 一样；矩形写成 [x, y, w, h]。
 */

/* chrome 上的元素是哪一种：sotty_window_a11y_chrome 的 JSON 里 "kind" 就是这个数，
 * sotty_window_a11y_perform 原样传回来，两边只有这一套编号。加种类时只往后加；Swift 跳过不认识的。 */
#define SOTTY_A11Y_ITEM_TAB 0            /* tab */
#define SOTTY_A11Y_ITEM_GROUP 1          /* 侧栏的组标题，或者 tab 在上方时的组标签 */
#define SOTTY_A11Y_ITEM_NEW_TAB 2        /* 加号 */
#define SOTTY_A11Y_ITEM_SIDEBAR_TOGGLE 3 /* 侧栏开关 */
#define SOTTY_A11Y_ITEM_GROUP_MENU 4     /* 侧栏节标题那一行的分组按钮 */
#define SOTTY_A11Y_ITEM_TAKE_CONTROL 6   /* pane的收回控制按钮（ABI 30） */
#define SOTTY_A11Y_ITEM_RESTART 5        /* 角落里的重启按钮（ABI 28） */
#define SOTTY_A11Y_ITEM_SHARE 7          /* 角落里的共享图标，按下打开 Share to iPhone 面板（ABI 30） */

/*
 * chrome 上现在的元素。*out 是 UTF-8 的 JSON，Rust 分配，用完调 sotty_string_free：
 *   {"orientation": "horizontal" 或 "vertical",
 *    "bar": [x, y, w, h] 或 null,
 *    "grid": [x, y, w, h],
 *    "items": [
 *      {"kind": 3, "rect": […], "label": "Hide Sidebar"},
 *      {"kind": 2, "rect": […], "label": "New Tab"},
 *      {"kind": 4, "rect": […], "label": "Group Tabs", "value": "By Status"},
 *      {"kind": 1, "id": 3, "rect": […], "visible": true, "expanded": false,
 *       "label": "Needs Attention, 3 tabs, Waiting for you"},
 *      {"kind": 0, "id": 5, "rect": […], "visible": true}, …,
 *      {"kind": 5, "rect": […], "label": "Restart Sotty",
 *       "help": "Sotty 1.2 is installed. Restart to use it."}]}
 * - orientation：tab 在上方时 "horizontal"，在侧栏里时 "vertical"（侧栏收起时也是）。给容器的
 *   accessibilityOrientation 用。不认识的值当 "horizontal"。
 * - bar：整条 tab 栏，或者整条侧栏（含头部和节标题那一行）。侧栏收起时是 null：tab 都看不见，
 *   items 里没有 tab 和组，只有停在网格上方那一条里的开关和加号。容器的 frame 用它；是 null 时
 *   用 items 的外框。
 * - grid：终端区（所有 pane 和分隔线），TerminalView 的 AX frame 用它。
 * - items：按画出来的顺序。侧栏：头部的开关、加号（左右按画的位置），节标题那一行的分组按钮，然后
 *   一行一行的组标题和 tab。上方：组标签和 tab 从左往右，最后是加号。
 *   - 看不见、点不到的按钮（宽度为 0：放不下、侧栏正在滑、tab 在上方时的分组按钮）不列。
 *   - tab：id 是 TABS_CHANGED 里的编号。label、状态、选没选中都照 TABS_CHANGED，这里不重复。
 *     收起的组里藏起来的 tab 不列，当前 tab 除外（它跟在组标签后面画）。
 *     顺序：tab 的增删都在主线程的 sotty_* 调用里，调用返回前新的 TABS_CHANGED 已经派发（见
 *     TABS_CHANGED），所以在 sotty_* 调用之外查到的 tab，Swift 的模型里都有。在效果回调里查时，
 *     同一批的 TABS_CHANGED 可能还没到：Swift 在模型里找不到的 tab 跳过，不建元素，等下一次
 *     作废缓存后再取。
 *   - group：id 由 Rust 在这个组出现时发一个新号，号不重复用。组消失时（没有成员了、换了分组方式）
 *     这个号就作废，以后同一个组再出现时拿新号（所以 Rust 记着的只有现在有的组）。组按分组方式
 *     加组的 key 认：按状态时 key 是 Needs Attention、Working、Other 这三种；按项目时是项目根的
 *     路径，不在项目里的 tab 归 Other。所以换了分组方式就是别的组、别的 id（两种方式下的 Other
 *     也不同号）；项目目录改名、挪走以后路径变了，也是新的组、新的 id。Swift 按 id 复用元素。
 *     label 是 "组名, N tabs, 状态"：一个 tab 时 "1 tab"。状态只在组收起时有（画面上的组标签这时
 *     才显示状态：组里最急的状态，用 TABS_CHANGED 的 tooltip 第一行那句话），展开时只有前两段。
 *     组名是完整的，不跟着画面截断。expanded：没收起。
 *   - visible：tab 和 group 有。滚出了 tab 条或侧栏露出来的区域时为 false，rect 是滚过去的位置
 *     （在露出区外面），可以用 SOTTY_A11Y_SCROLL_TO_VISIBLE 滚进来。按钮一直是看得见的，不带这个键。
 *   - value：只有分组按钮有，是现在的分组方式的显示名："None"、"By Status"、"By Project"。
 *   - restart（ABI 28）：角落里的重启按钮，排在最后。装了新版本时才有（sotty_app_set_installed_version），
 *     侧栏收起时没有。help 是可选的键，现在只有它带：和它的 tooltip 一样，Swift 有就设
 *     accessibilityHelp。
 *   - 拖 tab 期间：系统拖动会话里被拖的 tab 列在原位；tab 条里拖动排序时也列在原位（松手前顺序
 *     没变）。
 * 只在被问时算，不派发效果，不改状态。Swift 在画完一帧以后作废缓存（和 sotty_window_a11y_view 一样），
 * 下次被问时再取；整份和上次一样时不重建元素、不发通知。spinner 在转时每帧都作废，每帧最多重取一次：
 * 50 个 tab 按项目分 5 组时一次约 31–35 µs，按状态分组约 25–30 µs（JSON 约 4 KB；release，隔开的 3 轮
 * 各取 50 次里最快的，开跑时 1 分钟负载低于 4；后台优先级下 51–99 µs，见 macos-accessibility.md §7.2）。
 * spinner 转动不改 JSON 的字节。解码比取贵，Swift 拿到的字节和上次一样时不再
 * 解码，没变化的帧只付取的这一份、两次 4 KB 的拷贝和一次比较，所以没有另加"结构变了才换"的编号。
 * 整份 JSON 都不要写进日志：组的 label 里有组名，按项目分组时是项目的文件夹名。
 * 和上面 sotty_window_a11y_* 一样：只在主线程调，效果回调里可以，宿主的同步回调（clipboard_*）里不行
 * （debug panic，release 返回 false）。win 不认识、正在关、out 是 NULL 时返回 false，*out 不动。
 */
bool sotty_window_a11y_chrome(sotty_window_t win, sotty_string_s *out);

typedef enum {
    /* tab：切过去（同 sotty_tab_select）。group：收起或展开（同点它）。new_tab：新 tab（同菜单的
     * New Tab）。sidebar_toggle：收起或展开侧栏（同菜单）。group_menu：在按钮下面弹分组菜单
     * （POPUP_MENU，同点它）。restart：同点它（RESTART 命令，同菜单的 Restart Sotty）。 */
    SOTTY_A11Y_PRESS = 0,
    /* 只有 tab：关掉，和点 × 一样：里面有任务在跑时先确认（SHOW_DIALOG）。 */
    SOTTY_A11Y_CLOSE = 1,
    /* tab：弹 tab 的右键菜单（POPUP_MENU），弹在 tab 的左下角，不切过去。group_menu：同 PRESS。
     * group 不支持：组标题和组标签上右键弹的是 tab 栏空白处的菜单，不是组自己的菜单。 */
    SOTTY_A11Y_SHOW_MENU = 2,
    /* tab、group：把 tab 条或侧栏滚到它整个露出来（和切到一个滚出去的 tab 时露出它一样；有滑动
     * 动画时照常发 REQUEST_FRAME）。不切 tab。已经看得见时什么也不做，返回 true。 */
    SOTTY_A11Y_SCROLL_TO_VISIBLE = 3,
} sotty_a11y_action_e;

/*
 * VoiceOver 对 chrome 上的一个元素做的动作。kind 是 SOTTY_A11Y_ITEM_*，id 是那一项的 id，按钮没有
 * id，传 0；action 是 sotty_a11y_action_e。按现在的 chrome 找：窗口挂着 sheet（SHOW_DIALOG 还没答，
 * 和拖放一样）、项已经不在了（tab 关了、组没了、按钮藏起来了）、kind 或 action 不认识、这一项不支持
 * 这个动作时什么也不做，返回 false，记 debug。和点了
 * 一样会派发效果（TABS_CHANGED、POPUP_MENU、SHOW_DIALOG……），收到以后照各自原来的规则处理：
 * POPUP_MENU 照常推迟到 sotty_* 返回以后再弹，不要在 accessibilityPerformPress 里直接弹；
 * SHOW_DIALOG 照常挂 sheet。只在主线程调，同步回调里不行；效果回调里可以（见开头的总规则：调回产生
 * 的效果排在队尾，由同一次派发接着取完）。找不到项时记的 debug 只有 kind、id、action。
 */
bool sotty_window_a11y_perform(sotty_window_t win, uint8_t kind, uint64_t id, uint8_t action);

/* ---- 会话恢复 ------------------------------------------------------------------------ */

/*
 * 会话恢复（session-restore.md）。恢复的内容是窗口、tab、pane 的结构，每个 pane 的工作目录，
 * 用户自己改的标题，侧栏里收起的组，以及 tab、pane 的对外编号。进程、屏幕内容、程序设的标题都
 * 不恢复，每个 pane 在原来的目录里开新的 shell。
 *
 * 这段数据是 JSON，UTF-8，带版本号，里面有路径，可能还有用户写的标题：Swift 只原样存、原样交回，
 * 不解析，也不要写进日志。
 */

/* [window] restore 的值。 */
typedef enum {
    SOTTY_RESTORE_SYSTEM = 0, /* 照系统设置：系统设置里勾了"退出应用时关闭窗口"（默认勾上）时，
                              * 正常退出以后不恢复；崩溃、强制退出以后恢复；重启电脑时按
                              * "重新登录时重新打开窗口"决定 */
    SOTTY_RESTORE_NEVER = 1,  /* 从不恢复：窗口的 isRestorable 设成 false，系统交回来的状态也不用 */
    SOTTY_RESTORE_ALWAYS = 2, /* 正常退出以后也恢复，不管系统设置里那一项：Swift 在
                              * applicationWillFinishLaunching 的最前面用 setVolatileDomain 把
                              * NSQuitAlwaysKeepsWindows = true 放进参数域，只在内存里，不写偏好
                              * 文件。不用注册域：用户在系统设置里改过那一项，全局域里就有这个键，
                              * 会盖掉注册域 */
} sotty_restore_e;
/* 返回 sotty_restore_e 的值。在 sotty_app_new 之后、applicationWillFinishLaunching 里读一次；以后改
 * 配置要到下一次启动才生效（Rust 也只认启动时读到的值）。 */
uint8_t sotty_app_restore_mode(sotty_app_t app);

/* encodeRestorableState(with:) 里调：win 现在要存的内容，Swift 原样存进 coder。用完调
 * sotty_string_free。返回 {NULL, 0}（这时什么也不存）的情况：restore 是 never；窗口里的 tab 都关了；
 * 窗口还没开过 tab，也没交过恢复数据。窗口交了恢复数据（sotty_window_restore 返回 true）、还没开出
 * tab 时，返回交进来的那份：重新编码，按规则丢掉的项不在里面。这样还没开 tab 就退出时，上次存下的
 * 不会丢。
 * 只在主线程调；效果回调里也可以调，同步回调里不行。会对每个 pane 查一次工作目录，每个 pane
 * 两三次系统调用，不拿终端内核的锁。 */
sotty_string_s sotty_window_restorable_state(sotty_window_t win);

/* 恢复的窗口：在 sotty_window_new 之后、第一次 sotty_window_set_titlebar 之前调，把系统交回来的
 * 那段字节原样交给 Rust。只在调用期间读 bytes，不留指针。
 * 返回 true：Rust 记下了，这个窗口开的是恢复的 tab，不开默认的那个：在 sotty_app_start 之前调的，
 * 在 sotty_app_start 时开；之后调的，在第一次 sotty_window_set_titlebar 时开（和 seed 一样）。
 * 返回 false：当作没有恢复数据，窗口照常开一个工作目录在 home 的 tab。原因写 debug 日志，
 * 不打内容。
 * 这段数据来自用户目录里的文件，Rust 当它不可信：
 * - 整份不用（返回 false）：restore 是 never；超过 256 KB；不是 JSON（数字超出 double 的范围，
 *   例如 1e400，也算），或者嵌套超过 16 层；版本对不上；按下面的规则丢完以后一个 tab 也不剩；调的时机不对（已经 set_titlebar 过了）。
 * - 只丢那一项，其余照常恢复：超过 1024 个 tab 时，多出来的 tab 丢掉；一个 tab 的分屏还原不成
 *   一棵树（项数不够或者多了、split 后面缺一半、split 的方向不认识、ratio 不是数）、分屏嵌套超过
 *   32 层（和分屏本身的上限一样）、有 pane 的 shell 起不来时，丢掉这个 tab；一个 tab 超过
 *   256 个 pane 时，丢掉这个 tab；所有窗口恢复的 pane 加起来最多 256 个，开了就超的 tab 丢掉，
 *   后面装得下的照常开；标题超过 256 个字符时丢掉这个标题，没超过的也和改名一样清理；
 *   工作目录不是绝对路径、或者已经不存在时，换成 home；tab 的项目根不是绝对路径、或者不是焦点
 *   pane 存下的工作目录本身或者它的上级时，丢掉这个项目根；焦点 pane 的工作目录换成了 home 时，
 *   也不用存下的项目根；编号不是合法的 UUID、或者已经被占用时，换一个新的；收起的组超过 1024 项
 *   时多出来的丢掉；分屏比例夹到 0.05–0.95；活动 tab、焦点 pane 指不到时，取第一个。别的字段类型
 *   不对，当作这个字段没有。丢了几项只在 debug 日志里记个数。
 * 恢复出来的 tab 和 pane，内部编号（TABS_CHANGED 的 id 等）重新分配，对外编号（SOTTY_PANE_ID 等）
 * 沿用存下的。 */
bool sotty_window_restore(sotty_window_t win, const uint8_t *bytes, size_t len);

/* ---- 设置窗口 -------------------------------------------------------------------------- */

/* 快捷键编辑的 JSON 状态、录制/保存/冲突确认契约见 docs/design/shortcuts-editor.md。
 * 使用原有 config 通道；只在持久化成功后切换运行时快照。 */

/*
 * 设置窗口（docs/design/settings-window.md）。窗口和界面是 Swift 的，显示什么、改设置都由 Rust
 * 决定：整窗的状态是一段 JSON（sotty-appcore settings 模块的 SettingsWindow::view），界面上的
 * 操作编成 JSON 事件交给 sotty_config_event。改了设置 Rust 写进配置文件（sotty_app_new 给的
 * 那个），由现有的热重载生效。设置窗口一个进程一个，所以挂在 app 上。
 *
 * 都在主线程上调，不能在同步回调（clipboard_*）里调，效果回调里可以。在同步回调里调，现在只有
 * "Open Settings File" 会被查出来（同其他 sotty_*：debug 构建中止，release 构建记日志、不做），
 * 别的调用不碰 Session，查不出来，也不要依赖。返回的字符串是 UTF-8，用完调 sotty_string_free；
 * "没有"是 {NULL, 0}，Swift 用 ptr 是不是 NULL 判断。
 *
 * 窗口开着时配置文件被别处改了，Rust 不主动推：窗口回到前面（didBecomeKey）时 Swift 发
 * {"action": "refresh"}，拿到新的状态。
 */
/* 打开（或者再次打开）设置窗口时调：重新读配置、探测导入来源，建这一次的状态，之前的丢掉。返回
 * 整窗的状态；HOME 和 XDG_CONFIG_HOME 都没设时照样返回，原因写在里面的 problem。 */
sotty_string_s sotty_config_open(sotty_app_t app);
/* 界面发来的事件，以 \0 结尾的 JSON，只在调用期间有效。要刷新时返回新的整窗状态，否则
 * {NULL, 0}。"Open Settings File" 由 Rust 处理，效果（OPEN_TEXT_EDITOR，打不开时
 * SETTINGS_FAILED）在这次调用返回前派发，这时返回 {NULL, 0}；在效果回调里调时，效果排在当前回调之后派发。
 * 没有 sotty_config_open 过、json 是 NULL 或不是 UTF-8、认不出的事件，都返回 {NULL, 0}，记
 * debug（不记原文：里面可能有路径）。 */
sotty_string_s sotty_config_event(sotty_app_t app, const char *json);
/* 设置窗口关了：丢掉状态。之后的 sotty_config_event 返回 {NULL, 0}，再打开先调
 * sotty_config_open。 */
void sotty_config_close(sotty_app_t app);

/* Settings 自绘窗口（ABI 31，JSON 扩展见 docs/design/settings-drawn-contract.md）。独立于配置事务，所有调用限主线程。
 * new 不创建 GPU；layer 是 CAMetalLayer*，NULL 用于无窗口交互测试。
 * layer 必须活到 free 返回；句柄不能复制释放，NULL 句柄的操作为空操作。
 * update 接受 config 返回的整窗 JSON。input 接受指针、键盘或 AX 语义事件，返回
 * {redraw:bool,event:配置操作或 {host:focus_next|focus_previous} 或 null}；宿主必须先结束 input 再执行该动作，
 * 避免同步配置刷新重入借用。字符串均用 sotty_string_free 释放。
 * frame 更新逻辑尺寸、scale、深浅色；draw=false 只布局，不创建 surface，不取 drawable。
 * 返回 0 表示完成，1 表示字形尚未就绪、需要稍后重画，2 表示 GPU 失败、宿主回退原生页。
 * accessibility 返回全部控件的 id/role/label/value/enabled/rect，坐标原点左上角。
 * input: {type: down|up|move, x, y}；{type: key, key: tab|backtab|enter|space|escape|up|down}；
 * {type: scroll, delta}；{type: focus, active, keyboard, backward}；{type: activate, id}；{type: reveal, label}；{type: focus_item, id}。
 */
typedef struct sotty_settings_page_s *sotty_settings_page_t;
sotty_settings_page_t sotty_settings_page_new(void *layer);
void sotty_settings_page_free(sotty_settings_page_t page);
void sotty_settings_page_update(sotty_settings_page_t page, const char *json);
uint8_t sotty_settings_page_frame(sotty_settings_page_t page, double width, double height,
                              double scale, bool dark, bool draw);
sotty_string_s sotty_settings_page_input(sotty_settings_page_t page, const char *json);
sotty_string_s sotty_settings_page_accessibility(sotty_settings_page_t page);

/* ---- 共享给 iPhone（ABI 30，docs/design/remote-qr-pairing.md） -------------------------- */

/*
 * Share to iPhone 面板。窗口和界面是 Swift 的，状态和操作都在 Rust：整窗的状态是一段 JSON，面板上的
 * 操作编成 JSON 交给 sotty_remote_event。面板一个进程一个，挂在 app 上。关面板不停共享。
 *
 * 都在主线程上调，不能在同步回调（clipboard_*）里调，效果回调里可以。返回的字符串是 UTF-8，用完调
 * sotty_string_free；"没有"是 {NULL, 0}。状态里可能有配对 token 和手机给的设备名：Swift 不打印、
 * 不写日志。
 *
 * 状态 JSON（键都在，值可能是 null）：
 * {
 *   "network": null | "lan" | "tailscale" | "custom",
 *       在用（或者在等）的网络；没在共享时 null。"custom" 是 `sotty remote start` 开的，两段都不选。
 *   "phase": "off" | "loading" | "waiting" | "listening" | "error",
 *       off：没在共享。loading：在读配对身份（钥匙串可能在等用户授权）。waiting：要共享，但这个网络
 *       现在没有地址，连上后自动开始。listening：在监听。error：端口被占、钥匙串读不了、绑不上。
 *   "message": null | "Tailscale isn't connected.",
 *   "detail": null | "Connect to Tailscale on this Mac. …",
 *       sentence-style，原样显示。listening 以外的 phase 显示在二维码的位置；listening 时一般是 null，
 *       不是 null 时是提醒（例如 "Sotty couldn't save the pairing to the keychain."），显示在二维码
 *       下面。
 *   "host": null | "HenrydeMacBook-Pro.local",           Address 那一行
 *   "address": null | "192.168.1.20",                    Address 下面那行小字（主网卡或 Tailscale 的
 *                                                        IP）；和 host 一样时 Swift 可以不显示
 *   "port": null | 9237,
 *   "available": {"lan": true, "tailscale": false},      两个网络现在有没有地址
 *   "devices": [{"name": "…", "control": true}],         认证过的手机；control 是拿着控制权
 *   "can_reset": true,                                   Reset Pairing 能不能点
 *   "can_stop": true,                                    Stop 能不能点（phase 不是 off）
 *   "pairing": null | "<紧凑的 Pairing JSON>"
 *       二维码的内容，原样编码成 QR（字节模式），不要重新序列化。只在 listening、面板开着时有。
 * }
 */
/* 面板显示了（或者再次到前面）：返回整窗状态。之后状态变了发 REMOTE_STATE。不会因为这一下去读
 * 钥匙串。 */
sotty_string_s sotty_remote_open(sotty_app_t app);
/*
 * 面板上的操作，以 \0 结尾的 JSON，只在调用期间有效：
 *   {"action": "select", "network": "lan" | "tailscale"}   开始，或者切到这个网络（重绑，身份不变）；
 *                                                           选的就是现在的网络时重试一次
 *   {"action": "stop"}                                      停止，下次启动也不再监听
 *   {"action": "reset"}                                     换新的配对身份（Swift 已经确认过）
 *   {"action": "refresh"}                                   面板回到前面
 * 返回新的整窗状态（同 sotty_remote_open），之后的异步变化走 REMOTE_STATE。没有 sotty_remote_open 过、
 * json 是 NULL、不是 UTF-8 或者认不出来时返回 {NULL, 0}，记 debug（不记原文）。
 */
sotty_string_s sotty_remote_event(sotty_app_t app, const char *json);
/* 面板关了：不再发 REMOTE_STATE。不停共享。 */
void sotty_remote_close(sotty_app_t app);

/*
 * 网络环境。启动时在 sotty_app_start 之前调一次：sotty_app_start 先用上排着的最后一份，再按上次的
 * 网络恢复共享（没调过时按两项都是 null 恢复，局域网的 host 是 IP，之后报来时再换成 .local）。之后
 * SCDynamicStore 报 IPv4、IPv6、主网卡或主机名变化时调，面板回到前面时也调一次。json 以 \0 结尾，
 * 只在调用期间有效：
 *   {"local_host_name": "HenrydeMacBook-Pro" | null, "primary_interface": "en0" | null}
 * local_host_name 是 SCDynamicStoreCopyLocalHostName（不带 ".local"），primary_interface 是
 * State:/Network/Global/IPv4 的 PrimaryInterface。地址由 Rust 自己用 getifaddrs 列，300 ms 去抖。
 * 只往队列里发消息，任何回调里都可以调。json 是 NULL 或解析不了时按两项都是 null 处理。
 */
void sotty_app_set_network(sotty_app_t app, const char *json);

/* ---- 升级交接（ABI 28，docs/design/upgrade-handoff.md） ------------------------------- */

/*
 * 旧进程把 shell（PTY 的 master fd）、终端内容、窗口和 tab 的布局交给新版本的进程，shell 不断。
 * 2026-10-27 起暂停（设计 §12）：RESTART 命令现在走普通重启（QUIT_RELAUNCH），下面是恢复以后的流程。
 * 流程见设计 §3。旧进程这边：RESTART 命令 → HANDOFF_LAUNCH → sotty_app_handoff_launched →
 * HANDOFF_COLLECT → sotty_app_handoff_send → HANDOFF_DONE → sotty_app_handoff_exit。新进程这边：
 * argv_json 的 handoff 键 → sotty_app_handoff_accept → HANDOFF_WINDOWS → sotty_window_adopt（每个
 * 窗口）→ sotty_app_handoff_windows_ready → HANDOFF_COMMITTED（或者 HANDOFF_ABANDONED）。
 * 失败时的提示都由 Rust 经 SHOW_DIALOG 发，Swift 不用拼文案。
 * 存根（交接做完以前）：除 sotty_app_set_installed_version 外，下面的函数都不做事，各自写着存根时
 * 返回什么；调了的记 warn。
 */

/* 新进程起来了。pid 是 NSRunningApplication.processIdentifier。Rust 用它核对连上来的是谁
 * （LOCAL_PEERPID），交接放弃时按它杀掉新进程。只往队列里发消息，任何回调里都可以调。
 * 存根：记 warn，什么也不做。 */
void sotty_app_handoff_launched(sotty_app_t app, int32_t pid);

typedef enum {
    SOTTY_HANDOFF_LAUNCH_NOT_FOUND = 0, /* 包的路径上没有东西，或者读不了 Info.plist */
    SOTTY_HANDOFF_LAUNCH_SIGNATURE = 1, /* 验签不过（bundle id 不同、签名无效、team 不同） */
    SOTTY_HANDOFF_LAUNCH_FAILED = 2,    /* openApplication 报错 */
} sotty_handoff_launch_error_e;

/* 没能起新进程。reason 是 sotty_handoff_launch_error_e。Rust 删掉 socket，按设计 §5.3 发
 * SHOW_DIALOG。只往队列里发消息，任何回调里都可以调。存根：记 warn，什么也不做。 */
void sotty_app_handoff_launch_failed(sotty_app_t app, uint8_t reason);

/* sotty_app_handoff_send 的一项。 */
/* sotty_handoff_window_s: size 24, align 8; win 0, bytes 8, len 16 */
typedef struct {
    sotty_window_t win;
    const uint8_t *bytes; /* Swift 自己编的窗口描述（设计 §3.5），Rust 不解析，原样交给新进程 */
    size_t len;           /* 不超过 4 KiB */
} sotty_handoff_window_s;

/* 交出所有终端窗口的几何，然后 Rust 停读、导出、发 HELLO（设计 §3.4 第 3、4 步）。只在收到
 * HANDOFF_COLLECT 以后调。windows 里每个活着的终端窗口一项，顺序是从前到后（第一项是最前面的
 * 窗口）；不在里面的窗口用默认的几何。只在调用期间读 windows 和 bytes。
 * 立即返回：停读、导出、传状态都在后台做。之后旧窗口还照常画（显示的是停读那一刻的内容），但
 * 不再接受输入，按键和粘贴都丢掉（Rust 丢，Swift 不用管），回退以后也不补发。结果经 HANDOFF_DONE
 * （成功）或者 SHOW_DIALOG（回退，所有 pane 已经接着读写了）回来。存根：记 warn，什么也不做。 */
void sotty_app_handoff_send(sotty_app_t app, const sotty_handoff_window_s *windows, size_t count);

/* 正常时不返回：写完日志以后直接 _exit(0)。不跑析构，不走 NSApp.terminate、
 * applicationWillTerminate、sotty_app_free（这几条都会挂断 shell、删掉交给新进程的 socket 和目录，
 * 设计 §3.6）。只在收到 HANDOFF_DONE 以后调；别的时候调，记 error 后返回，什么也不做。
 * 不要在效果回调里调：要等下一轮 run loop，orderOut 才会真的生效。
 * 存根：Rust 从来不发 HANDOFF_DONE，所以一律按"别的时候调"处理：记 error，返回。 */
void sotty_app_handoff_exit(sotty_app_t app);

/* 新进程开始接手：连 socket、发 HI、收 HELLO、导入（设计 §3.4）。立即返回，都在后台做。结果是
 * HANDOFF_WINDOWS（收齐了，请 Swift 建窗口）或者 HANDOFF_ABANDONED（放弃）。只调一次，
 * argv_json 里没有 handoff 时什么也不做。
 * 存根：不管有没有 handoff 键，记 warn，在这次调用返回前发 HANDOFF_ABANDONED。 */
void sotty_app_handoff_accept(sotty_app_t app);

/* 把交接里的第 index 个窗口接到 win 上（对应 S2 的 sotty_window_restore）：tab、pane、分屏、标题
 * 都是旧进程的，pane 接着用旧的 shell。在 sotty_window_new 之后、第一次 sotty_window_set_titlebar
 * 之前调。index 不认识、已经接过、调的时机不对时返回 false，这个窗口照常是空的（Swift 关掉它）。
 * 存根：返回 false。 */
bool sotty_window_adopt(sotty_window_t win, uint64_t index);

/* HANDOFF_WINDOWS 里的窗口都建好了（接没接成都算），Rust 回 READY（设计 §3.4 第 5 步）。没接上的
 * 窗口里的 pane 挪进第一个接上的窗口；一个都没接上时，旧进程还在就回 NAK（旧进程回退），旧进程
 * 已经没了就发 NEW_WINDOW，所有 pane 放进去。存根：记 warn，什么也不做。 */
void sotty_app_handoff_windows_ready(sotty_app_t app);

typedef enum {
    SOTTY_INSTALLED_SAME = 0,        /* 磁盘上的包和自己是同一个构建（或者包不在、读不了） */
    SOTTY_INSTALLED_NEW_BUILD = 1,   /* 构建不同，版本号一样（开发期间每次 --install 都是这样） */
    SOTTY_INSTALLED_NEW_VERSION = 2, /* 构建不同，版本号也不同 */
    SOTTY_INSTALLED_DOWNLOADED = 3,  /* 磁盘上的没换，新版本下载好了，退出时换上（ABI 32，设计 §2.5.6） */
} sotty_installed_e;

/*
 * 磁盘上的 Sotty 和正在跑的自己比（设计 §2.5.1）。"是不是同一个构建"按主可执行文件的 CDHash 比，
 * 不按版本号：开发期间每次 --install 的 CFBundleShortVersionString 和 CFBundleVersion 都一样。
 * - change 是 sotty_installed_e，不认识的值当 SAME（记 warn）。Rust 只按 change != SAME 决定角落按钮
 *   显示不显示。
 * - version 是新包的 CFBundleShortVersionString（\0 结尾的 UTF-8，只在调用期间有效），只用来显示：
 *   NEW_VERSION 时 tooltip 写 "Sotty 1.2 is installed. Restart to use it."；NEW_BUILD 时写
 *   "A new build of Sotty is installed. Restart to use it."，不用 version；DOWNLOADED 时写
 *   "Sotty 1.2 is ready. Restart to update."。SAME 时传 NULL（传了也不看）。
 *   NEW_VERSION、DOWNLOADED 时 version 是 NULL、不是 UTF-8，或者清理以后是空的，当 NEW_BUILD。清理：去掉看不见
 *   的字符，超过 32 个字符时截断、末尾加 …。
 * Rust 下一次 tick 记进"有新版本"的状态，变了就重新排 chrome。只往队列里发消息，任何回调里都可以调。
 * Swift：
 * - 启动时尽早取一次自己的 CDHash，存起来：SecCodeCopySelf → SecCodeCopySigningInformation 的
 *   kSecCodeInfoUnique。它读的是可执行文件现在那个路径上的签名，不是内存里正在跑的代码：旧包
 *   被挪走还能取到，被删掉以后就取不到了（实测返回 100002）。
 *   所以不能等到要比较时再取；
 * - 监视 Bundle.main.bundleURL 所在的目录（DispatchSource，空闲时不唤醒），变了以后等它稳定
 *   1 s，取新包主可执行文件的 CDHash（SecStaticCodeCreateWithPath → 同一个键）和版本号；
 * - 和上次报的结果一样时不重复报；取不到 CDHash（没签名、包不完整）当作 SAME，不报"有新版本"。
 * 这个函数不是存根。
 */
void sotty_app_set_installed_version(sotty_app_t app, const char *version, uint8_t change);

#ifdef __cplusplus
}
#endif

#endif /* SOTTY_H */
