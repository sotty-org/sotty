//! 读系统剪贴板（NSPasteboard）：先只看类型，再按 `kelp_appcore::paste::choose` 选中的来源读
//! （`docs/research/paste-image.md` §5、§9）。剪贴板里有文本时不去碰可能很大的图片。
//!
//! 图片直接取 PNG 字节：剪贴板有 PNG 时 0.5 ms 左右；只有 TIFF 时在这里用 AppKit 转成 PNG，
//! 上层不碰 TIFF。不用 arboard 的 `get_image`：它只读 TIFF、解成 RGBA，存文件还得再编 PNG。
//!
//! 这里不要求主线程（`macos/mod.rs` 开头那条规矩的例外）：objc2-app-kit 没有把 NSPasteboard、
//! NSBitmapImageRep 标成只能在主线程用（它们的方法不要 `MainThreadMarker`），Apple 也没有这样
//! 要求；下面的测试就是在测试框架的工作线程上跑的。粘贴图片时 `clipboard_read_png` 在后台线程上调，
//! 可能和主线程上的其他调用同时进行（`docs/design/macos-shell.md` §3.6）。
//!
//! 图片超过 [`MAX_IMAGE_BYTES`] 时在这里就放弃，返回 [`PngError::TooLarge`]，只有 TIFF、
//! 太大不转时返回 [`PngError::TooLargeToConvert`]（上层提示用户），并记一条 warn，不把几百 MB
//! 拷进 Rust，也不去转换。

use std::ffi::{CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use kelp_appcore::paste::{ClipboardKinds, ClipboardSnapshot, MAX_IMAGE_BYTES, PngError};
use log::warn;
use objc2::ClassType;
use objc2::rc::autoreleasepool;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardTypeFileURL,
    NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
    NSPasteboardURLReadingFileURLsOnlyKey,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSURL};

/// 剪贴板的版本号和类型。不读数据。
pub fn clipboard_snapshot() -> ClipboardSnapshot {
    snapshot(&NSPasteboard::generalPasteboard())
}

/// Finder 里复制的文件的路径（只要本地文件）。没有时是空的。
pub fn clipboard_read_file_urls() -> Vec<PathBuf> {
    read_file_urls(&NSPasteboard::generalPasteboard())
}

/// 剪贴板里的文本。没有或者是空字符串时是 `None`。
pub fn clipboard_read_text() -> Option<String> {
    read_text(&NSPasteboard::generalPasteboard())
}

/// 剪贴板里的图片，PNG 字节。只有 TIFF 时转成 PNG；转不了或者没有图片时是 `None`。
pub fn clipboard_read_png() -> Result<Option<Vec<u8>>, PngError> {
    read_png(&NSPasteboard::generalPasteboard())
}

fn snapshot(pb: &NSPasteboard) -> ClipboardSnapshot {
    autoreleasepool(|_| {
        // SAFETY: 这几个是 AppKit 导出的常量字符串，进程里一直有效。
        let known = unsafe {
            [
                (NSPasteboardTypeFileURL, ClipboardKinds::FILE_URLS),
                (NSPasteboardTypeString, ClipboardKinds::TEXT),
                (NSPasteboardTypePNG, ClipboardKinds::PNG),
                (NSPasteboardTypeTIFF, ClipboardKinds::TIFF),
            ]
        };
        let mut kinds = ClipboardKinds::empty();
        for ty in pb.types().iter().flat_map(|types| types.iter()) {
            for (name, kind) in known {
                if ty.isEqualToString(name) {
                    kinds = kinds | kind;
                }
            }
        }
        ClipboardSnapshot {
            change_count: Some(pb.changeCount() as i64),
            kinds,
        }
    })
}

