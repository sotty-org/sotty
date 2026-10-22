/*
 * Kelp 的 C ABI：Swift 外壳（macOS）调 Rust 的 kelp-appcore。设计见
 * docs/design/macos-shell.md §3。手写，不用生成器（§3.8）。
 *
 * 规则（详见 §3.2、§3.3、§3.7）：
 * - 除 kelp_abi_version 外，所有 kelp_* 都只能在主线程调。不在主线程时 debug 构建 panic，
 *   release 构建打日志后返回失败值。
 * - 回调：host.wakeup 可能在任意线程；clipboard_read_png 和 free_string 也可能在任意线程；
 *   其余都在主线程，在某个 kelp_* 调用里触发。
 * - 效果（host.effect）在 kelp_* 调用末尾派发，这时可以同步调回 kelp_*。调回产生的效果排在
 *   队尾，由同一次派发接着取完，不会嵌套派发。
 * - 同步回调（clipboard_*）在 Rust 借用内部状态期间调用：里面不能调回 kelp_*，也不能转
 *   run loop。debug 构建检测到就 panic。kelp_dialog_result 和 kelp_sheet_ended 例外：它们只往
 *   队列里发消息，任何回调里都可以调。
 * - 句柄：只往队列里发消息的函数传 app（kelp_app_t）和 id，作用在某个窗口上的同步调用才传
 *   window（kelp_window_t）。这样窗口释放以后迟到的回报（sheet 的完成回调等）不会用到已经
 *   释放的窗口句柄；id 对应的窗口已经不在时 Rust 记 warn 后丢掉。
 * - 传进来的指针（字符串、结构体）只在这次调用期间有效，Rust 要用会自己拷贝。效果里的指针只在
 *   这次 effect 回调期间有效。
 * - 枚举值和结构体只追加、不重排。改了 ABI 就加 KELP_ABI_VERSION。
 * - 结构体的布局注释由 Rust 测试核对（crates/kelp-ffi/src/abi.rs），按 64 位平台写。
 */

#ifndef KELP_H
#define KELP_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define KELP_ABI_VERSION 4

/* ---- 句柄 ---------------------------------------------------------------------------- */

typedef struct kelp_app_s *kelp_app_t;       /* 一个进程一个 */
typedef struct kelp_window_s *kelp_window_t; /* 一个窗口（NSView + surface）一个 */

/* ---- 字符串 -------------------------------------------------------------------------- */

/*
 * 字节串，不以 \0 结尾。谁分配、谁释放看用在哪里：
 * - 效果里的、clipboard_write 收到的：借用，只在这次回调期间有效；
 * - host 的 clipboard_read_* 返回的：Swift 用 malloc 分配，Rust 用完调 host.free_string；
 *   没有内容一律返回 {NULL, 0}；
 * - kelp_* 返回的（以后的文本查询）：Rust 分配，Swift 用完调 kelp_string_free。
 */
/* kelp_string_s: size 16, align 8; ptr 0, len 8 */
typedef struct {
    const uint8_t *ptr;
    size_t len;
} kelp_string_s;

/* 矩形，点，原点在 view 左上角，y 向下。 */
/* kelp_rect_s: size 32, align 8; x 0, y 8, w 16, h 24 */
typedef struct {
    double x;
    double y;
    double w;
    double h;
} kelp_rect_s;

/* ---- 效果 ---------------------------------------------------------------------------- */

/*
 * 效果的种类。整个 app 的效果 win_ud 是 NULL，窗口上的效果带那个窗口的 win_ud（§3.6）。
 * 标了"预留"的第 1 阶段 Rust 不发，数据格式到时候再定。
 */
