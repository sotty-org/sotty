//! macOS 字体后端：CoreText 负责字体发现、回退和光栅化。
//!
//! 为什么不用 cosmic-text + swash：macOS 27 的 PingFang 是 `hvgl` 轮廓，swash 画出来是空白；
//! cosmic-text 的回退又会把汉字混进日文字形和宋体。CoreText 两个问题都没有（见设计文档 §3.6）。

use std::collections::HashMap;
use std::ffi::c_void;
use std::fmt;
use std::path::PathBuf;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, SystemTime};

use anyhow::{Context, bail};
use objc2_core_foundation::{
    CFAttributedString, CFDictionary, CFIndex, CFNotificationCenter, CFNotificationName,
    CFNotificationSuspensionBehavior, CFRange, CFRetained, CFString, CFType, CFURL,
    CGAffineTransform, CGFloat, CGPoint, CGRect, Type,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGGlyph, CGImageAlphaInfo, CGRectIsNull,
    CGTextDrawingMode,
};
use objc2_core_text::{
    CTFont, CTFontManagerCopyAvailableFontFamilyNames, CTFontOrientation, CTFontSymbolicTraits,
    CTLine, kCTFontAttributeName, kCTFontManagerRegisteredFontsChangedNotification,
    kCTFontStyleNameKey, kCTFontURLAttribute,
};
use unicode_script::{Script, UnicodeScript};

use super::constraint::{ConstraintMetrics, GlyphSize, NERD_ICON};
use super::{
    CellMetrics, FontBackend, FontConfig, GlyphKind, RasterOutput, Resolved, Style, is_private_use,
};

/// 合成斜体的错切：x' = x + tan(12°) * y
const ITALIC_SKEW: CGAffineTransform = CGAffineTransform {
    a: 1.0,
    b: 0.0,
    c: 0.2126,
    d: 1.0,
    tx: 0.0,
    ty: 0.0,
};
/// 彩色字形缩放后占目标框的比例（与 render-proto 一致）
const COLOR_FILL: f64 = 0.96;
/// 主字体找不到时改用它（每台 Mac 都有）
pub(super) const DEFAULT_FAMILY: &str = "Menlo";
/// 回退列表最多用这么多项（缺字时每项都要查一遍）
pub(super) const MAX_FALLBACK: usize = 16;
const STYLES: [Style; 4] = [
    Style::REGULAR,
    Style::BOLD,
    Style::ITALIC,
    Style::BOLD_ITALIC,
];

/// 一个可以直接光栅化的字体，包含样式合成信息。
#[derive(Clone)]
pub struct Face(pub(super) Arc<FaceInner>);

pub(super) struct FaceInner {
    pub(super) font: CFRetained<CTFont>,
    name: String,
    /// 字体族没有粗体字重时，用描边合成粗体
    synthetic_bold: bool,
    synthetic_italic: bool,
    pub(super) color: bool,
}

// SAFETY: Apple 文档说明 CTFont 不可变，可以被多个操作、队列或线程同时使用
// （Core Text Programming Guide › Overview）。objc2 对所有 toll-free bridged 类型一律不实现
// Send/Sync，这里按文档放开。CTLine 等 layout 对象不在这里，只在单个线程内创建和使用。
unsafe impl Send for FaceInner {}
unsafe impl Sync for FaceInner {}

impl fmt::Debug for Face {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.name)?;
        if self.0.synthetic_bold {
            f.write_str("+bold")?;
        }
        if self.0.synthetic_italic {
            f.write_str("+italic")?;
        }
        Ok(())
    }
}

impl Face {
    pub(super) fn new(
        font: CFRetained<CTFont>,
        synthetic_bold: bool,
        synthetic_italic: bool,
    ) -> Face {
        let name = unsafe { font.post_script_name() }.to_string();
        let color =
            unsafe { font.symbolic_traits() }.contains(CTFontSymbolicTraits::TraitColorGlyphs);
        Face(Arc::new(FaceInner {
            font,
            name,
            synthetic_bold,
            synthetic_italic,
            color,
        }))
    }

    /// 按样式取字体族里的真实字重和斜体，没有就合成
    fn styled(base: &CTFont, style: Style) -> Face {
        let mut font = base.retain();
        let mut synthetic_bold = false;
        let mut synthetic_italic = false;
        if style.bold() {
            let t = CTFontSymbolicTraits::TraitBold;
            // 主字体本身已经带粗体位（例如 font.family 写成 "… Bold"）：向字体族要粗体拿回来的还是它
            // 自己，粗体字和普通字一样粗。这时在它上面合成加粗，只影响粗体、粗斜体两种样式。
            // 用粗体位而不是 weight ≥ Bold（0.4）判断：实测 SemiBold（weight 0.3）也带粗体位，
            // 要粗体同样拿回自己，按 weight 判断会漏掉（设计文档 §3.2）
            if unsafe { base.symbolic_traits() }.contains(t) {
                synthetic_bold = true;
            } else {
                match unsafe { font.copy_with_symbolic_traits(0.0, ptr::null(), t, t) } {
                    Some(b) => font = b,
                    None => synthetic_bold = true,
                }
            }
        }
        if style.italic() {
            let t = CTFontSymbolicTraits::TraitItalic;
            match unsafe { font.copy_with_symbolic_traits(0.0, ptr::null(), t, t) } {
                Some(i) => font = i,
                None => {
                    font = unsafe { font.copy_with_attributes(0.0, &ITALIC_SKEW, None) };
                    synthetic_italic = true;
                }
            }
        }
        Face::new(font, synthetic_bold, synthetic_italic)
    }

    /// 不取字体族里的粗体、斜体字重，直接在这个字体上合成。字重变体缺字（常规有、粗体没有）时用
    fn synthetic(base: &CTFont, style: Style) -> Face {
        let font = if style.italic() {
            unsafe { base.copy_with_attributes(0.0, &ITALIC_SKEW, None) }
        } else {
            base.retain()
        };
        Face::new(font, style.bold(), style.italic())
    }

    /// 按样式取字重；取到的变体没有这段文字里的字时，退回在常规字体上合成（复查：Heiti SC 等
    /// 字体的粗体比常规少一些字，直接用变体会画出 .notdef）
    fn styled_for(regular: &Face, styled: &Face, style: Style, text: &str) -> Face {
        if style == Style::REGULAR || has_glyphs(&styled.0.font, text) {
            styled.clone()
        } else {
            Face::synthetic(&regular.0.font, style)
        }
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }
}

pub struct CoreTextFonts {
    /// 主字体的四种样式，按 Style::index 排
    primary: [Face; 4],
    /// 配置的回退字体，每个都是四种样式，按配置顺序
    fallback: Vec<[Face; 4]>,
    /// 私用区码点在主字体和回退列表里都没有时画它的缺字方框
    last_resort: Face,
    /// 配置里装不上的字体名
    missing: Vec<String>,
    nerd_missing: AtomicBool,
    /// 后台线程探测、加载好的 Nerd Font：枚举已安装的字体族再加载字体要 10–15 ms，放在渲染线程上
    /// 第一次遇到私用区码点时做会卡一帧，所以建字体时就在后台开始。族名有进程级缓存
    /// （[`nerd_families`]），只有第一次和字体变了以后才枚举
    nerd_scan: Mutex<Option<std::thread::JoinHandle<Vec<[Face; 4]>>>>,
    metrics: CellMetrics,
    thicken: bool,
    state: Mutex<ResolveState>,
}

struct ResolveState {
    language: Option<CFRetained<CFString>>,
    /// 回退的粗粒度缓存：同一种文字大概率落在同一个字体上，命中后再确认字体真有这些字
    /// cascade 选中的字体：(常规, 这个样式的字重变体)。命中后按具体的字再判断变体有没有这个字
    by_script: HashMap<(Bucket, Style), (Face, Face)>,
    /// 自动探测到的 Nerd Font（四种样式），按偏好排序。None 表示还没探测（第一次遇到主字体和回退列表
    /// 都没有的私用区码点时才探测，只探测一次）
    nerd: Option<Vec<[Face; 4]>>,
    /// 测试用：代替"按名字从已安装字体里挑出的 Nerd Font 候选"，让测试不依赖本机装了什么字体
    #[cfg(test)]
    nerd_candidates: Option<Vec<String>>,
}

/// 回退缓存的分组：有具体文字（汉字、假名……）按文字分；emoji、箭头、符号这类 Common 文字
/// 按 128 个码点一段的区块分（审查 #5：之前 Common 不缓存，每个新符号都要调一次 CoreText 回退）
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Bucket {
    Script(Script),
    Block(u32),
}

// SAFETY: CFString 不可变，同样适用上面 CoreText 文档里的线程安全说明；并且只在 Mutex 里访问。
unsafe impl Send for ResolveState {}