fn read_file_urls(pb: &NSPasteboard) -> Vec<PathBuf> {
    autoreleasepool(|_| {
        let classes = NSArray::from_slice(&[NSURL::class()]);
        let yes = NSNumber::new_bool(true);
        // SAFETY: 常量字符串，进程里一直有效。
        let key = unsafe { NSPasteboardURLReadingFileURLsOnlyKey };
        let options = NSDictionary::<_, AnyObject>::from_slices(&[key], &[yes.as_ref()]);
        // SAFETY: 类数组里只有 NSURL，选项的值是 NSNumber，和文档要求的类型一致。
        let Some(objects) = (unsafe { pb.readObjectsForClasses_options(&classes, Some(&options)) })
        else {
            return Vec::new();
        };
        objects
            .iter()
            .filter_map(|obj| obj.downcast::<NSURL>().ok())
            .filter(|url| url.isFileURL())
            .map(|url| {
                // 用文件系统的字节表示，不经过 NSString 的 Unicode 规范化。
                // SAFETY: 返回的 C 字符串在 url 活着时有效，这里马上拷走。
                let bytes = unsafe { CStr::from_ptr(url.fileSystemRepresentation().as_ptr()) };
                PathBuf::from(OsStr::from_bytes(bytes.to_bytes()))
            })
            .collect()
    })
}

/// 第一个带文字的 item 的文字。剪贴板里有好几个 item 时，`NSPasteboard.stringForType` 会把
/// 它们的文字拼起来；这里只取一个，和以前用 arboard 时一样（arboard 3.7.0
/// `src/platform/osx.rs:139-147` 的注释说明了这一点，只参考了行为）。
fn read_text(pb: &NSPasteboard) -> Option<String> {
    autoreleasepool(|_| {
        // SAFETY: 常量字符串，进程里一直有效。
        let ty = unsafe { NSPasteboardTypeString };
        pb.pasteboardItems()?
            .iter()
            .find_map(|item| item.stringForType(ty))
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
    })
}

fn read_png(pb: &NSPasteboard) -> Result<Option<Vec<u8>>, PngError> {
    autoreleasepool(|_| {
        // SAFETY: 常量字符串，进程里一直有效。
        let (png, tiff) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
        if let Some(data) = pb.dataForType(png).filter(|data| data.length() > 0) {
            if data.length() > MAX_IMAGE_BYTES {
                warn!("clipboard PNG is {} bytes, over the limit", data.length());
                return Err(too_large(data.length() as u64));
            }
            return Ok(Some(data.to_vec()));
        }
        let Some(data) = pb.dataForType(tiff) else {
            return Ok(None);
        };
        if data.length() > MAX_TIFF_BYTES {
            warn!(
                "clipboard TIFF is {} bytes, too large to convert",
                data.length()
            );
            return Err(PngError::TooLargeToConvert);
        }
        let Some(rep) = NSBitmapImageRep::imageRepWithData(&data) else {
            return Ok(None);
        };
        let (wide, high) = (rep.pixelsWide(), rep.pixelsHigh());
        if too_many_pixels(wide, high) {
            warn!("clipboard TIFF is {wide}x{high} pixels, too large to convert");
            return Err(PngError::TooLargeToConvert);
        }
        // SAFETY: 空的属性字典，类型和文档要求的一致。
        let Some(png) = (unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        }) else {
            return Ok(None);
        };
        if png.length() > MAX_IMAGE_BYTES {
            warn!("converted PNG is {} bytes, over the limit", png.length());
            return Err(too_large(png.length() as u64));
        }
        Ok(Some(png.to_vec()))
    })
}

fn too_large(bytes: u64) -> PngError {
    PngError::TooLarge { bytes }
}

/// TIFF 转 PNG 之前按像素数估算，太大就不转。PNG 一般比 RGBA 原始数据小得多（截图常常小一个
/// 数量级），所以按原始数据的 4 倍上限放行：6K 显示器的全屏截图（6016×3384，原始约 81 MB）
/// 还能转，8K×8K 以上的不转。转完以后再按 [`MAX_IMAGE_BYTES`] 查一次实际大小。
fn too_many_pixels(wide: isize, high: isize) -> bool {
    let raw = (wide.max(0) as u128) * (high.max(0) as u128) * 4;
    raw > MAX_TIFF_BYTES as u128
}