typedef enum {
    /* 窗口：内容脏了，要画一帧。Swift 恢复 display link，在下一个 vsync 的回调里调
     * kelp_window_frame（关掉 display link 时是下一轮 run loop）。一轮里请求多少次都只发一次。
     * display link 正在跑时也可能收到（派发效果时嵌套的调用又要了帧），当成"确保在跑"，
     * 不要因此在同一个 vsync 里多画一帧。 */
    KELP_EFFECT_REQUEST_FRAME = 1,
    /* app：退出（已经问过了）。Swift 在下一轮 run loop 调 NSApp.terminate（kelp_app_free 不能在
     * 派发中调）：kelp_app_should_terminate 这时返回 NOW，不会再问一次；
     * applicationWillTerminate 里先 kelp_window_free 全部窗口，再 kelp_app_free。
     * 第 1 阶段只有一个窗口，最后一个 tab 退出时发的是它，不是 CLOSE_WINDOW。 */
    KELP_EFFECT_QUIT = 2,
    /* app：把 app 带到前面（系统发起的退出要确认时）。 */
    KELP_EFFECT_ACTIVATE = 3,
    /* app：答复 kelp_app_should_terminate 返回过的 LATER。data.ok（bool）：true 退出，false 不退。
     * Swift 照着调 NSApp.reply(toApplicationShouldTerminate: ok)。 */
    KELP_EFFECT_REPLY_TERMINATE = 4,
    /* app：Dock 角标。data.string，ptr 为 NULL 时去掉角标。 */
    KELP_EFFECT_DOCK_BADGE = 5,
    /* app：让 Dock 图标跳一下。 */
    KELP_EFFECT_REQUEST_ATTENTION = 6,
    /* app：用文本编辑器打开文件。data.string 是路径的字节（不一定是 UTF-8）。 */
    KELP_EFFECT_OPEN_TEXT_EDITOR = 7,
    /* app：打开设置窗口。 */
    KELP_EFFECT_OPEN_SETTINGS_WINDOW = 8,
    /* 窗口：标题。data.string，UTF-8。 */
    KELP_EFFECT_SET_TITLE = 9,
    /* 窗口：切换原生全屏。 */
    KELP_EFFECT_TOGGLE_FULLSCREEN = 10,
    /* 窗口：最小内容尺寸，点。data.size。只在变化时发。 */
    KELP_EFFECT_SET_MIN_SIZE = 11,
    /* 窗口：外观。data.appearance（KELP_APPEARANCE_*）。 */
    KELP_EFFECT_SET_APPEARANCE = 12,
    /* 窗口：背景色和不透明度。data.background。opacity 为 1 时窗口 opaque；小于 1 时设成
     * 非 opaque，背景几乎全透明。 */
    KELP_EFFECT_SET_BACKGROUND = 13,
    /* 窗口：Metal 层下面的模糊和玻璃侧栏。data.backdrop。只在变化时发。 */
    KELP_EFFECT_SET_BACKDROP = 14,
    /* 窗口：指针形状。data.cursor（KELP_CURSOR_*）。 */
    KELP_EFFECT_SET_CURSOR = 15,
    /* 窗口：输入法候选窗对准的矩形。data.rect，逻辑 pt，相对 view 左上角。只在变化时发。
     * 有预编辑时是插入点所在的格子，没有时是终端光标所在的格子；每帧画完后才算。Swift 记下
     * 最近一次，在 firstRectForCharacterRange 里换成屏幕坐标返回。所以 setMarkedText 之后
     * 马上来的 firstRect 拿到的是上一帧的位置：第一次输入时是光标格子，也就是预编辑开始的
     * 地方；下一帧才跟到插入点。 */
    KELP_EFFECT_SET_IME_RECT = 16,
    /* 窗口：取消组字（切走 tab、关掉 pane 时）。Rust 已经清掉了预编辑，Swift 调
     * inputContext.discardMarkedText、清掉自己存的 marked text，不用再调
     * kelp_window_ime_preedit。之后输入法再给的预编辑和提交是被取消的那次组字的，交给 Rust
     * 会落进切换后的 tab，两层挡住：
     * - Swift：discardMarkedText 期间输入法同步回调的 setMarkedText 和 insertText 都忽略（用一个
     *   标志包住这次调用）。
     * - Rust：派发这个效果之前就关上这个窗口的 kelp_window_ime_preedit 和
     *   kelp_window_ime_commit，丢掉（第三方输入法可能在 discard 之后异步再调 insertText），
     *   到下面的恢复点再开：kelp_window_key_began（keyDown；flagsChanged 只在 fn 按下时）、
     *   kelp_window_set_focus(true)、kelp_window_mouse_button 的按下。恢复时丢过的话记一条
     *   debug，只记次数。别的修饰键不算恢复点：IME_CANCEL 多半来自 ⌘T、⌘{、⌘}，松开 ⌘ 就
     *   解除的话只挡得住按着 ⌘ 的那一会儿；按 Shift 让输入法上屏的残留字母也是被取消的那次
     *   组字的，同样要挡。新的组字总是从 keyDown 开始。
     * 代价：不经过这些恢复点的插入，在取消之后的第一次会被丢掉。【推断，没测】
     * - 字符检视器：面板不会成为 key window，点 emoji 也不让 view 收到鼠标按下，所以"组字时
     *   切 tab、接着不打字直接用字符检视器"会丢这一次。
     * - 听写的快捷键改成"按两下 Control"或"按两下 Command"时不经过 fn，"组字时切 tab、接着
     *   不打字直接这样听写"的第一次提交同样会丢。
     * Swift 漏调 kelp_window_key_began 的话，取消组字以后输入法的输入一直被丢，直到窗口重新拿
     * 到焦点或者鼠标按下。
     * winit 前端的 ime_suppressed 不一样：它从取消一直挡到 winit 发 Ime::Disabled。 */
    KELP_EFFECT_IME_CANCEL = 17,
    /* 窗口：view 上的 tooltip。data.string，ptr 为 NULL 时去掉。只在变化时发。 */
    KELP_EFFECT_SET_TOOLTIP = 18,
    /* 窗口：在标题栏的拖动区按下了。要在这次 mouseDown 的处理里同步做
     * （performWindowDragWithEvent: 或按系统设置缩放）。 */
    KELP_EFFECT_TITLEBAR_PRESS = 19,
    KELP_EFFECT_POPUP_MENU = 20,       /* 预留 */
    /* 窗口：挂一个 sheet。data.dialog：id 和 JSON（见 kelp_dialog_s）。一个窗口同时只发一个，
     * 收起时一定要回报一次：确认框调 kelp_dialog_result，提示调 kelp_sheet_ended。挂不上
     * （窗口不在了）也当场回报（确认框按取消），就在这次效果回调里调。 */
    KELP_EFFECT_SHOW_DIALOG = 21,
    /* 窗口：收起正在显示的这个确认框。data.id。Rust 已经当它按取消收起了，Swift 只管
     * endSheet；之后完成回调里照常调 kelp_dialog_result 也没关系（id 已经过期）。 */
    KELP_EFFECT_DISMISS_DIALOG = 22,
    KELP_EFFECT_BEGIN_INLINE_EDIT = 23, /* 预留 */
    KELP_EFFECT_END_INLINE_EDIT = 24,  /* 预留 */
    KELP_EFFECT_CLOSE_WINDOW = 25,     /* 预留，多窗口（4b）时用 */
} kelp_effect_tag_e;