impl CoreTextFonts {
    pub fn new(cfg: &FontConfig, scale_factor: f64) -> anyhow::Result<CoreTextFonts> {
        let font_px = cfg.size_pt * scale_factor as f32;
        if !(font_px.is_finite() && font_px > 0.0) {
            bail!("字号无效: {} pt × {scale_factor}", cfg.size_pt);
        }
        let px = font_px as CGFloat;
        let mut missing = Vec::new();
        let base = match load_font(&cfg.family, px) {
            Some(f) => f,
            None => {
                log::warn!("没有找到字体 {:?}，改用 {DEFAULT_FAMILY}", cfg.family);
                missing.push(cfg.family.clone());
                load_font(DEFAULT_FAMILY, px).context("没有找到 Menlo")?
            }
        };
        let primary = STYLES.map(|s| Face::styled(&base, s));
        if cfg.fallback.len() > MAX_FALLBACK {
            log::warn!(
                "回退字体列表有 {} 项，只用前 {MAX_FALLBACK} 项",
                cfg.fallback.len()
            );
        }
        let fallback = cfg
            .fallback
            .iter()
            .take(MAX_FALLBACK)
            .filter_map(|name| {
                let font = load_font(name, px);
                if font.is_none() {
                    log::warn!("没有找到回退字体 {name:?}，跳过");
                    missing.push(name.clone());
                }
                font.map(|f| STYLES.map(|s| Face::styled(&f, s)))
            })
            .collect();
        let last_resort = match load_font("LastResort", px) {
            Some(f) => Face::new(f, false, false),
            None => primary[0].clone(),
        };
        let metrics = compute_metrics(&base, font_px)
            .context("计算主字体度量")?
            .with_height(cfg.cell_height);
        log::info!(
            "主字体 {} {font_px}px → cell {}x{} baseline {}",
            primary[0].name(),
            metrics.cell_w,
            metrics.cell_h,
            metrics.baseline
        );
        Ok(CoreTextFonts {
            primary,
            fallback,
            last_resort,
            missing,
            metrics,
            thicken: cfg.thicken,
            state: Mutex::new(ResolveState {
                language: cfg.language.as_deref().map(CFString::from_str),
                by_script: HashMap::new(),
                nerd: None,
                #[cfg(test)]
                nerd_candidates: None,
            }),
            nerd_missing: AtomicBool::new(false),
            nerd_scan: Mutex::new(
                std::thread::Builder::new()
                    .name("sotty-font-scan".into())
                    .spawn(move || load_nerd_fonts(&nerd_families(), px))
                    .ok(),
            ),
        })
    }

    /// 配置里装不上的字体名（主字体和回退列表），给 app 显示给用户
    pub fn missing(&self) -> &[String] {
        &self.missing
    }

    /// 遇到过主字体、回退列表都没有的私用区码点（Nerd Font 图标），并且系统里也没装 Nerd Font。
    /// app 读到 true 时提示一次 "Install a Nerd Font or set font.fallback"
    pub fn nerd_font_missing(&self) -> bool {
        self.nerd_missing.load(Ordering::Relaxed)
    }

    /// 私用区码点在主字体和回退列表里都没有时，从已安装的 Nerd Font 里找（用户选的方案 a：不打包，
    /// 自动探测；theming.md §10.7）
    fn nerd_face(&self, text: &str, style: Style) -> Option<Face> {
        let mut st = self.state.lock().unwrap();
        if st.nerd.is_none() {
            #[cfg(test)]
            let injected = st.nerd_candidates.clone();
            #[cfg(not(test))]
            let injected: Option<Vec<String>> = None;
            let px = self.metrics.font_px as CGFloat;
            let found = match injected {
                Some(names) => load_nerd_fonts(&names, px),
                None => {
                    let scan = self.nerd_scan.lock().unwrap().take();
                    scan.and_then(|h| h.join().ok())
                        .unwrap_or_else(|| load_nerd_fonts(&nerd_families(), px))
                }
            };
            if found.is_empty() {
                log::info!("没有找到已安装的 Nerd Font，私用区图标画缺字方框");
            } else {
                log::info!("自动选用 Nerd Font: {}", found[0][0].name());
            }
            st.nerd = Some(found);
        }
        let nerd = st.nerd.as_ref().unwrap();
        if nerd.is_empty() {
            self.nerd_missing.store(true, Ordering::Relaxed);
        }
        nerd.iter()
            .find(|f| has_glyphs(&f[0].0.font, text))
            .map(|f| Face::styled_for(&f[0], &f[style.index()], style, text))
    }
}

/// 自动探测最多加载这么多个 Nerd Font（按偏好排序后取前几个）
const MAX_NERD_FONTS: usize = 4;

/// 按偏好顺序加载 Nerd Font 候选（最多 MAX_NERD_FONTS 个），每个取四种样式
fn load_nerd_fonts(names: &[String], px: CGFloat) -> Vec<[Face; 4]> {
    // 先过滤掉加载失败的再取前几个，失败的那个由下一个补上
    names
        .iter()
        .filter_map(|name| load_font(name, px))
        .take(MAX_NERD_FONTS)
        .map(|f| STYLES.map(|s| Face::styled(&f, s)))
        .collect()
}

/// 终端渲染会用到的一个字体文件（[`terminal_font_files`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalFontFile {
    pub path: PathBuf,
    pub family: String,
    pub style: String,
    /// 是主字体的某个样式。
    pub primary: bool,
    /// 提供私用区图标（Nerd Font）。
    pub symbols: bool,
}

/// 按 `family`（`[font] family`）找出终端渲染实际会用到的字体文件，规则和 [`CoreTextFonts::new`]、
/// [`CoreTextFonts::nerd_face`] 相同：主字体找不到时是 Menlo，四种样式里真实存在的字重各一个文件；
/// 主字体自己没有 Nerd 图标时，加上自动探测到的第一个 Nerd Font 的常规字重。文件路径取
/// `kCTFontURLAttribute`，同一个文件只列一次。要枚举字体、可能经 fontd，不要在主线程调。
pub fn terminal_font_files(family: &str) -> Vec<TerminalFontFile> {
    // 字号不影响文件。
    let px = 12.0;
    let Some(base) = load_font(family, px).or_else(|| load_font(DEFAULT_FAMILY, px)) else {
        return Vec::new();
    };
    let mut out: Vec<TerminalFontFile> = Vec::new();
    let mut add = |font: &CTFont, primary: bool, symbols: bool| {
        let Some(path) = font_path(font) else {
            return;
        };
        if let Some(seen) = out.iter_mut().find(|f| f.path == path) {
            seen.primary |= primary;
            seen.symbols |= symbols;
            return;
        }
        let style = unsafe { font.name(kCTFontStyleNameKey) }
            .map_or_else(|| "Regular".to_owned(), |s| s.to_string());
        out.push(TerminalFontFile {
            path,
            family: unsafe { font.family_name() }.to_string(),
            style,
            primary,
            symbols,
        });
    };
    // Font Awesome 的文件夹图标，每个完整的 Nerd Font 都有。
    let own_icons = has_glyphs(&base, NERD_PROBE);
    for style in STYLES {
        let face = Face::styled(&base, style);
        add(&face.0.font, true, own_icons && style == Style::REGULAR);
    }
    if !own_icons && let Some(nerd) = nerd_families().iter().find_map(|name| load_font(name, px)) {
        add(&nerd, false, true);
    }
    out
}

/// 判断字体有没有 Nerd 图标时查的码点。
const NERD_PROBE: &str = "\u{f07b}";

/// 字体文件的路径（`kCTFontURLAttribute`）。内存里注册的字体没有路径。
fn font_path(font: &CTFont) -> Option<PathBuf> {
    let url = unsafe { font.attribute(kCTFontURLAttribute) }?;
    url.downcast::<CFURL>().ok()?.to_file_path()
}

/// 已安装的 Nerd Font 族名（[`nerd_font_families`] 排好序的），进程里共用一份。每建一次字体后端
/// （新窗口、拖 tab 的缩略图）都要它，枚举已安装的字体族却要经 fontd：【实测】建好字体马上查
/// Nerd 图标要等 7.6–7.8 ms，命中缓存 0.55 ms（sotty-render.md §3.3）。字体装上、卸掉以后作废重扫（[`FontStamp`]），
/// 新开的窗口照样找得到新装的 Nerd Font；已经开着的窗口不变（各自的 `ResolveState::nerd`）。
fn nerd_families() -> Arc<[String]> {
    static CACHE: FamilyCache = Mutex::new(None);
    watch_font_changes();
    cached_families(&CACHE, FontStamp::now(&watched_font_dirs()), || {
        nerd_font_families(&installed_families())
    })
}

/// 缓存的 Nerd Font 族名和当时的 [`FontStamp`]
type FamilyCache = Mutex<Option<(FontStamp, Arc<[String]>)>>;

/// `stamp` 和缓存的一样就用缓存，否则调 `scan` 重扫再存。字体目录刚改过（`stamp.settled` 为 false）
/// 时只扫不存，缓存也不碰。`stamp` 要在扫描之前取：扫描期间字体
/// 又变了，存进去的是旧的 stamp，下次照样重扫。扫描时不拿锁，两个线程同时没命中就各扫一次。
fn cached_families(
    cache: &FamilyCache,
    stamp: FontStamp,
    scan: impl FnOnce() -> Vec<String>,
) -> Arc<[String]> {
    if !stamp.settled {
        return scan().into();
    }
    if let Some((cached, names)) = &*cache.lock().unwrap()
        && *cached == stamp
    {
        return names.clone();
    }
    let names: Arc<[String]> = scan().into();
    *cache.lock().unwrap() = Some((stamp, names.clone()));
    names
}

/// 已安装的字体变没变。两个来源：
/// - CoreText 的字体变更通知（`kCTFontManagerRegisteredFontsChangedNotification`）来一次，
///   `changes` 加一。【实测】别的进程注册、注销字体时会收到，送在主线程的 run loop 上（主线程不跑
///   run loop 就收不到），在哪个线程登记都一样；
/// - 用户字体目录的修改时间：拷进 `~/Library/Fonts` 这种装法发不发通知【未查】，目录的修改时间
///   一定会变。目录刚改过时 fontd 可能还没收录新字体，这时扫到的结果不缓存（`settled`，
///   [`FONT_DIR_SETTLE`]），否则会带着新的修改时间存下不含新字体的结果，之后新开的窗口都找不到它。
#[derive(Clone, Debug, PartialEq)]
struct FontStamp {
    changes: u64,
    dirs: Vec<Option<SystemTime>>,
    /// 每个字体目录都至少 [`FONT_DIR_SETTLE`] 没改过了
    settled: bool,
}

/// 字体目录改过以后多久之内不缓存扫描结果。fontd 收录拷进来的字体要多久【未查】，取 10 s 留余量；
/// 代价只是装字体后 10 s 内新建的字体后端各扫一次，和缓存之前一样。
const FONT_DIR_SETTLE: Duration = Duration::from_secs(10);

