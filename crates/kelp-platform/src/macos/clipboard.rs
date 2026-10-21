//! 读系统剪贴板（NSPasteboard）：先只看类型，再按 `kelp_appcore::paste::choose` 选中的来源读
//! （`docs/research/paste-image.md` §5、§9）。剪贴板里有文本时不去碰可能很大的图片。
//!
//! 图片直接取 PNG 字节：剪贴板有 PNG 时 0.5 ms 左右；只有 TIFF 时在这里用 AppKit 转成 PNG，
//! 上层不碰 TIFF。不用 arboard 的 `get_image`：它只读 TIFF、解成 RGBA，存文件还得再编 PNG。

use std::ffi::{CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use kelp_appcore::paste::{ClipboardKinds, ClipboardSnapshot};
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

pub fn clipboard_read_text() -> Option<String> {
    read_text(&NSPasteboard::generalPasteboard())
}

/// 剪贴板里的图片，PNG 字节。只有 TIFF 时转成 PNG；转不了或者没有图片时是 `None`。
pub fn clipboard_read_png() -> Option<Vec<u8>> {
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
            change_count: pb.changeCount() as i64,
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

fn read_text(pb: &NSPasteboard) -> Option<String> {
    autoreleasepool(|_| {
        // SAFETY: 常量字符串，进程里一直有效。
        let ty = unsafe { NSPasteboardTypeString };
        pb.stringForType(ty).map(|s| s.to_string())
    })
}

fn read_png(pb: &NSPasteboard) -> Option<Vec<u8>> {
    autoreleasepool(|_| {
        // SAFETY: 常量字符串，进程里一直有效。
        let (png, tiff) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
        if let Some(data) = pb.dataForType(png) {
            return Some(data.to_vec());
        }
        let data = pb.dataForType(tiff)?;
        let rep = NSBitmapImageRep::imageRepWithData(&data)?;
        // SAFETY: 空的属性字典，类型和文档要求的一致。
        let png = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        }?;
        Some(png.to_vec())
    })
}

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
        assert_eq!(read_png(&pb.0), None);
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
        assert_eq!(read_png(&pb.0).as_deref(), Some(PNG));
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
        let png = read_png(&pb.0).expect("converted");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let rep = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&png)).unwrap();
        assert_eq!((rep.pixelsWide(), rep.pixelsHigh()), (1, 1));
    }

    #[test]
    fn file_urls_keep_the_exact_path() {
        let tmp = std::env::temp_dir().join(format!("kelp-clip-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("测试 图 (1).png");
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
        assert_eq!(read_file_urls(&pb.0), vec![file.clone()]);

        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