typedef enum {
    KELP_APPEARANCE_SYSTEM = 0, /* 交还给系统，跟随系统明暗 */
    KELP_APPEARANCE_LIGHT = 1,
    KELP_APPEARANCE_DARK = 2,
} kelp_appearance_e;

typedef enum {
    KELP_CURSOR_DEFAULT = 0,
    KELP_CURSOR_POINTER = 1,    /* 指着链接 */
    KELP_CURSOR_COL_RESIZE = 2, /* 左右拖 */
    KELP_CURSOR_ROW_RESIZE = 3, /* 上下拖 */
} kelp_cursor_e;

/* kelp_size_s: size 16, align 8; w 0, h 8 */
typedef struct {
    double w;
    double h;
} kelp_size_s;

/* kelp_background_s: size 8, align 4; r 0, g 1, b 2, opacity 4 */
typedef struct {
    uint8_t r;
    uint8_t g;
    uint8_t b;
    float opacity;
} kelp_background_s;

/* kelp_backdrop_s: size 40, align 8; blur 0, has_glass 1, glass 8 */
typedef struct {
    bool blur;        /* 整个窗口下面垫一层模糊 */
    bool has_glass;   /* false 时不显示玻璃侧栏，glass 无意义 */
    kelp_rect_s glass;
} kelp_backdrop_s;