/// 字体变更通知来过几次
static FONT_CHANGES: AtomicU64 = AtomicU64::new(0);

impl FontStamp {
    fn now(dirs: &[PathBuf]) -> FontStamp {
        FontStamp::at(dirs, SystemTime::now())
    }

    /// `now` 是现在的时刻（测试注入）
    fn at(dirs: &[PathBuf], now: SystemTime) -> FontStamp {
        let dirs: Vec<Option<SystemTime>> = dirs
            .iter()
            .map(|d| std::fs::metadata(d).and_then(|m| m.modified()).ok())
            .collect();
        // 修改时间在现在之后（系统时钟往回调过）也当作刚改过
        let settled = dirs.iter().flatten().all(|&modified| {
            now.duration_since(modified)
                .is_ok_and(|age| age >= FONT_DIR_SETTLE)
        });
        FontStamp {
            changes: FONT_CHANGES.load(Ordering::Acquire),
            dirs,
            settled,
        }
    }
}

/// 换掉 [`nerd_families`] 看的目录，只有测试设（见 `a_font_change_notification_rescans_the_nerd_families`）：
/// 本机的字体目录 10 s 内改过时（用户刚装过字体）进程级缓存不缓存，测缓存的测试就会挂，而且很难想到
/// 是这个原因。设了以后整个测试进程都用它。
static WATCHED_DIRS: Mutex<Option<Vec<PathBuf>>> = Mutex::new(None);

/// [`nerd_families`] 看哪些目录的修改时间：平时是 [`font_dirs`]
fn watched_font_dirs() -> Vec<PathBuf> {
    WATCHED_DIRS
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(font_dirs)
}

/// 装字体会改的目录：用户的和本机的。系统字体目录只随系统更新变
fn font_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Library/Fonts"))
        .into_iter()
        .collect();
    dirs.push(PathBuf::from("/Library/Fonts"));
    dirs
}

/// 登记字体变更通知，进程里一次，之后不撤
fn watch_font_changes() {
    static ONCE: Once = Once::new();
    unsafe extern "C-unwind" fn changed(
        _: *mut CFNotificationCenter,
        _: *mut c_void,
        _: *const CFNotificationName,
        _: *const c_void,
        _: *const CFDictionary,
    ) {
        FONT_CHANGES.fetch_add(1, Ordering::Release);
    }
    ONCE.call_once(|| {
        let Some(center) = CFNotificationCenter::local_center() else {
            return;
        };
        // SAFETY: 回调只加一个计数；observer 只用来区分登记，取一个静态量的地址，进程结束前都有效。
        unsafe {
            center.add_observer(
                ptr::from_ref(&FONT_CHANGES).cast(),
                Some(changed),
                Some(kCTFontManagerRegisteredFontsChangedNotification),
                ptr::null(),
                CFNotificationSuspensionBehavior::DeliverImmediately,
            );
        }
    });
}

/// 系统里已安装的字体族名
/// 是英文族名，不是本地化的显示名；哪个线程都能调（app 用它猜写错的字体名）。
pub fn installed_families() -> Vec<String> {
    let names = unsafe { CTFontManagerCopyAvailableFontFamilyNames() };
    let names: &objc2_core_foundation::CFArray<CFString> = unsafe { names.cast_unchecked() };
    (0..names.len())
        .filter_map(|i| names.get(i))
        .map(|n| n.to_string())
        .collect()
}

/// 名字像 Nerd Font 的字体族，按偏好排序：Symbols Nerd Font Mono → Symbols Nerd Font →
/// 等宽版（Nerd Font Mono / NFM）→ 普通版（Nerd Font / NF）→ 比例版（Nerd Font Propo / NFP）。Nerd Fonts 的命名是 "<字体> Nerd Font [Mono|Propo]"，
/// 或者缩写成 "<字体> NF / NFM / NFP"（例如 Maple Mono NF CN）
pub(super) fn nerd_font_families(names: &[String]) -> Vec<String> {
    let is_nerd = |n: &str| {
        n.to_ascii_lowercase().contains("nerd font")
            || n.split_whitespace()
                .any(|w| matches!(w, "NF" | "NFM" | "NFP"))
    };
    // 只看 Nerd 后缀判断变体：底字体名里的 Mono（JetBrainsMono、Maple Mono）不算等宽版
    let rank = |n: &str| {
        let l = n.to_ascii_lowercase();
        let has = |w: &str| n.split_whitespace().any(|x| x == w);
        if l == "symbols nerd font mono" {
            0
        } else if l == "symbols nerd font" {
            1
        } else if l.contains("nerd font mono") || has("NFM") {
            2
        } else if l.contains("nerd font propo") || has("NFP") {
            4
        } else {
            3
        }
    };
    let mut out: Vec<String> = names.iter().filter(|n| is_nerd(n)).cloned().collect();
    out.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
    out.dedup();
    out
}

impl FontBackend for CoreTextFonts {
    type Face = Face;

    fn metrics(&self) -> CellMetrics {
        self.metrics
    }

    /// 选字顺序：主字体 → 配置的回退列表 → 系统 cascade。私用区码点不交给 cascade：
    /// 别的字体会在私用区放自己的字形（例如 STIX Two Math 在 U+E0A0 有一个数学符号），
    /// 画出来是错字，比缺字方框更糟。
    fn resolve(&self, text: &str, style: Style) -> Resolved<Face> {
        let primary = &self.primary[style.index()];
        if has_glyphs(&primary.0.font, text) {
            return resolved(primary.clone());
        }
        if style != Style::REGULAR && has_glyphs(&self.primary[0].0.font, text) {
            return resolved(Face::synthetic(&self.primary[0].0.font, style));
        }
        // 每个字体判断一次约 0.2 µs（实测），结果由字形缓存记住，所以不进按段缓存：
        // 按段缓存只放 cascade 的结果，否则会盖过回退列表的顺序
        if let Some(fb) = self
            .fallback
            .iter()
            .find(|f| has_glyphs(&f[0].0.font, text))
        {
            return resolved(Face::styled_for(&fb[0], &fb[style.index()], style, text));
        }
        if text.chars().any(is_private_use) {
            return resolved(
                self.nerd_face(text, style)
                    .unwrap_or_else(|| self.last_resort.clone()),
            );
        }
        let bucket = text
            .chars()
            .map(|c| c.script())
            .find(|s| !matches!(s, Script::Common | Script::Inherited | Script::Unknown))
            .map(Bucket::Script)
            .or_else(|| text.chars().next().map(|c| Bucket::Block(c as u32 >> 7)));
        let language = {
            let st = self.state.lock().unwrap();
            if let Some(b) = bucket
                && let Some((regular, styled)) = st.by_script.get(&(b, style))
                && has_glyphs(&regular.0.font, text)
            {
                return resolved(Face::styled_for(regular, styled, style, text));
            }
            st.language.clone()
        };
        // 用常规样式的主字体做回退，让 cascade 按常规字重选，再按样式取字重或合成
        let s = CFString::from_str(text);
        let range = CFRange {
            location: 0,
            length: utf16_len(text) as CFIndex,
        };
        // CoreText 回退可能要 1 ms，期间不持锁，worker 之间不互相排队
        let fallback = unsafe {
            self.primary[0]
                .0
                .font
                .for_string_with_language(&s, range, language.as_deref())
        };
        let regular = Face::new(fallback.retain(), false, false);
        let styled = Face::styled(&fallback, style);
        let face = Face::styled_for(&regular, &styled, style, text);
        if let Some(b) = bucket {
            self.state
                .lock()
                .unwrap()
                .by_script
                .insert((b, style), (regular, styled));
        }
        resolved(face)
    }

    fn rasterize(&self, text: &str, resolved: &Resolved<Face>, span: u8) -> RasterOutput {
        let face = &resolved.face.0;
        let span_px = self.metrics.cell_w as f64 * span.max(1) as f64;
        // Nerd Font 图标：缩放、对齐到 span 格（网格在后一格是空格时给 2，否则 1）
        let mut chars = text.chars();
        let icon = matches!((chars.next(), chars.next()), (Some(c), None) if is_private_use(c))
            && !Arc::ptr_eq(&resolved.face.0, &self.last_resort.0);
        match resolved.kind {
            GlyphKind::Mask if icon => {
                self.raster_mask(face, text, span_px, Some(span.clamp(1, 2)))
            }
            GlyphKind::Mask => self.raster_mask(face, text, span_px, None),
            GlyphKind::Color => self.raster_color(face, text, span_px),
        }
    }
}

fn resolved(face: Face) -> Resolved<Face> {
    let kind = if face.0.color {
        GlyphKind::Color
    } else {
        GlyphKind::Mask
    };
    Resolved { face, kind }
}

