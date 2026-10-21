//! 读系统剪贴板（NSPasteboard）：先只看类型，再按 `kelp_appcore::paste::choose` 选中的来源读
//! （`docs/research/paste-image.md` §5、§9）。剪贴板里有文本时不去碰可能很大的图片。
//!
//! 图片直接取 PNG 字节：剪贴板有 PNG 时 0.5 ms 左右；只有 TIFF 时在这里用 AppKit 转成 PNG，
//! 上层不碰 TIFF。不用 arboard 的 `get_image`：它只读 TIFF、解成 RGBA，存文件还得再编 PNG。
//!
//! 这里不要求主线程（`macos/mod.rs` 开头那条规矩的例外）：objc2-app-kit 没有把 NSPasteboard、
//! NSBitmapImageRep 标成只能在主线程用（它们的方法不要 `MainThreadMarker`），Apple 也没有这样
//! 要求；下面的测试就是在测试框架的工作线程上跑的。现在的调用方都在主线程上。
//!
//! 图片超过 [`MAX_IMAGE_BYTES`] 时在这里就放弃，返回 [`PngError::TooLarge`]（上层提示用户）
//! 并记一条 warn，不把几百 MB 拷进 Rust，也不去转换。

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
            return Err(too_large(data.length() as u64));
        }
        let Some(rep) = NSBitmapImageRep::imageRepWithData(&data) else {
            return Ok(None);
        };
        let (wide, high) = (rep.pixelsWide(), rep.pixelsHigh());
        if too_many_pixels(wide, high) {
            warn!("clipboard TIFF is {wide}x{high} pixels, too large to convert");
            return Err(too_large(raw_bytes(wide, high)));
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

/// 未压缩的 RGBA 像素数据有多大。
fn raw_bytes(wide: isize, high: isize) -> u64 {
    (wide.max(0) as u64)
        .saturating_mul(high.max(0) as u64)
        .saturating_mul(4)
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
}