/*
 * SHOW_DIALOG 的数据。json 是 UTF-8 的 JSON 对象，两种：
 *   确认框 {"kind": "confirm", "title": "…", "body": "…", "confirm": "Quit", "cancel": "Cancel"}
 *   提示   {"kind": "notice", "title": "…", "body": "…"}
 * 做成 NSAlert 的 sheet，样式 warning（和现在的 winit 前端一样）：
 *   确认框先加取消按钮（最右边），它的 keyEquivalent 设成 Esc；再加确认按钮，keyEquivalent
 *   设成空串（回车不确认）。按了确认是 KELP_ANSWER_CONFIRM，其余都是取消。
 *   提示只有一个 "OK" 按钮。
 * 正文可能有链接全文、粘贴内容的摘要，Swift 不要写进日志。
 */
/* kelp_dialog_s: size 24, align 8; id 0, json 8 */
typedef struct {
    uint64_t id;
    kelp_string_s json;
} kelp_dialog_s;

/* kelp_effect_s: size 48, align 8; tag 0, data 8 */
typedef struct {
    uint32_t tag; /* kelp_effect_tag_e */
    union {
        kelp_string_s string;
        kelp_size_s size;
        uint8_t appearance; /* kelp_appearance_e */
        kelp_background_s background;
        kelp_backdrop_s backdrop;
        uint8_t cursor;     /* kelp_cursor_e */
        kelp_rect_s rect;
        bool ok;
        kelp_dialog_s dialog;
        uint64_t id;
    } data;
} kelp_effect_s;

/* ---- host 回调 ----------------------------------------------------------------------- */

/* 剪贴板里有哪些类型（位标志）。 */
#define KELP_CLIPBOARD_FILE_URLS 1
#define KELP_CLIPBOARD_TEXT 2
#define KELP_CLIPBOARD_PNG 4
#define KELP_CLIPBOARD_TIFF 8

/* kelp_clipboard_snapshot_s: size 16, align 8; change_count 0, kinds 8 */
typedef struct {
    int64_t change_count; /* NSPasteboard.changeCount */
    uint8_t kinds;        /* KELP_CLIPBOARD_* */
} kelp_clipboard_snapshot_s;

#define KELP_PNG_REFUSED_NONE 0
#define KELP_PNG_REFUSED_TOO_LARGE 1            /* PNG 超过 64 MiB；bytes 是 PNG 的字节数 */
#define KELP_PNG_REFUSED_TOO_LARGE_TO_CONVERT 2 /* 只有 TIFF，太大不转；不填 bytes */

/* kelp_png_refused_s: size 16, align 8; reason 0, bytes 8 */
typedef struct {
    uint8_t reason; /* KELP_PNG_REFUSED_* */
    uint64_t bytes;
} kelp_png_refused_s;

/* kelp_host_s: size 64, align 8; wakeup 0, effect 8, clipboard_snapshot 16,
 * clipboard_read_text 24, clipboard_read_file_urls 32, clipboard_read_png 40, free_string 48,
 * clipboard_write 56 */
typedef struct {
    /* 任意线程。叫醒主线程，之后在主线程调 kelp_app_tick。Rust 会合并：上一次还没被
     * kelp_app_tick 消费时不再调。kelp_app_free 返回后不会再调。
     * 只做通知（CFRunLoopSourceSignal 加 CFRunLoopWakeUp），不能阻塞、不能等主线程：Rust 拿着
     * 一把锁调它，kelp_app_free 在主线程上等这把锁。 */
    void (*wakeup)(void *app_ud);
    /* 主线程。返回是否处理了（第 1 阶段 Rust 只记日志）。可以调回 kelp_*。 */
    bool (*effect)(void *app_ud, void *win_ud, const kelp_effect_s *effect);
    /* 主线程，同步：只看类型，不读数据。 */
    kelp_clipboard_snapshot_s (*clipboard_snapshot)(void *app_ud);
    /* 主线程，同步：第一个带文字的 item 的 UTF-8。 */
    kelp_string_s (*clipboard_read_text)(void *app_ud);
    /* 主线程，同步：本地文件路径（fileSystemRepresentation），每条后面跟一个 \0。 */
    kelp_string_s (*clipboard_read_file_urls)(void *app_ud);
    /* 任意线程：PNG 字节，只有 TIFF 时 Swift 转好。超限时返回 {NULL, 0} 并填 *refused，
     * 其他情况不碰 *refused（Rust 调用前置零）。不能依赖 app_ud 指向的对象（§3.6）。 */
    kelp_string_s (*clipboard_read_png)(void *app_ud, kelp_png_refused_s *refused);
    /* 任意线程：释放 clipboard_read_* 返回的字符串（free）。len 为 0 但 ptr 不是 NULL 时也调。 */
    void (*free_string)(void *app_ud, kelp_string_s s);
    /* 主线程，同步：把 UTF-8 文字写进剪贴板，立即写入（不用延迟提供数据）。 */
    void (*clipboard_write)(void *app_ud, kelp_string_s text);
} kelp_host_s;