impl CoreTextFonts {
    /// `constrain`：Nerd Font 图标在几格里约束（见 `constraint.rs`），None 表示照原样画
    fn raster_mask(
        &self,
        face: &FaceInner,
        text: &str,
        span_px: f64,
        constrain: Option<u8>,
    ) -> RasterOutput {
        let Some(shape) = Shape::new(&face.font, text) else {
            return RasterOutput::default();
        };
        let stroke = if face.synthetic_bold {
            (self.metrics.font_px as f64 / 24.0).max(1.0)
        } else {
            0.0
        };
        let bounds = shape.bounds(&face.font);
        if let Some(width) = constrain
            && !CGRectIsNull(bounds)
            && bounds.size.width > 0.0
            && bounds.size.height > 0.0
        {
            return self.raster_constrained(face, &shape, bounds, stroke, width);
        }
        let Some(bx) = PixelBox::around(bounds, 1.0 + stroke) else {
            return RasterOutput::default();
        };
        let mut pixels = vec![0u8; bx.w * bx.h];
        let info = CGImageAlphaInfo::Only.0;
        let Some(ctx) = (unsafe {
            CGBitmapContextCreate(
                pixels.as_mut_ptr() as *mut c_void,
                bx.w,
                bx.h,
                8,
                bx.w,
                None,
                info,
            )
        }) else {
            log::warn!("CGBitmapContextCreate 失败: {}x{}", bx.w, bx.h);
            return RasterOutput::default();
        };
        CGContext::set_should_antialias(Some(&ctx), true);
        CGContext::set_allows_font_smoothing(Some(&ctx), self.thicken);
        CGContext::set_should_smooth_fonts(Some(&ctx), self.thicken);
        CGContext::set_gray_fill_color(Some(&ctx), 1.0, 1.0);
        if face.synthetic_bold {
            CGContext::set_text_drawing_mode(Some(&ctx), CGTextDrawingMode::FillStroke);
            CGContext::set_line_width(Some(&ctx), stroke);
        }
        shape.draw(
            &face.font,
            &ctx,
            CGPoint {
                x: -bx.x0,
                y: -bx.y0,
            },
        );
        drop(ctx);
        // 回退字体的 advance 与格宽不一致时（例如 CJK 字体 1em < 2 格）水平居中
        let advance = shape.advance(&face.font);
        let pen_x = if (advance - span_px).abs() > 0.5 {
            ((span_px - advance) / 2.0).round()
        } else {
            0.0
        };
        RasterOutput {
            kind: Some(GlyphKind::Mask),
            width: bx.w as u16,
            height: bx.h as u16,
            offset: [
                (pen_x + bx.x0) as i16,
                (self.metrics.baseline as f64 - bx.y1) as i16,
            ],
            pixels,
        }
    }

    /// 按 [`NERD_ICON`] 把字形缩放、对齐到 `width` 格里再画。坐标先换到"格子左下角为原点、y 向上"，
    /// 算出约束后的矩形，再用 CTM 把字形映射过去
    fn raster_constrained(
        &self,
        face: &FaceInner,
        shape: &Shape,
        b: CGRect,
        stroke: f64,
        width: u8,
    ) -> RasterOutput {
        let m = self.metrics;
        let cell_h = m.cell_h as f64;
        let baseline_from_bottom = cell_h - m.baseline as f64;
        let glyph = GlyphSize {
            width: b.size.width,
            height: b.size.height,
            x: b.origin.x,
            y: b.origin.y + baseline_from_bottom,
        };
        let metrics = ConstraintMetrics {
            cell_width: m.cell_w as u32,
            cell_height: m.cell_h as u32,
            face_width: m.cell_w as f64,
            face_height: cell_h,
            face_y: 0.0,
        };
        let c = NERD_ICON.constrain(glyph, metrics, width);
        let (sx, sy) = (c.width / b.size.width, c.height / b.size.height);
        let rect = CGRect {
            origin: CGPoint { x: c.x, y: c.y },
            size: objc2_core_foundation::CGSize {
                width: c.width,
                height: c.height,
            },
        };
        let Some(bx) = PixelBox::around(rect, 1.0 + stroke) else {
            return RasterOutput::default();
        };
        let mut pixels = vec![0u8; bx.w * bx.h];
        let Some(ctx) = (unsafe {
            CGBitmapContextCreate(
                pixels.as_mut_ptr() as *mut c_void,
                bx.w,
                bx.h,
                8,
                bx.w,
                None,
                CGImageAlphaInfo::Only.0,
            )
        }) else {
            log::warn!("CGBitmapContextCreate 失败: {}x{}", bx.w, bx.h);
            return RasterOutput::default();
        };
        CGContext::set_should_antialias(Some(&ctx), true);
        CGContext::set_allows_font_smoothing(Some(&ctx), self.thicken);
        CGContext::set_should_smooth_fonts(Some(&ctx), self.thicken);
        CGContext::set_gray_fill_color(Some(&ctx), 1.0, 1.0);
        if face.synthetic_bold {
            CGContext::set_text_drawing_mode(Some(&ctx), CGTextDrawingMode::FillStroke);
            CGContext::set_line_width(Some(&ctx), stroke);
        }
        // 字形坐标 (gx, gy)（笔位置为原点）→ 位图坐标：
        // (c.x + (gx - b.x)·sx - bx.x0, c.y + (gy - b.y)·sy - bx.y0)
        CGContext::translate_ctm(
            Some(&ctx),
            c.x - b.origin.x * sx - bx.x0,
            c.y - b.origin.y * sy - bx.y0,
        );
        CGContext::scale_ctm(Some(&ctx), sx, sy);
        shape.draw(&face.font, &ctx, CGPoint { x: 0.0, y: 0.0 });
        drop(ctx);
        RasterOutput {
            kind: Some(GlyphKind::Mask),
            width: bx.w as u16,
            height: bx.h as u16,
            offset: [bx.x0 as i16, (cell_h - bx.y1) as i16],
            pixels,
        }
    }

    fn raster_color(&self, face: &FaceInner, text: &str, span_px: f64) -> RasterOutput {
        let Some(shape) = Shape::new(&face.font, text) else {
            return RasterOutput::default();
        };
        let b = shape.bounds(&face.font);
        if CGRectIsNull(b) || b.size.width <= 0.0 || b.size.height <= 0.0 {
            return RasterOutput::default();
        }
        // 直接按目标尺寸光栅化：等比缩放到 span 格 × 1 行
        let cell_h = self.metrics.cell_h as f64;
        let k = (span_px / b.size.width).min(cell_h / b.size.height) * COLOR_FILL;
        let size = unsafe { face.font.size() } * k;
        let font = unsafe { face.font.copy_with_attributes(size, ptr::null(), None) };
        let Some(shape) = Shape::new(&font, text) else {
            return RasterOutput::default();
        };
        let Some(bx) = PixelBox::around(shape.bounds(&font), 1.0) else {
            return RasterOutput::default();
        };
        let mut pixels = vec![0u8; bx.w * bx.h * 4];
        let space = CGColorSpace::new_device_rgb();
        // PremultipliedLast + 默认字节序 = 内存里依次是 R G B A，已预乘
        let info = CGImageAlphaInfo::PremultipliedLast.0;
        let Some(ctx) = (unsafe {
            CGBitmapContextCreate(
                pixels.as_mut_ptr() as *mut c_void,
                bx.w,
                bx.h,
                8,
                bx.w * 4,
                space.as_deref(),
                info,
            )
        }) else {
            log::warn!("CGBitmapContextCreate(RGBA) 失败: {}x{}", bx.w, bx.h);
            return RasterOutput::default();
        };
        CGContext::set_should_antialias(Some(&ctx), true);
        shape.draw(
            &font,
            &ctx,
            CGPoint {
                x: -bx.x0,
                y: -bx.y0,
            },
        );
        drop(ctx);
        // 彩色字体里也有单色的轮廓字形（比如单独的区域指示符 🇨：虚线框里一个字母），按上下文的
        // 填充色画，默认是黑的，深色背景上就看不见。这种字形每个像素都是纯黑：改成蒙版，按前景色画
        let kind = if pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[..3] == [0, 0, 0])
        {
            pixels = pixels.as_chunks::<4>().0.iter().map(|p| p[3]).collect();
            GlyphKind::Mask
        } else {
            GlyphKind::Color
        };
        RasterOutput {
            kind: Some(kind),
            width: bx.w as u16,
            height: bx.h as u16,
            offset: [
                ((span_px - bx.w as f64) / 2.0).round() as i16,
                ((cell_h - bx.h as f64) / 2.0).round() as i16,
            ],
            pixels,
        }
    }
}

/// 单字形走 CTFontDrawGlyphs；多码点 cluster（组合字符、ZWJ、VS16）交给 CTLine 排版。
enum Shape {
    Glyph(CGGlyph),
    Line(CFRetained<CTLine>),
}

impl Shape {
    fn new(font: &CTFont, text: &str) -> Option<Shape> {
        let mut chars: Vec<u16> = text.encode_utf16().collect();
        if chars.is_empty() {
            return None;
        }
        if text.chars().nth(1).is_none() {
            let mut glyphs = [0 as CGGlyph; 2];
            let ok = unsafe {
                font.glyphs_for_characters(
                    NonNull::new(chars.as_mut_ptr())?,
                    NonNull::new(glyphs.as_mut_ptr())?,
                    chars.len() as CFIndex,
                )
            };
            if ok {
                return Some(Shape::Glyph(glyphs[0]));
            }
        }
        let s = CFString::from_str(text);
        let key: &CFString = unsafe { kCTFontAttributeName };
        let attrs = CFDictionary::<CFString, CFType>::from_slices(&[key], &[font.as_ref()]);
        let attributed = unsafe { CFAttributedString::new(None, Some(&s), Some(attrs.as_ref())) }?;
        Some(Shape::Line(unsafe {
            CTLine::with_attributed_string(&attributed)
        }))
    }

    /// 字形图像的包围盒，坐标系原点在笔位置、y 向上
    fn bounds(&self, font: &CTFont) -> CGRect {
        match self {
            Shape::Glyph(g) => unsafe {
                font.bounding_rects_for_glyphs(
                    CTFontOrientation::Horizontal,
                    NonNull::from(g),
                    ptr::null_mut(),
                    1,
                )
            },
            Shape::Line(line) => unsafe { line.image_bounds(None) },
        }
    }

    fn advance(&self, font: &CTFont) -> f64 {
        match self {
            Shape::Glyph(g) => unsafe {
                font.advances_for_glyphs(
                    CTFontOrientation::Horizontal,
                    NonNull::from(g),
                    ptr::null_mut(),
                    1,
                )
            },
            Shape::Line(line) => unsafe {
                line.typographic_bounds(ptr::null_mut(), ptr::null_mut(), ptr::null_mut())
            },
        }
    }

    fn draw(&self, font: &CTFont, ctx: &CGContext, origin: CGPoint) {
        match self {
            Shape::Glyph(g) => unsafe {
                font.draw_glyphs(NonNull::from(g), NonNull::from(&origin), 1, ctx)
            },
            Shape::Line(line) => {
                CGContext::set_text_position(Some(ctx), origin.x, origin.y);
                unsafe { line.draw(ctx) };
            }
        }
    }
}