/// TIFF 在转换前的上限，字节数和像素数×4 都按它比：[`MAX_IMAGE_BYTES`] 的 4 倍（见
/// [`too_many_pixels`]）。先看字节数，免得把太大的数据交给 NSBitmapImageRep；TIFF 可能压缩过，所以解出尺寸后再按像素数查一次。
const MAX_TIFF_BYTES: usize = 4 * MAX_IMAGE_BYTES;

#[cfg(test)]
mod tests {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2_foundation::{NSData, NSString};

    use super::*;

    /// 1×1 的 PNG（红色像素）。
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08, 0xd7, 0x63, 0xf8,
        0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// 一块私有的剪贴板，测试不碰用户的剪贴板。用完从系统里释放。
    struct Scratch(Retained<NSPasteboard>);

    impl Scratch {
        fn new() -> Self {
            Scratch(NSPasteboard::pasteboardWithUniqueName())
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            // SAFETY: releaseGlobally 没有参数，对这块剪贴板调用一次。
            let () = unsafe { msg_send![&*self.0, releaseGlobally] };
        }
    }

    fn tiff_of(png: &[u8]) -> Retained<NSData> {
        let rep = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(png)).unwrap();
        rep.TIFFRepresentation().unwrap()
    }

    #[test]
    fn empty_pasteboard_has_no_kinds() {
        let pb = Scratch::new();
        pb.0.clearContents();
        let snap = snapshot(&pb.0);
        assert!(snap.kinds.is_empty(), "{snap:?}");
        assert_eq!(read_text(&pb.0), None);
        assert_eq!(read_png(&pb.0), Ok(None));
        assert!(read_file_urls(&pb.0).is_empty());
    }

    #[test]
    fn text_is_reported_and_read() {
        let pb = Scratch::new();
        let before = snapshot(&pb.0).change_count;
        pb.0.clearContents();
        // SAFETY: 常量字符串。
        let ty = unsafe { NSPasteboardTypeString };
        assert!(pb.0.setString_forType(&NSString::from_str("echo 你好"), ty));
        let snap = snapshot(&pb.0);
        assert!(snap.kinds.contains(ClipboardKinds::TEXT), "{snap:?}");
        assert!(!snap.kinds.contains(ClipboardKinds::PNG), "{snap:?}");
        assert_ne!(snap.change_count, before);
        assert_eq!(read_text(&pb.0).as_deref(), Some("echo 你好"));

        // 空字符串当成没有内容
        pb.0.clearContents();
        assert!(pb.0.setString_forType(&NSString::from_str(""), ty));
        assert_eq!(read_text(&pb.0), None);
    }

    /// 好几个 item 都有文字（比如一次复制了几段）：只读第一个，不拼起来。
    #[test]
    fn only_the_first_text_item_is_read() {
        use objc2::runtime::ProtocolObject;
        use objc2_app_kit::{NSPasteboardItem, NSPasteboardWriting};

        let pb = Scratch::new();
        pb.0.clearContents();
        // SAFETY: 常量字符串。
        let ty = unsafe { NSPasteboardTypeString };
        let items: Vec<_> = ["first", "second"]
            .into_iter()
            .map(|text| {
                let item = NSPasteboardItem::new();
                assert!(item.setString_forType(&NSString::from_str(text), ty));
                ProtocolObject::<dyn NSPasteboardWriting>::from_retained(item)
            })
            .collect();
        assert!(pb.0.writeObjects(&NSArray::from_retained_slice(&items)));
        assert_eq!(read_text(&pb.0).as_deref(), Some("first"));
    }

    #[test]
    fn png_is_read_as_is() {
        let pb = Scratch::new();
        pb.0.clearContents();
        // SAFETY: 常量字符串。
        let ty = unsafe { NSPasteboardTypePNG };
        assert!(pb.0.setData_forType(Some(&NSData::with_bytes(PNG)), ty));
        let snap = snapshot(&pb.0);
        assert!(snap.kinds.contains(ClipboardKinds::PNG), "{snap:?}");
        assert!(!snap.kinds.contains(ClipboardKinds::TEXT), "{snap:?}");
        assert_eq!(read_png(&pb.0).unwrap().as_deref(), Some(PNG));
    }

    #[test]
    fn tiff_only_is_converted_to_png() {
        let pb = Scratch::new();
        pb.0.clearContents();
        // SAFETY: 常量字符串。
        let ty = unsafe { NSPasteboardTypeTIFF };
        assert!(pb.0.setData_forType(Some(&tiff_of(PNG)), ty));
        let snap = snapshot(&pb.0);
        assert!(snap.kinds.contains(ClipboardKinds::TIFF), "{snap:?}");
        assert!(!snap.kinds.contains(ClipboardKinds::PNG), "{snap:?}");
        let png = read_png(&pb.0).unwrap().expect("converted");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let rep = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&png)).unwrap();
        assert_eq!((rep.pixelsWide(), rep.pixelsHigh()), (1, 1));
    }

    #[test]
    fn oversized_images_are_not_read() {
        let pb = Scratch::new();
        pb.0.clearContents();
        // SAFETY: 常量字符串。
        let ty = unsafe { NSPasteboardTypePNG };
        let mut big = PNG.to_vec();
        big.resize(MAX_IMAGE_BYTES + 1, 0);
        assert!(pb.0.setData_forType(Some(&NSData::with_bytes(&big)), ty));
        // 太大要报出来（上层提示用户），不是当作没有图片。
        assert_eq!(
            read_png(&pb.0),
            Err(PngError::TooLarge {
                bytes: MAX_IMAGE_BYTES as u64 + 1
            })
        );

        assert!(!too_many_pixels(6016, 3384));
        assert!(!too_many_pixels(8192, 8192));
        assert!(too_many_pixels(8192, 8193));
        assert!(!too_many_pixels(-1, 5));
    }

    #[test]
    fn file_urls_keep_the_exact_path() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("测试 图 (1).png");
        std::fs::write(&file, PNG).unwrap();

        let pb = Scratch::new();
        pb.0.clearContents();
        let url = NSURL::fileURLWithPath(&NSString::from_str(file.to_str().unwrap()));
        let web = NSURL::URLWithString(&NSString::from_str("https://example.com/a.png")).unwrap();
        let objects = NSArray::from_retained_slice(&[
            objc2::runtime::ProtocolObject::from_retained(url),
            objc2::runtime::ProtocolObject::from_retained(web),
        ]);
        assert!(pb.0.writeObjects(&objects));
        let snap = snapshot(&pb.0);
        assert!(snap.kinds.contains(ClipboardKinds::FILE_URLS), "{snap:?}");
        // 网址不算文件
        assert_eq!(read_file_urls(&pb.0), vec![file]);
    }

    /// 不压缩的 RGBA TIFF（小端，一个 strip，alpha 不预乘）。`pixel(i)` 给第 i 个像素的
    /// RGB，alpha 都是 255。
    fn tiff_rgba(wide: u32, high: u32, mut pixel: impl FnMut(usize) -> [u8; 3]) -> Vec<u8> {
        let len = wide as usize * high as usize * 4;
        let bits_at = 8 + len as u32;
        let ifd_at = bits_at + 8;
        let mut out = Vec::with_capacity(len + 200);
        out.extend_from_slice(b"II");
        out.extend_from_slice(&42u16.to_le_bytes());
        out.extend_from_slice(&ifd_at.to_le_bytes());
        for i in 0..wide as usize * high as usize {
            let [r, g, b] = pixel(i);
            out.extend_from_slice(&[r, g, b, 255]);
        }
        for _ in 0..4 {
            out.extend_from_slice(&8u16.to_le_bytes());
        }
        // (标签, 类型：3 是 SHORT、4 是 LONG, 个数, 值或偏移)，按标签升序。
        let entries: [(u16, u16, u32, u32); 11] = [
            (256, 4, 1, wide),
            (257, 4, 1, high),
            (258, 3, 4, bits_at),
            (259, 3, 1, 1), // 不压缩
            (262, 3, 1, 2), // RGB
            (273, 4, 1, 8), // 像素从第 8 个字节开始
            (277, 3, 1, 4), // 每个像素 4 个分量
            (278, 4, 1, high),
            (279, 4, 1, len as u32),
            (284, 3, 1, 1), // 分量交错存放
            (338, 3, 1, 2), // 第 4 个分量是不预乘的 alpha
        ];
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for (tag, ty, count, value) in entries {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&ty.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out
    }

    #[test]
    fn handmade_tiff_is_converted() {
        let pb = Scratch::new();
        pb.0.clearContents();
        // SAFETY: 常量字符串。
        let ty = unsafe { NSPasteboardTypeTIFF };
        let tiff = tiff_rgba(3, 2, |i| [i as u8 * 40, 0, 255]);
        assert!(pb.0.setData_forType(Some(&NSData::with_bytes(&tiff)), ty));
        let png = read_png(&pb.0).unwrap().expect("converted");
        let rep = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&png)).unwrap();
        assert_eq!((rep.pixelsWide(), rep.pixelsHigh()), (3, 2));
    }

    /// 一个线程读、另一个线程同时写（异步粘贴就是这样用的，`macos-shell.md` §3.6）。苹果文档
    /// 没说 NSPasteboard 能多线程用，这里实测：写的线程轮流放 1×1 的 PNG 和只有 2×2 TIFF 的内容，
    /// 至少 [`WRITES`] 次；读的线程一直读到写够、两种内容也都读到过。读到的要么没有（刚清空，或者读的中途换了内容），
    /// 要么是完整的某一版，不崩、不出半截数据。只放 PNG 时系统也会按需给出 TIFF：读的线程看 PNG 时刚好清空、看 TIFF
    /// 时又放好了，读到的是那张 PNG 转出来的 1×1 图，也算完整的一版。
    #[test]
    fn reading_while_another_thread_writes() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        const WRITES: usize = 1000;

        let pb = Scratch::new();
        let tiff = tiff_rgba(2, 2, |_| [0, 128, 255]);
        // SAFETY: 常量字符串。
        let (png_ty, tiff_ty) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
        // 先放好内容再开始读，读的线程一开始就有东西可读。
        pb.0.clearContents();
        assert!(pb.0.setData_forType(Some(&NSData::with_bytes(PNG)), png_ty));
        let name = pb.0.name().to_string();
        let done = Arc::new(AtomicBool::new(false));
        let writes = Arc::new(AtomicUsize::new(1));
        let reader = {
            let done = done.clone();
            let writes = writes.clone();
            std::thread::spawn(move || {
                // 读的线程 panic 了也要让写的线程停下，不然测试卡住。
                struct Finish(Arc<AtomicBool>);
                impl Drop for Finish {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::Relaxed);
                    }
                }
                let _finish = Finish(done);
                let pb = NSPasteboard::pasteboardWithName(&NSString::from_str(&name));
                // 没有、PNG、2×2 的 TIFF 转出来的、系统从 PNG 给的 TIFF 转出来的
                let mut seen = [0usize; 4];
                // 读多快、写多快看机器和负载：按写的次数停，不按读的次数。只看写的次数还不够：
                // 机器忙时读的线程可能排不上，等它跑起来已经写够了，一次也没读到，所以还要等两种
                // 内容都读到过。
                let deadline = Instant::now() + Duration::from_secs(60);
                while writes.load(Ordering::Relaxed) < WRITES || seen[1] == 0 || seen[2] == 0 {
                    assert!(
                        Instant::now() < deadline,
                        "did not read both kinds in 60 s: {seen:?}"
                    );
                    match read_png(&pb) {
                        Ok(None) => seen[0] += 1,
                        Ok(Some(png)) if png == PNG => seen[1] += 1,
                        Ok(Some(png)) => {
                            let rep = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&png))
                                .expect("a whole PNG");
                            match (rep.pixelsWide(), rep.pixelsHigh()) {
                                (2, 2) => seen[2] += 1,
                                (1, 1) => seen[3] += 1,
                                size => panic!("{size:?}"),
                            }
                        }
                        Err(err) => panic!("{err:?}"),
                    }
                }
                seen
            })
        };
        while !done.load(Ordering::Relaxed) {
            let n = writes.load(Ordering::Relaxed);
            autoreleasepool(|_| {
                pb.0.clearContents();
                let ok = if n.is_multiple_of(2) {
                    pb.0.setData_forType(Some(&NSData::with_bytes(PNG)), png_ty)
                } else {
                    pb.0.setData_forType(Some(&NSData::with_bytes(&tiff)), tiff_ty)
                };
                assert!(ok);
            });
            writes.store(n + 1, Ordering::Relaxed);
            // 不停地换的话，几乎每次读都会碰上中途换了内容，读到的全是没有。
            std::thread::sleep(Duration::from_micros(500));
        }
        let seen = reader.join().expect("the reader did not panic");
        eprintln!(
            "{} writes; reads: none {}, PNG {}, TIFF {}, PNG as TIFF {}",
            writes.load(Ordering::Relaxed),
            seen[0],
            seen[1],
            seen[2],
            seen[3]
        );
        // 两种内容都读到过，才算真的交错了。
        assert!(seen[1] > 0 && seen[2] > 0, "{seen:?}");
    }

    /// 基准（paste-image.md §12，结果也记在那里）：剪贴板里只有 TIFF 时，`read_png`（读出来、
    /// 转成 PNG、拷进 Rust）要多久。用私有的剪贴板，不碰用户的。8000×8000 是 TIFF 字节数上限
    /// （[`MAX_TIFF_BYTES`]）以内最接近像素上限的方图；3024×1964 和 §5 的合成截图一样大，
    /// 用来对照。内容：噪声（最难压缩）、每个分量只取 0 或 255 的噪声、渐变（好压缩）。
    /// 2026-10-21 实测，8000×8000 的两种噪声转完都超过 [`MAX_IMAGE_BYTES`]（222 MB、68.8 MB），
    /// 报 TooLarge，但转换已经做完了，耗时照样算。
    /// 进程里同时有几份 256 MB 的数据，实测峰值内存 1.75 GB。
    /// 跑法：`cargo test --release -p kelp-platform --lib bench_tiff -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn bench_tiff_to_png_near_the_limit() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        type Content = fn(&mut dyn FnMut() -> u64, usize, u32) -> [u8; 3];
        let noise: Content = |next, _, _| {
            let [r, g, b, ..] = next().to_le_bytes();
            [r, g, b]
        };
        let two_level: Content = |next, _, _| {
            let bits = next();
            [0, 1, 2].map(|k| if bits >> k & 1 == 1 { 255 } else { 0 })
        };
        let gradient: Content = |_, i, wide| {
            let (x, y) = (i % wide as usize, i / wide as usize);
            [(x / 32) as u8, (y / 32) as u8, ((x + y) / 64) as u8]
        };
        let cases: [(&str, u32, u32, Content); 4] = [
            ("noise", 3024, 1964, noise),
            ("noise", 8000, 8000, noise),
            ("two-level noise", 8000, 8000, two_level),
            ("gradient", 8000, 8000, gradient),
        ];
        for (name, wide, high, content) in cases {
            let tiff = tiff_rgba(wide, high, |i| content(&mut next, i, wide));
            assert!(tiff.len() <= MAX_TIFF_BYTES, "{}", tiff.len());
            assert!(!too_many_pixels(wide as isize, high as isize));
            let pb = Scratch::new();
            pb.0.clearContents();
            // SAFETY: 常量字符串。
            let ty = unsafe { NSPasteboardTypeTIFF };
            assert!(pb.0.setData_forType(Some(&NSData::with_bytes(&tiff)), ty));
            drop(tiff);
            let mut times = Vec::new();
            let mut outcome = String::new();
            for _ in 0..3 {
                let start = std::time::Instant::now();
                let png = read_png(&pb.0);
                times.push(start.elapsed());
                outcome = match png {
                    Ok(Some(png)) => format!("PNG {} bytes", png.len()),
                    other => format!("{other:?}"),
                };
            }
            eprintln!("{name} {wide}x{high}: {outcome}, read_png {times:?}");
        }
    }
}