/* ---- app ----------------------------------------------------------------------------- */

/* 任意线程。和 KELP_ABI_VERSION 不同时不要继续。 */
uint32_t kelp_abi_version(void);

/*
 * 建 app：初始化日志、读配置。argv_json 可以是 NULL，内容是 JSON 对象，现在认这些键（都可以
 * 省略或写 null，不认识的键忽略）：
 *   "paths": {"resources_dir": "…", "cli_path": "…"}
 *       bundle 的 Resources 目录和命令行工具（§3.9）。不合格的记成没有，写 warn。
 *   "config_dir": "…"  配置读 <config_dir>/config.toml，用户主题在 <config_dir>/themes。
 *   "state_dir": "…"   侧栏状态读写 <state_dir>/state.toml。
 *       这两项省略时走 XDG 默认路径（~/.config/kelp、~/.local/state/kelp）。进程内测试
 *       指到临时目录，不碰用户的文件。
 * host 在调用期间拷走，app_ud 原样传回给每个回调。失败返回 NULL，原因写日志。
 */
kelp_app_t kelp_app_new(const kelp_host_s *host, void *app_ud, const char *argv_json);
/* 先 kelp_window_free 全部窗口，否则 abort。不能在效果回调和同步回调里调（派发还在用 app）：
 * debug 构建 panic，release 构建 abort。返回后不会再有回调，后台线程可能还在调
 * clipboard_read_png 或 free_string（§3.6）。 */
void kelp_app_free(kelp_app_t app);

/*
 * 调用顺序：kelp_app_new → kelp_app_set_system_appearance（以及另外三个 set）→
 * kelp_window_new（返回前派发外观和背景色）→ 显示窗口 → kelp_window_set_titlebar →
 * kelp_app_start。kelp_app_start 只调一次：开始监视配置、探测进程，建命令行工具目录和
 * socket，开第一个 tab。在窗口和标题栏几何之前调、或者调第二次时 debug 构建 panic（release
 * 构建第二次忽略）。
 */
void kelp_app_start(kelp_app_t app);

/*
 * 收到 wakeup 后调；每次有输入的 kelp_* 调用也会请求一次 wakeup，相当于 winit 的
 * about_to_wait（这一轮事件处理完再 tick）。处理后台线程发来的消息、到点的定时事情。
 * 返回 true 时 *delay_s 是下次要醒来的时间（距现在的秒数，>= 0），Swift 用一个
 * CFRunLoopTimer 定时，到点再调 kelp_app_tick；返回 false 时只等 wakeup。
 * wakeup 的 run loop source 和这个定时器（之后还有 display link）都注册在 common modes（AppKit
 * 里含 default、modal panel、event tracking）。kelp_app_should_terminate 返回 LATER 以后 AppKit
 * 在 NSModalPanelRunLoopMode 里跑 run loop，拖窗口改大小时在 NSEventTrackingRunLoopMode：只挂
 * default mode 的话这期间不 tick，确认框和 REPLY_TERMINATE 都发不出来，app 卡住。
 */
bool kelp_app_tick(kelp_app_t app, double *delay_s);

typedef enum {
    KELP_TERMINATE_NOW = 0,
    KELP_TERMINATE_CANCEL = 1,
    KELP_TERMINATE_LATER = 2,
} kelp_terminate_e;