/// 把包围盒向外扩 pad 并对齐到整数像素。y 向上：y0 是底边，y1 是顶边。
pub(super) struct PixelBox {
    pub(super) x0: f64,
    pub(super) y0: f64,
    pub(super) y1: f64,
    pub(super) w: usize,
    pub(super) h: usize,
}

impl PixelBox {
    pub(super) fn around(b: CGRect, pad: f64) -> Option<PixelBox> {
        if CGRectIsNull(b) || b.size.width <= 0.0 || b.size.height <= 0.0 {
            return None;
        }
        let x0 = (b.origin.x - pad).floor();
        let y0 = (b.origin.y - pad).floor();
        let x1 = (b.origin.x + b.size.width + pad).ceil();
        let y1 = (b.origin.y + b.size.height + pad).ceil();
        Some(PixelBox {
            x0,
            y0,
            y1,
            w: (x1 - x0) as usize,
            h: (y1 - y0) as usize,
        })
    }
}

/// 按族名、PostScript 名或全名加载字体。全名带字重（例如 "Maple Mono NF CN Medium"，
/// 从 Otty 迁移过来的配置就是这样写的）时，CoreText 返回的就是那个字重。
/// CoreText 找不到时会静默换成别的字体（Helvetica），这里认出来返回 None
pub(super) fn load_font(name: &str, px: CGFloat) -> Option<CFRetained<CTFont>> {
    let font = unsafe { CTFont::with_name(&CFString::from_str(name), px, ptr::null()) };
    let names = unsafe {
        [
            font.family_name(),
            font.post_script_name(),
            font.full_name(),
            font.display_name(),
        ]
    };
    names
        .iter()
        .any(|n| n.to_string().eq_ignore_ascii_case(name))
        .then_some(font)
}

pub(super) fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// 字体是否能直接画出 text 里的每个码点
fn has_glyphs(font: &CTFont, text: &str) -> bool {
    let mut chars: Vec<u16> = text.encode_utf16().collect();
    let mut glyphs = vec![0 as CGGlyph; chars.len()];
    let (Some(c), Some(g)) = (
        NonNull::new(chars.as_mut_ptr()),
        NonNull::new(glyphs.as_mut_ptr()),
    ) else {
        return false;
    };
    unsafe { font.glyphs_for_characters(c, g, chars.len() as CFIndex) }
}