/*
 * applicationShouldTerminate: 里调，返回值照着回 NSApplicationTerminateReply。⌘Q（菜单的
 * Quit 调 NSApp.terminate）、Dock 的 Quit、注销都走这里。
 * - 已经发过 QUIT（问过了）：NOW。
 * - 没有任务在跑：NOW。当场看每个 pane 的前台进程组（每个两次系统调用，不拿终端内核的锁）。
 * - 否则 LATER：Rust 在下一次 tick 里弹确认框（SHOW_DIALOG），之后用 REPLY_TERMINATE 效果答复，
 *   Swift 照着调 reply(toApplicationShouldTerminate: ok)；ok 时随后 applicationWillTerminate
 *   里释放窗口和 app。这两个效果都在这次调用返回之后、在 tick 里才来，tick 要能在
 *   NSModalPanelRunLoopMode 里跑（见 kelp_app_tick）。弹框前任务已经结束时直接答复 ok。
 * NOW 时 Rust 不发 QUIT，Swift 照常在 applicationWillTerminate 里释放。CANCEL 现在不返回。
 */
uint8_t kelp_app_should_terminate(kelp_app_t app);

/* 系统的明暗（NSApp.effectiveAppearance）。第一次要在 kelp_window_new 之前调：窗口建好时
 * 按它选主题（顺序错了 debug 构建 panic）。之后变化时调。 */
void kelp_app_set_system_appearance(kelp_app_t app, bool dark);
/* app 在不在前台（applicationDidBecomeActive / DidResignActive）。默认 true。 */
void kelp_app_set_active(kelp_app_t app, bool active);
/* NSEvent.doubleClickInterval，秒。启动时和变化时调。 */
void kelp_app_set_double_click_interval(kelp_app_t app, double seconds);
/* 系统设置的"减弱动态效果"。 */
void kelp_app_set_reduce_motion(kelp_app_t app, bool reduce);

/* ---- 窗口 ---------------------------------------------------------------------------- */

typedef enum {
    /* view 是默认的 layer-backed NSView：不重写 makeBackingLayer，也不自己设 layer。
     * wgpu 在它的 layer 上插一个 CAMetalLayer 子 layer，并用 KVO 跟着 view 的尺寸和 scale。 */
    KELP_SURFACE_NSVIEW = 1,
    /* CAMetalLayer，wgpu 直接用。Swift 外壳用这个：view 在 makeBackingLayer 里返回它（§3.5）。
     * contentsScale 由宿主设（viewDidChangeBackingProperties 里，在 kelp_window_resize 之前），
     * drawableSize 由 Rust 在改尺寸时设。 */
    KELP_SURFACE_CA_METAL_LAYER = 2,
} kelp_surface_kind_e;

/* kelp_window_config_s: size 40, align 8; surface_kind 0, surface 8, width 16, height 24,
 * scale 32 */
typedef struct {
    uint32_t surface_kind; /* kelp_surface_kind_e */
    void *surface;         /* NSView* 或 CAMetalLayer*，要活到 kelp_window_free 返回 */
    double width;          /* 内容尺寸，点 */
    double height;
    double scale;          /* backingScaleFactor */
} kelp_window_config_s;

/*
 * 建窗口的渲染器。窗口这时还隐藏着：返回前已经派发了外观和背景色的效果，设好再显示，
 * 第一帧就是对的颜色。之后显示窗口，调 kelp_window_set_titlebar，再调 kelp_app_start。
 * 失败返回 NULL，原因写日志。第 1 阶段只支持一个窗口，第二个返回 NULL。
 */
kelp_window_t kelp_window_new(kelp_app_t app, const kelp_window_config_s *cfg, void *win_ud);
/* 同步释放渲染器。返回后不会再有带这个 win_ud 的回调，view 可以释放了。在
 * windowWillClose 里调。效果回调里可以调；同步回调里不行（渲染器放不掉）：debug 构建 panic，
 * release 构建 abort。先处理队列里已经到的消息：用户刚点了确认、kelp_dialog_result 还在队列
 * 里时，按用户的回答。之后窗口上还挂着的确认按取消回答：等着答复的系统退出在返回前收到
 * REPLY_TERMINATE（在效果回调里调时，由外层这次派发接着发）。 */
void kelp_window_free(kelp_window_t win);
void *kelp_window_userdata(kelp_window_t win);

/*
 * 画一帧：收到 REQUEST_FRAME 后，在 display link 的回调里调（关掉 display link 时是下一轮
 * run loop）。target_ts 是 CADisplayLink.targetTimestamp（秒，CACurrentMediaTime 的时基），
 * 没有 display link 时传 0；现在只用于测量。
 * 返回 true：下一个 vsync 还要画（侧栏逐帧滑动、失败帧马上重试），display link 接着跑
 * （关掉 display link 时排到下一轮 run loop），这时 Rust 不另发 REQUEST_FRAME。
 * 返回 false：暂停 display link。自己有节拍的动画（tab 上的 spinner、光标闪烁）和退避后的
 * 重试按 kelp_app_tick 给的时间定时，到点再发 REQUEST_FRAME。
 */
bool kelp_window_frame(kelp_window_t win, double target_ts);

/*
 * view 的尺寸（点）或 scale 变了：在 setFrameSize:（或 frame-changed 通知）里调，scale 变化
 * （viewDidChangeBackingProperties）也调这个，带新的 scale。函数里已经画好这一帧，和尺寸
 * 变化落在同一个 CA 事务里，之后不要再调 kelp_window_frame。像素尺寸由 Rust 按 scale
 * 四舍五入。
 */
void kelp_window_resize(kelp_window_t win, double w_pt, double h_pt, double scale);

/* 标题栏压在内容视图上的部分。点，原点在 view 左上角。 */
/* kelp_titlebar_s: size 48, align 8; height 0, has_buttons 8, fullscreen 9, buttons 16 */
typedef struct {
    double height;       /* 内容视图顶部被标题栏盖住的高度，全屏时是系统标题栏盖住的高度 */
    bool has_buttons;    /* 红绿灯在内容视图里时为 true */
    bool fullscreen;     /* 在原生全屏里 */
    kelp_rect_s buttons; /* 红绿灯三个按钮的并集，has_buttons 为 false 时无意义 */
} kelp_titlebar_s;

/* 窗口显示后至少调一次（定下网格），之后尺寸、全屏状态变化时调（在 kelp_window_resize
 * 之前）。 */
void kelp_window_set_titlebar(kelp_window_t win, const kelp_titlebar_s *titlebar);
/* 用户要关窗口（windowShouldClose: 里调，然后返回 NO）。Rust 决定：有任务在跑时先问，
 * 确认后发 QUIT（第 1 阶段只有一个窗口，关窗就是退出）。 */
void kelp_window_close_requested(kelp_window_t win);

#define KELP_ANSWER_CANCEL 0
#define KELP_ANSWER_CONFIRM 1

/* 确认框收起了，answer 是 KELP_ANSWER_*（不认识的值按取消）。sheet 的完成回调里调，挂不上时
 * 在 SHOW_DIALOG 的效果回调里调。只往队列里发消息，不碰内部状态，所以任何回调里都可以调；
 * Rust 在下一次 tick 处理，接着可能发下一个 SHOW_DIALOG。窗口释放以后也可以调：
 * kelp_window_free 时挂着的确认 Rust 已经按取消回答了（系统发起的退出答复不退），迟到的回报
 * Rust 记 warn 后丢掉。 */
void kelp_dialog_result(kelp_app_t app, uint64_t id, uint8_t answer);
/* 提示收起了。和 kelp_dialog_result 一样只发消息，窗口释放以后也可以调。用它回报确认框是
 * Swift 的错，debug 构建在下一次 tick 时 panic。 */
void kelp_sheet_ended(kelp_app_t app, uint64_t id);

/* 窗口是不是 key window（windowDidBecomeKey / DidResignKey）。 */
void kelp_window_set_focus(kelp_window_t win, bool focused);
/* 窗口被完全挡住（occlusionState 不含 visible）。 */
void kelp_window_set_occluded(kelp_window_t win, bool occluded);

/* ---- 输入 ---------------------------------------------------------------------------- */

#define KELP_MOD_SHIFT 1
#define KELP_MOD_CTRL 2
#define KELP_MOD_ALT 4
#define KELP_MOD_SUPER 8

typedef enum {
    KELP_ACTION_RELEASE = 0,
    KELP_ACTION_PRESS = 1,
    KELP_ACTION_REPEAT = 2,
} kelp_action_e;