fn compute_metrics(font: &CTFont, font_px: f32) -> anyhow::Result<CellMetrics> {
    let Some(Shape::Glyph(m)) = Shape::new(font, "M") else {
        bail!("主字体没有 'M'")
    };
    let advance = unsafe {
        font.advances_for_glyphs(
            CTFontOrientation::Horizontal,
            NonNull::from(&m),
            ptr::null_mut(),
            1,
        )
    };
    unsafe {
        Ok(CellMetrics::from_font(
            font_px,
            advance,
            font.ascent(),
            font.descent(),
            font.leading(),
            // CoreText 的下划线位置是相对基线的 y（向上为正），下划线在基线下方所以是负数
            -font.underline_position(),
            font.underline_thickness(),
            font.x_height(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 主字体的文件按 kCTFontURLAttribute 找到；找不到的族名和渲染一样退回 Menlo。Menlo 没有
    /// Nerd 图标，所以主字体不带 symbols。
    #[test]
    fn terminal_font_files_follow_the_renderer() {
        let menlo = terminal_font_files("Menlo");
        assert!(!menlo.is_empty());
        let regular = &menlo[0];
        assert!(regular.primary && !regular.symbols);
        assert_eq!(regular.family, "Menlo");
        assert!(regular.path.is_file(), "{:?}", regular.path);
        assert!(
            menlo
                .iter()
                .filter(|f| f.primary)
                .all(|f| f.family == "Menlo")
        );
        let mut paths: Vec<_> = menlo.iter().map(|f| &f.path).collect();
        paths.dedup();
        assert_eq!(paths.len(), menlo.len(), "one entry per file");
        let missing = terminal_font_files("No Such Font Family 9f2c");
        assert_eq!(missing[0], menlo[0]);
    }

    fn fonts(thicken: bool) -> CoreTextFonts {
        let cfg = FontConfig {
            family: "Menlo".into(),
            size_pt: 14.0,
            fallback: Vec::new(),
            cell_height: 1.0,
            language: Some("zh-Hans".into()),
            thicken,
        };
        CoreTextFonts::new(&cfg, 2.0).unwrap()
    }

    fn raster(
        f: &CoreTextFonts,
        text: &str,
        style: Style,
        span: u8,
    ) -> (Resolved<Face>, RasterOutput) {
        let r = f.resolve(text, style);
        let out = f.rasterize(text, &r, span);
        (r, out)
    }

    fn coverage(out: &RasterOutput) -> u64 {
        out.pixels.iter().map(|&p| p as u64).sum()
    }

    fn fonts_with(family: &str, fallback: &[&str]) -> CoreTextFonts {
        let cfg = FontConfig {
            family: family.into(),
            size_pt: 14.0,
            fallback: fallback.iter().map(|s| s.to_string()).collect(),
            cell_height: 1.0,
            language: Some("zh-Hans".into()),
            thicken: false,
        };
        CoreTextFonts::new(&cfg, 2.0).unwrap()
    }

    fn face_of(f: &CoreTextFonts, c: char) -> String {
        f.resolve(&c.to_string(), Style::REGULAR)
            .face
            .name()
            .to_owned()
    }

    #[test]
    fn fallback_list_comes_before_system_cascade() {
        // 系统 cascade 给 zh-Hans 的汉字选 PingFang；列表里的 Hiragino 要排在它前面
        let f = fonts_with("Menlo", &["Hiragino Sans"]);
        assert!(
            face_of(&f, '中').starts_with("HiraginoSans"),
            "{}",
            face_of(&f, '中')
        );
        assert_eq!(face_of(&f, 'a'), "Menlo-Regular");
        // 粗体取回退字体自己的字重
        let bold = f.resolve("中", Style::BOLD).face;
        assert!(bold.name().starts_with("HiraginoSans") && !bold.0.synthetic_bold);
        assert!(f.missing().is_empty());
    }

    #[test]
    fn missing_fonts_are_reported_and_primary_becomes_menlo() {
        let f = fonts_with(
            "No Such Font Sotty",
            &["Nor This One Sotty", "Hiragino Sans"],
        );
        assert_eq!(f.primary[0].name(), "Menlo-Regular");
        assert_eq!(f.missing(), ["No Such Font Sotty", "Nor This One Sotty"]);
        assert!(face_of(&f, '中').starts_with("HiraginoSans"));
    }

    /// 复查：配置里写字体全名（带字重）也要认，并且用那个字重
    #[test]
    fn full_names_are_matched_with_their_weight() {
        let f = fonts_with("Menlo Bold", &["Hiragino Sans W6"]);
        assert!(f.missing().is_empty(), "{:?}", f.missing());
        assert_eq!(f.primary[0].name(), "Menlo-Bold");
        assert_eq!(face_of(&f, '中'), "HiraginoSans-W6");
        // 找不到的仍然报出来，不会被 CoreText 静默换成 Helvetica
        let f = fonts_with("Menlo Nope", &[]);
        assert_eq!(f.missing(), ["Menlo Nope"]);
    }

    /// 复查：回退列表只用前 MAX_FALLBACK 项
    #[test]
    fn fallback_list_is_capped() {
        let mut list = vec!["Menlo"; MAX_FALLBACK];
        list.push("Hiragino Sans");
        let f = fonts_with("Menlo", &list);
        assert_eq!(f.fallback.len(), MAX_FALLBACK);
        assert!(!face_of(&f, '中').starts_with("HiraginoSans"));
    }

    /// Heiti SC 常规有、粗体没有的字（复查找到 193 个这样的组合）
    fn heiti_bold_gap() -> (CFRetained<CTFont>, char) {
        let heiti = load_font("Heiti SC", 28.0).expect("macOS 自带 Heiti SC");
        let bold = Face::styled(&heiti, Style::BOLD);
        assert!(!bold.0.synthetic_bold, "Heiti SC 应当有真的粗体");
        let menlo = load_font("Menlo", 28.0).unwrap();
        let c = (0x2000..0x10000)
            .filter_map(char::from_u32)
            .find(|c| {
                let t = c.to_string();
                has_glyphs(&heiti, &t) && !has_glyphs(&bold.0.font, &t) && !has_glyphs(&menlo, &t)
            })
            .expect("没找到 Heiti SC 粗体缺的字，这条测试测不到东西");
        (heiti, c)
    }

    /// 复查：回退字体的粗体、斜体变体缺字时，在常规字体上合成，不能画 .notdef
    #[test]
    fn styled_variant_without_the_glyph_falls_back_to_synthesis() {
        let (_, c) = heiti_bold_gap();
        let f = fonts_with("Menlo", &["Heiti SC"]);
        let t = c.to_string();
        for style in [Style::BOLD, Style::BOLD_ITALIC] {
            let r = f.resolve(&t, style);
            assert!(
                has_glyphs(&r.face.0.font, &t),
                "U+{:04X} {style:?} 落到 {}，没有这个字",
                c as u32,
                r.face.name()
            );
            assert!(r.face.0.synthetic_bold);
        }
    }

    /// 复查：不配回退列表时，cascade 选的字体也有同样的问题。扫一遍 BMP 的符号和汉字，
    /// 每个能画出来的字，在每种样式下选到的字体都要真有这个字
    #[test]
    fn every_style_resolves_to_a_face_with_the_glyph() {
        let f = fonts(false);
        let mut bad = Vec::new();
        for c in (0x2000..0xa000).filter_map(char::from_u32) {
            let t = c.to_string();
            if is_private_use(c) || face_of(&f, c) == "LastResort" {
                continue;
            }
            for style in [Style::BOLD, Style::ITALIC, Style::BOLD_ITALIC] {
                let r = f.resolve(&t, style);
                if !has_glyphs(&r.face.0.font, &t) {
                    bad.push((c, style, r.face.name().to_owned()));
                }
            }
        }
        assert!(
            bad.is_empty(),
            "{} 个组合缺字，例如 {:?}",
            bad.len(),
            &bad[..bad.len().min(5)]
        );
    }

    /// 测试里的 Nerd Font 候选：不依赖本机装了什么字体
    fn with_nerd(f: CoreTextFonts, candidates: &[&str]) -> CoreTextFonts {
        f.state.lock().unwrap().nerd_candidates =
            Some(candidates.iter().map(|s| s.to_string()).collect());
        f
    }

    #[test]
    fn nerd_font_names_are_recognized_and_ranked() {
        let names: Vec<String> = [
            "Menlo",
            "Maple Mono NF CN",
            "JetBrainsMono NF",
            "JetBrainsMono NFP",
            "JetBrainsMono Nerd Font",
            "JetBrainsMono NFM",
            "Symbols Nerd Font",
            "JetBrainsMono Nerd Font Mono",
            "Symbols Nerd Font Mono",
            "JetBrainsMono Nerd Font Propo",
            "NFL Sports",
            "Conformist",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // 底字体名里的 Mono 不算等宽版（复查）
        assert_eq!(
            nerd_font_families(&names),
            [
                "Symbols Nerd Font Mono",
                "Symbols Nerd Font",
                "JetBrainsMono NFM",
                "JetBrainsMono Nerd Font Mono",
                "JetBrainsMono NF",
                "JetBrainsMono Nerd Font",
                "Maple Mono NF CN",
                "JetBrainsMono NFP",
                "JetBrainsMono Nerd Font Propo",
            ]
        );
        // 加载失败的不占名额：前面装不上的由后面补上
        let names: Vec<String> = ["No Such NF A", "No Such NF B", "Menlo"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(load_nerd_fonts(&names, 28.0).len(), 1);
        // 系统字体列表能读出来
        assert!(installed_families().iter().any(|n| n == "Menlo"));
    }

    fn stamp(changes: u64) -> FontStamp {
        FontStamp {
            changes,
            dirs: Vec::new(),
            settled: true,
        }
    }

    /// 字体目录刚改过：每次都扫，结果不进缓存；稳定下来以后照常缓存
    #[test]
    fn a_font_dir_changed_moments_ago_is_not_cached() {
        let cache = Mutex::new(None);
        let scans = std::cell::Cell::new(0);
        let scan = || {
            scans.set(scans.get() + 1);
            vec![format!("Scan {} NF", scans.get())]
        };
        let fresh = FontStamp {
            settled: false,
            ..stamp(0)
        };
        assert_eq!(
            &*cached_families(&cache, fresh.clone(), scan),
            ["Scan 1 NF"]
        );
        assert_eq!(&*cached_families(&cache, fresh, scan), ["Scan 2 NF"]);
        assert!(cache.lock().unwrap().is_none(), "刚改过的结果进了缓存");
        assert_eq!(&*cached_families(&cache, stamp(0), scan), ["Scan 3 NF"]);
        assert_eq!(&*cached_families(&cache, stamp(0), scan), ["Scan 3 NF"]);
    }

    /// 目录改过不到 FONT_DIR_SETTLE 不算稳定，修改时间在将来也不算；没有这个目录算稳定
    #[test]
    fn a_font_stamp_settles_once_the_dirs_stop_changing() {
        let dir = std::env::temp_dir().join(format!("sotty-font-settle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dirs = std::slice::from_ref(&dir);
        let now = SystemTime::now();
        assert!(FontStamp::at(dirs, now).settled, "没有这个目录也不稳定");
        std::fs::create_dir(&dir).unwrap();
        let modified = std::fs::metadata(&dir).unwrap().modified().unwrap();
        let second = Duration::from_secs(1);
        let at = |t| FontStamp::at(dirs, t).settled;
        let results = (
            at(modified + second),
            at(modified + FONT_DIR_SETTLE - second),
            at(modified + FONT_DIR_SETTLE),
            at(modified - second),
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(results, (false, false, true, false));
    }

    /// 字体没变就用缓存的族名，不再枚举；stamp 变了重扫
    #[test]
    fn nerd_families_are_scanned_once_until_fonts_change() {
        let cache = Mutex::new(None);
        let scans = std::cell::Cell::new(0);
        let scan = || {
            scans.set(scans.get() + 1);
            vec![format!("Scan {} NF", scans.get())]
        };
        assert_eq!(&*cached_families(&cache, stamp(0), scan), ["Scan 1 NF"]);
        assert_eq!(&*cached_families(&cache, stamp(0), scan), ["Scan 1 NF"]);
        assert_eq!(scans.get(), 1);
        assert_eq!(&*cached_families(&cache, stamp(1), scan), ["Scan 2 NF"]);
        assert_eq!(&*cached_families(&cache, stamp(1), scan), ["Scan 2 NF"]);
        assert_eq!(scans.get(), 2);
    }

    /// 真的进程级缓存：字体没变时两次拿到的是同一份；CoreText 发字体变更通知以后重扫。
    /// 别的测试建字体时后台线程也在调 `nerd_families`，没变时它们不会换掉缓存，只有它们在
    /// 第一次存进去之前就开始扫才会换一次，所以"同一份"多试几次。
    /// 测试把 `nerd_families` 看的目录换成临时目录（[`WATCHED_DIRS`]），所以用户刚装过字体也不影响。
    #[test]
    fn a_font_change_notification_rescans_the_nerd_families() {
        // 平时看的就是 font_dirs()。只有这条测试换它，所以换之前还是平时的
        assert_eq!(watched_font_dirs(), font_dirs());
        // settled 只由这条测试决定：换成一个一分钟前改过的临时目录，不看本机的字体目录。测完换成空列表
        // 再删目录，之后别的测试建字体时也不看本机的
        let dir = settled_dir("sotty-font-watched");
        *WATCHED_DIRS.lock().unwrap() = Some(vec![dir.clone()]);
        assert_eq!(watched_font_dirs(), std::slice::from_ref(&dir));
        let same = (0..5).any(|_| {
            let a = nerd_families();
            Arc::ptr_eq(&a, &nerd_families())
        });
        assert!(same, "字体没变也每次重扫");
        let before = nerd_families();
        let changes = FONT_CHANGES.load(Ordering::Acquire);
        let center = CFNotificationCenter::local_center().unwrap();
        // SAFETY: 名字是 CoreText 的常量；本地通知中心当场在这个线程上调回调
        unsafe {
            center.post_notification(
                Some(kCTFontManagerRegisteredFontsChangedNotification),
                ptr::null(),
                None,
                true,
            );
        }
        assert!(
            FONT_CHANGES.load(Ordering::Acquire) > changes,
            "没收到字体变更通知"
        );
        assert!(!Arc::ptr_eq(&before, &nerd_families()), "通知以后没有重扫");
        // 看的目录刚改过：不缓存，每次都是新扫的；改回一分钟前又缓存
        let set_modified = |t| {
            std::fs::File::open(&dir)
                .and_then(|f| f.set_modified(t))
                .unwrap()
        };
        set_modified(SystemTime::now());
        assert!(
            !Arc::ptr_eq(&nerd_families(), &nerd_families()),
            "目录刚改过还用缓存"
        );
        set_modified(SystemTime::now() - Duration::from_secs(60));
        let same = (0..5).any(|_| {
            let a = nerd_families();
            Arc::ptr_eq(&a, &nerd_families())
        });
        assert!(same, "目录稳定下来以后没有再缓存");
        *WATCHED_DIRS.lock().unwrap() = Some(Vec::new());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 系统临时目录下的一个空目录，修改时间设成一分钟前（早过了 FONT_DIR_SETTLE）
    fn settled_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let minute_ago = SystemTime::now() - Duration::from_secs(60);
        std::fs::File::open(&dir)
            .and_then(|f| f.set_modified(minute_ago))
            .unwrap();
        dir
    }

    /// 走真的时钟（FontStamp::now）：每个目录都一分钟没改过才算稳定，有一个刚改过就不算
    #[test]
    fn a_font_stamp_is_settled_only_when_every_dir_is() {
        let old = settled_dir("sotty-font-old");
        let new = std::env::temp_dir().join(format!("sotty-font-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&new);
        std::fs::create_dir(&new).unwrap();
        let settled = |dirs: &[PathBuf]| FontStamp::now(dirs).settled;
        let results = (
            settled(std::slice::from_ref(&old)),
            settled(&[old.clone(), new.clone()]),
            settled(&[new.clone(), old.clone()]),
            settled(std::slice::from_ref(&new)),
        );
        std::fs::remove_dir_all(&old).unwrap();
        std::fs::remove_dir_all(&new).unwrap();
        assert_eq!(results, (true, false, false, false));
    }

    /// 往字体目录里放了文件（拷字体进去的装法），stamp 就变
    #[test]
    fn adding_a_file_to_a_font_dir_changes_the_stamp() {
        let dir = std::env::temp_dir().join(format!("sotty-font-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let missing = FontStamp::now(std::slice::from_ref(&dir));
        std::fs::create_dir(&dir).unwrap();
        let empty = FontStamp::now(std::slice::from_ref(&dir));
        assert_ne!(missing, empty, "目录建出来以后 stamp 不变");
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.join("New.ttf"), b"").unwrap();
        let added = FontStamp::now(std::slice::from_ref(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_ne!(empty, added, "放进字体文件以后 stamp 不变");
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let dirs = font_dirs();
        assert!(dirs.contains(&home.join("Library/Fonts")), "{dirs:?}");
        assert!(dirs.contains(&PathBuf::from("/Library/Fonts")), "{dirs:?}");
    }

    /// 主字体和回退列表都没有的私用区码点，从自动探测到的 Nerd Font 里找（只探测一次）
    #[test]
    fn private_use_falls_back_to_a_detected_nerd_font() {
        // STIX Two Math 在私用区有字形，当作探测到的 Nerd Font，验证走的是探测这条路
        let f = with_nerd(fonts(false), &["STIX Two Math"]);
        assert_eq!(face_of(&f, '\u{e0a0}'), "STIXTwoMath-Regular");
        assert!(!f.nerd_font_missing());
        // 探测到的字体也没有这个字：缺字方框；装了 Nerd Font，不提示安装
        assert_eq!(face_of(&f, '\u{f07c}'), "LastResort");
        assert!(!f.nerd_font_missing());
    }

    /// 系统里没有 Nerd Font：画缺字方框，并且让 app 提示一次
    #[test]
    fn missing_nerd_font_is_reported() {
        let f = with_nerd(fonts(false), &[]);
        assert!(!f.nerd_font_missing(), "还没遇到私用区码点");
        assert_eq!(face_of(&f, '\u{f07c}'), "LastResort");
        assert!(f.nerd_font_missing());
    }

    /// 墨迹的左右边界（相对格子左边，物理像素）
    fn ink_span(out: &RasterOutput) -> (i32, i32) {
        let cols: Vec<usize> = (0..out.width as usize)
            .filter(|&x| {
                (0..out.height as usize).any(|y| out.pixels[y * out.width as usize + x] > 32)
            })
            .collect();
        let x0 = out.offset[0] as i32;
        (x0 + cols[0] as i32, x0 + *cols.last().unwrap() as i32 + 1)
    }

    /// Nerd Font 图标比一格宽时：1 格时缩进格子里，2 格时不缩（后一格是空格，可以占用）
    #[test]
    fn wide_private_use_icons_are_constrained_to_their_cells() {
        // STIX Two Math 在私用区有比一格宽的字形，每台 Mac 都有
        let f = fonts_with("Menlo", &["STIX Two Math"]);
        let cw = f.metrics().cell_w as i32;
        let wide = (0xe000..0xf900)
            .filter_map(char::from_u32)
            .find(|&c| {
                let t = c.to_string();
                let r = f.resolve(&t, Style::REGULAR);
                if !r.face.name().starts_with("STIXTwoMath") {
                    return false;
                }
                let (Some(shape), font) = (Shape::new(&r.face.0.font, &t), &r.face.0.font) else {
                    return false;
                };
                let b = shape.bounds(font);
                b.size.width > 1.3 * cw as f64 && b.size.width < 1.9 * cw as f64
            })
            .expect("STIX 里没找到比一格宽、不到两格的私用区字形");
        let t = wide.to_string();
        let r = f.resolve(&t, Style::REGULAR);
        let (l1, r1) = ink_span(&f.rasterize(&t, &r, 1));
        // 抗锯齿边缘和 CoreText 包围盒的误差容许 1 px
        assert!(l1 >= -1 && r1 <= cw + 1, "1 格: 墨迹 {l1}..{r1}，格宽 {cw}");
        let (l2, r2) = ink_span(&f.rasterize(&t, &r, 2));
        assert!(l2 >= -1 && r2 <= 2 * cw + 1, "2 格: 墨迹 {l2}..{r2}");
        assert!(r2 - l2 > cw, "2 格时不该缩小: 墨迹宽 {}", r2 - l2);
        // 普通字符不经过约束：和不约束直接画的结果一样
        let (r, out) = raster(&f, "g", Style::REGULAR, 1);
        let plain = f.raster_mask(&r.face.0, "g", cw as f64, None);
        assert_eq!(
            (out.offset, out.width, out.height, &out.pixels),
            (plain.offset, plain.width, plain.height, &plain.pixels)
        );
    }

    #[test]
    fn private_use_never_reaches_system_cascade() {
        // STIX Two Math 在私用区放了自己的数学符号，以前 cascade 会把 Nerd Font 码点交给它，画出错字。
        // 两个码点在同一个 128 码点分段里：第一个的结果不能借按段缓存污染第二个。
        let stix = load_font("STIX Two Math", 28.0).expect("macOS 自带 STIX Two Math");
        let pua: Vec<char> = (0xe080..=0xe0ff)
            .filter_map(char::from_u32)
            .filter(|c| has_glyphs(&stix, &c.to_string()))
            .take(2)
            .collect();
        assert_eq!(
            pua.len(),
            2,
            "这一段里 STIX 至少要有两个字，否则测不到缓存污染"
        );
        // 没有 Nerd Font 时（本机装了的话会被自动探测选中）
        let f = with_nerd(fonts(false), &[]);
        for c in pua.iter().copied().chain(['\u{f07c}', '\u{f135}']) {
            assert_eq!(face_of(&f, c), "LastResort", "U+{:04X}", c as u32);
        }
    }

    /// 用户的场景：不配回退列表，自动探测到本机装的 Maple Mono NF CN。需要装这个字体，默认不跑
    #[test]
    #[ignore = "需要 Maple Mono NF CN：cargo test -p sotty-render --lib -- --ignored nerd_font"]
    fn nerd_font_is_detected_without_configuration() {
        assert!(
            load_font("Maple Mono NF CN", 28.0).is_some(),
            "没有装 Maple Mono NF CN"
        );
        let f = fonts(false);
        for c in ['\u{e0a0}', '\u{f07c}', '\u{f135}'] {
            assert!(
                face_of(&f, c).starts_with("MapleMono"),
                "U+{:04X}",
                c as u32
            );
        }
        assert!(!f.nerd_font_missing());
    }

    /// 用户报告的场景，需要装 Maple Mono NF CN，所以默认不跑；跑的时候没装就失败，不会静默通过
    #[test]
    #[ignore = "需要 Maple Mono NF CN：cargo test -p sotty-render --lib -- --ignored nerd_font"]
    fn nerd_font_icons_come_from_fallback_when_installed() {
        assert!(
            load_font("Maple Mono NF CN", 28.0).is_some(),
            "没有装 Maple Mono NF CN"
        );
        let f = fonts_with("Menlo", &["Maple Mono NF CN"]);
        for c in ['\u{e0a0}', '\u{f07c}', '\u{f135}'] {
            assert!(
                face_of(&f, c).starts_with("MapleMono"),
                "U+{:04X}",
                c as u32
            );
            let (r, out) = raster(&f, &c.to_string(), Style::REGULAR, 1);
            assert!(coverage(&out) > 1000, "{} 画出来是空白", r.face.name());
        }
    }

    #[test]
    fn menlo_metrics_match_prototype() {
        // render-proto 截图：Menlo 14pt @2x 得到 cell 17x33
        let m = fonts(false).metrics();
        assert_eq!((m.cell_w, m.cell_h), (17, 33));
        assert!(m.baseline > 0 && m.baseline < m.cell_h);
        assert!(
            m.underline_pos >= m.baseline && m.underline_pos + m.underline_thickness <= m.cell_h
        );
    }

    #[test]
    fn ascii_uses_primary_and_fits_cell() {
        let f = fonts(false);
        let m = f.metrics();
        let (r, out) = raster(&f, "g", Style::REGULAR, 1);
        assert_eq!(r.face.name(), "Menlo-Regular");
        assert_eq!(out.kind, Some(GlyphKind::Mask));
        assert!(!out.is_empty());
        // 下伸部分低于基线，但不超出 cell 底边太多
        assert!(out.offset[1] + out.height as i16 > m.baseline as i16);
        assert!(out.offset[1] + out.height as i16 <= m.cell_h as i16 + 2);
    }

    #[test]
    fn space_is_empty() {
        let f = fonts(false);
        assert!(raster(&f, " ", Style::REGULAR, 1).1.is_empty());
    }

    #[test]
    fn han_falls_back_to_pingfang_and_is_not_blank() {
        let f = fonts(false);
        let m = f.metrics();
        let (r, out) = raster(&f, "中", Style::REGULAR, 2);
        assert_eq!(r.face.name(), "PingFangSC-Regular");
        assert!(coverage(&out) > 10_000, "PingFang 画出来是空白");
        // 在两格内大致居中
        let left = out.offset[0] as i32;
        let right = 2 * m.cell_w as i32 - (left + out.width as i32);
        assert!((left - right).abs() <= 2, "left {left} right {right}");
    }

    #[test]
    fn han_bold_uses_real_weight_and_italic_is_synthetic() {
        let f = fonts(false);
        assert_eq!(
            f.resolve("中", Style::BOLD).face.name(),
            "PingFangSC-Semibold"
        );
        let it = f.resolve("中", Style::ITALIC).face;
        assert!(it.0.synthetic_italic, "PingFang 没有斜体，应当合成: {it:?}");
        let (_, regular) = raster(&f, "中", Style::REGULAR, 2);
        let (_, italic) = raster(&f, "中", Style::ITALIC, 2);
        assert!(italic.width > regular.width, "错切后应当更宽");
    }

    #[test]
    fn script_cache_is_reused() {
        let f = fonts(false);
        let a = f.resolve("中", Style::REGULAR).face;
        let b = f.resolve("文", Style::REGULAR).face;
        assert!(Arc::ptr_eq(&a.0, &b.0));
    }

    #[test]
    fn zwj_emoji_is_one_color_bitmap_within_two_cells() {
        let f = fonts(false);
        let m = f.metrics();
        let (r, out) = raster(&f, "👨\u{200d}👩\u{200d}👧", Style::REGULAR, 2);
        assert_eq!(r.kind, GlyphKind::Color);
        assert_eq!(out.kind, Some(GlyphKind::Color));
        assert!(
            out.width as u32 <= 2 * m.cell_w as u32 + 2 && out.height <= m.cell_h + 2,
            "{}x{}",
            out.width,
            out.height
        );
        // 一家三口要占满大部分宽度；如果被拆成三个字形分别画，会是一个人那么窄或者超出
        assert!(out.width as u32 >= m.cell_w as u32, "宽度 {}", out.width);
    }

    /// 单独的区域指示符在 Apple Color Emoji 里是单色轮廓（虚线框加字母），按彩色画出来是纯黑，
    /// 深色背景上看不见：要变成蒙版，按前景色画。真正的彩色 emoji 不受影响
    #[test]
    fn monochrome_glyphs_from_the_emoji_font_become_masks() {
        let f = fonts(false);
        let (r, out) = raster(&f, "\u{1f1e8}", Style::REGULAR, 1);
        assert_eq!(r.kind, GlyphKind::Color, "{}", r.face.name());
        assert_eq!(out.kind, Some(GlyphKind::Mask));
        assert_eq!(out.pixels.len(), out.width as usize * out.height as usize);
        assert!(coverage(&out) > 1000, "蒙版是空的");
        let (_, flag) = raster(&f, "\u{1f1e8}\u{1f1f3}", Style::REGULAR, 2);
        assert_eq!(flag.kind, Some(GlyphKind::Color));
    }

    #[test]
    fn combining_mark_is_drawn_in_one_bitmap() {
        let f = fonts(false);
        let (_, plain) = raster(&f, "e", Style::REGULAR, 1);
        let (_, accent) = raster(&f, "e\u{301}", Style::REGULAR, 1);
        assert!(accent.height > plain.height);
        assert!(coverage(&accent) > coverage(&plain));
    }

    #[test]
    fn synthetic_bold_adds_coverage() {
        // Menlo 有粗体，所以造一个只有常规字重的情况：Apple Braille
        let f = fonts(false);
        let (r, bold) = raster(&f, "⣿", Style::BOLD, 1);
        let (_, regular) = raster(&f, "⣿", Style::REGULAR, 1);
        if r.face.0.synthetic_bold {
            assert!(coverage(&bold) > coverage(&regular));
        }
    }

    #[test]
    fn thicken_adds_coverage() {
        let (_, thin) = raster(&fonts(false), "M", Style::REGULAR, 1);
        let (_, thick) = raster(&fonts(true), "M", Style::REGULAR, 1);
        assert!(coverage(&thick) > coverage(&thin) * 11 / 10);
    }

    #[test]
    fn concurrent_rasterize_matches_single_thread() {
        let f = Arc::new(fonts(false));
        let texts: Vec<String> = (0x4E00u32..0x4E00 + 400)
            .filter_map(char::from_u32)
            .map(String::from)
            .collect();
        let resolved: Vec<_> = texts.iter().map(|t| f.resolve(t, Style::REGULAR)).collect();
        let expected: Vec<Vec<u8>> = texts
            .iter()
            .zip(&resolved)
            .map(|(t, r)| f.rasterize(t, r, 2).pixels)
            .collect();
        let jobs = Arc::new((texts, resolved));
        let handles: Vec<_> = (0..4)
            .map(|k| {
                let (f, jobs) = (f.clone(), jobs.clone());
                std::thread::spawn(move || {
                    let (texts, resolved) = &*jobs;
                    (k..texts.len())
                        .step_by(4)
                        .map(|i| (i, f.rasterize(&texts[i], &resolved[i], 2).pixels))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for h in handles {
            for (i, px) in h.join().unwrap() {
                assert_eq!(px, expected[i], "第 {i} 个字不一致");
            }
        }
    }

    /// 探针（不是回归测试，默认不跑）：font.family 写的是族名、全名还是 PostScript 名时，
    /// CoreText 各条路径分别找到什么字体，`load_font` 接不接受，四种样式各取到哪个字重。
    /// 结果整理在设计文档 §3.2。跑法：
    /// `cargo test -p sotty-render --lib probe_font_names -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn probe_font_names() {
        use objc2_core_text::{CTFontDescriptor, kCTFontFamilyNameAttribute, kCTFontNameAttribute};
        let ps = |f: &CTFont| unsafe { f.post_script_name() }.to_string();
        let describe = |f: &CTFont| {
            let t = unsafe { f.symbolic_traits() };
            format!(
                "{} | family {:?} | full {:?} | bold {} italic {}",
                ps(f),
                unsafe { f.family_name() }.to_string(),
                unsafe { f.full_name() }.to_string(),
                t.contains(CTFontSymbolicTraits::TraitBold),
                t.contains(CTFontSymbolicTraits::TraitItalic),
            )
        };
        // 按描述符的某一个属性匹配，列出所有匹配到的字体的 PostScript 名
        let matching = |attr: &CFString, name: &str| -> Vec<String> {
            let value = CFString::from_str(name);
            let attrs = CFDictionary::<CFString, CFType>::from_slices(&[attr], &[value.as_ref()]);
            let desc = unsafe { CTFontDescriptor::with_attributes(attrs.as_opaque()) };
            let Some(found) = (unsafe { desc.matching_font_descriptors(None) }) else {
                return Vec::new();
            };
            let found: &objc2_core_foundation::CFArray<CTFontDescriptor> =
                unsafe { found.cast_unchecked() };
            (0..found.len())
                .filter_map(|i| found.get(i))
                .map(|d| ps(&*unsafe { CTFont::with_font_descriptor(&d, 12.0, ptr::null()) }))
                .collect()
        };
        let names = [
            "Menlo",
            "menlo",
            "Menlo-Regular",
            "Menlo Regular",
            "Menlo Bold",
            "Menlo-Bold",
            "Maple Mono NF CN",
            "maple mono nf cn",
            "Maple Mono NF CN Regular",
            "Maple Mono NF CN Medium",
            "Maple Mono NF CN Bold",
            "maple mono nf cn bold",
            "MapleMono-NF-CN-Regular",
            "MapleMono-NF-CN-Medium",
            "MapleMono-NF-CN-Bold",
            "Maple Mono NF CN Medium 13",
            "Maple Mono",
            "PingFang SC",
            "苹方-简",
            "Helvetica Neue",
            "SF Mono",
            "No Such Font",
        ];
        for name in names {
            eprintln!("\n== {name:?}");
            let raw = unsafe { CTFont::with_name(&CFString::from_str(name), 12.0, ptr::null()) };
            eprintln!("  CTFontCreateWithName → {}", describe(&raw));
            let fam = matching(unsafe { kCTFontFamilyNameAttribute }, name);
            eprintln!(
                "  描述符 FamilyName → {} 个: {:?}",
                fam.len(),
                fam.iter().take(4).collect::<Vec<_>>()
            );
            let by_name = matching(unsafe { kCTFontNameAttribute }, name);
            eprintln!("  描述符 Name → {} 个: {:?}", by_name.len(), by_name);
            match load_font(name, 12.0) {
                None => eprintln!("  load_font → None（当成缺字体，改用 Menlo）"),
                Some(f) => {
                    let styled: Vec<String> = STYLES
                        .iter()
                        .map(|&s| {
                            let face = Face::styled(&f, s);
                            format!(
                                "{}{}{}",
                                ps(&face.0.font),
                                if face.0.synthetic_bold {
                                    " +合成粗"
                                } else {
                                    ""
                                },
                                if face.0.synthetic_italic {
                                    " +合成斜"
                                } else {
                                    ""
                                }
                            )
                        })
                        .collect();
                    eprintln!("  load_font → 接受；四种样式（常规、粗、斜、粗斜）: {styled:?}");
                }
            }
        }
    }

    /// 主字体本身就是粗体（"Menlo-Bold"）：粗体、粗斜体在它上面合成加粗，画出来比常规粗；
    /// 常规、斜体用原来的字重，不合成
    #[test]
    fn bold_primary_still_gets_a_heavier_bold() {
        let f = fonts_with("Menlo-Bold", &[]);
        let (r, regular) = raster(&f, "M", Style::REGULAR, 1);
        assert_eq!(r.face.name(), "Menlo-Bold");
        assert!(!r.face.0.synthetic_bold);
        let (b, bold) = raster(&f, "M", Style::BOLD, 1);
        assert_eq!(b.face.name(), "Menlo-Bold");
        assert!(b.face.0.synthetic_bold);
        assert!(coverage(&bold) > coverage(&regular), "粗体没有比常规粗");
        let (i, _) = raster(&f, "M", Style::ITALIC, 1);
        assert_eq!(
            (i.face.name(), i.face.0.synthetic_bold),
            ("Menlo-BoldItalic", false)
        );
        // SemiBold（weight 0.3，不到 Bold 的 0.4）也带粗体位，要粗体拿回的还是它自己，同样合成
        let semibold = load_font("PingFangSC-Semibold", 24.0).unwrap();
        assert!(Face::styled(&semibold, Style::BOLD).0.synthetic_bold);
        let (bi, _) = raster(&f, "M", Style::BOLD_ITALIC, 1);
        assert_eq!(
            (bi.face.name(), bi.face.0.synthetic_bold),
            ("Menlo-BoldItalic", true)
        );
    }

    /// 正常情况不变：主字体是常规或 Medium、族里有真粗体时，粗体用真粗体，不合成
    #[test]
    fn regular_and_medium_primaries_use_the_real_bold() {
        for (family, want) in [
            (
                "Menlo",
                [
                    "Menlo-Regular",
                    "Menlo-Bold",
                    "Menlo-Italic",
                    "Menlo-BoldItalic",
                ],
            ),
            (
                "HelveticaNeue-Medium",
                [
                    "HelveticaNeue-Medium",
                    "HelveticaNeue-Bold",
                    "HelveticaNeue-MediumItalic",
                    "HelveticaNeue-BoldItalic",
                ],
            ),
        ] {
            let base = load_font(family, 24.0).unwrap();
            for (style, want) in STYLES.into_iter().zip(want) {
                let face = Face::styled(&base, style);
                assert_eq!(face.name(), want, "{family} {style:?}");
                assert!(
                    !face.0.synthetic_bold && !face.0.synthetic_italic,
                    "{family} {style:?}"
                );
            }
        }
    }
}