/*
 * 一次按键（keyDown、keyUp、flagsChanged）。
 * - mods：用户实际按着的修饰键（KELP_MOD_*），不管左右。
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
/* kelp_key_s: size 32, align 8; action 0, mods 4, consumed_mods 8, keycode 12, text 16,
 * unshifted_codepoint 24, composing 28 */
typedef struct {
    uint8_t action; /* kelp_action_e */
    uint32_t mods;
    uint32_t consumed_mods;
    uint16_t keycode;
    const char *text;
    uint32_t unshifted_codepoint;
    bool composing;
} kelp_key_s;

/* 返回是否处理了。第 1 阶段窗口在就返回 true。 */
bool kelp_window_key(kelp_window_t win, const kelp_key_s *key);

/*
 * 输入法的预编辑（setMarkedText:selectedRange:replacementRange:）。text 是 marked text 的
 * UTF-8，NULL 或空串表示没有预编辑（清掉）；unmarkText 里调 (win, NULL, 0, 0)。
 * sel_location、sel_length 原样传 selectedRange（UTF-16 单位），Rust 换成字节偏移：越界的
 * 截到末尾（原生拼音会给越界的值），location 是 NSNotFound 时插入点在末尾，落在代理对中间的
 * 往前取整。起止相同是插入点，不同是输入法选中的分句（画粗下划线，插入点在分句末尾）。
 * replacementRange 不传：终端里没有可以让输入法替换的已提交文本。
 * text 不是 UTF-8 时 warn，当作清掉。
 */
void kelp_window_ime_preedit(kelp_window_t win, const char *text, uint64_t sel_location,
                             uint64_t sel_length);
/*
 * 输入法提交文字：组字结束时的 insertText:，以及不在 keyDown 里的 insertText:（表情符号与
 * 符号面板、听写）。keyDown 里不组字时的 insertText 走 kelp_window_key 的 text，不调这里。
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
void kelp_window_ime_commit(kelp_window_t win, const char *text);

/*
 * 一次按键开始了。keyDown 里在 KeyTranslation 之后、interpretKeyEvents 之前调，
 * KeyTranslation 给不出字段、直接 return 的按键不调。flagsChanged 只在 fn 按下时调（keyCode
 * 为 0x3F，即 kVK_Function，地球键也是它；并且 modifierFlags 含 .function）：听写从这里开始。
 * 别的修饰键的按下和松开、松开 fn 都不调。现在只用来结束 IME_CANCEL 之后的屏蔽（见
 * IME_CANCEL），不交给终端。
 */
void kelp_window_key_began(kelp_window_t win);

typedef enum {
    KELP_MOUSE_RELEASE = 0,
    KELP_MOUSE_PRESS = 1,
} kelp_mouse_state_e;

/*
 * 坐标一律是点，原点在 view 左上角，y 向下；Rust 乘 scale。
 * button 是 NSEvent.buttonNumber：0 左、1 右、2 中、3 后退、4 前进，其余忽略。
 * click_count 是 NSEvent.clickCount，只看按下的；不知道时传 0，Rust 自己数。
 */
void kelp_window_mouse_button(kelp_window_t win, uint8_t state, uint8_t button, uint32_t mods,
                              double x, double y, uint8_t click_count);
/* 不到 1 像素的移动 Rust 丢掉。 */
void kelp_window_mouse_move(kelp_window_t win, double x, double y, uint32_t mods);
/* 指针离开 view（mouseExited:）。 */
void kelp_window_mouse_exit(kelp_window_t win);

#define KELP_SCROLL_PRECISE 1 /* hasPreciseScrollingDeltas */

/*
 * 滚动：dx、dy 是 scrollingDeltaX/Y。精确滚动（触控板）时是点，Rust 乘 scale；否则是格数。
 * x、y 是这时指针的位置（点），滚哪个 pane 看它。phase、momentum_phase 是 NSEvent 的
 * phase、momentumPhase 原值，第 1 阶段 Rust 不用。
 */
void kelp_window_scroll(kelp_window_t win, double x, double y, double dx, double dy,
                        uint8_t flags, uint8_t phase, uint8_t momentum_phase, uint32_t mods);

#ifdef __cplusplus
}
#endif

#endif /* KELP_H */
