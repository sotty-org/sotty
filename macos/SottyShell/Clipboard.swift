// host 的剪贴板回调（sotty.h 的 sotty_host_s，docs/design/macos-shell.md §3.6）。规则照 sotty-platform 的
// `macos/clipboard.rs`（winit 前端用的那一份）：先只看类型，Rust 选好来源再只读那一种；只有 TIFF 时
// 在这里转成 PNG，Rust 不碰 TIFF。
//
// 返回给 Rust 的字节都用 malloc 分配，Rust 用完调 free_string。读图片在 Rust 的后台线程上调，
// 可能和主线程上的剪贴板调用同时进行，所以这里的函数不碰任何 app 对象，只碰传进来的 NSPasteboard。

import AppKit
import CSotty

enum Clipboard {
    /// PNG 的上限，和 sotty_appcore::paste::MAX_IMAGE_BYTES 一致。
    static let maxImageBytes = 64 << 20
    /// TIFF 转换前的上限：字节数和像素数×4 都按它比。
    static let maxTiffBytes = 4 * maxImageBytes

    static let none = sotty_string_s(ptr: nil, len: 0)

    /// host 回调读写的剪贴板。C 回调不带上下文，所以放在这里；测试换成自己的（silenceForTests），
    /// 不读写用户的剪贴板。
    static var host = NSPasteboard.general

    static func snapshot(_ pb: NSPasteboard) -> sotty_clipboard_snapshot_s {
        autoreleasepool {
            var kinds: UInt8 = 0
            for type in pb.types ?? [] {
                switch type {
                case .fileURL: kinds |= UInt8(SOTTY_CLIPBOARD_FILE_URLS)
                case .string: kinds |= UInt8(SOTTY_CLIPBOARD_TEXT)
                case .png: kinds |= UInt8(SOTTY_CLIPBOARD_PNG)
                case .tiff: kinds |= UInt8(SOTTY_CLIPBOARD_TIFF)
                default: break
                }
            }
            return sotty_clipboard_snapshot_s(change_count: Int64(pb.changeCount), kinds: kinds)
        }
    }

    /// 第一个带文字的 item 的文字（不拼接多个 item，和 arboard、sotty-platform 一样）。空字符串当没有。
    static func readText(_ pb: NSPasteboard) -> sotty_string_s {
        autoreleasepool {
            let text = pb.pasteboardItems?.lazy.compactMap { $0.string(forType: .string) }.first
            guard let text, !text.isEmpty else { return none }
            return copy(Array(text.utf8))
        }
    }

    /// 本地文件的路径（fileSystemRepresentation，不做 Unicode 规范化），每条后面跟一个 \0。
    static func readFileURLs(_ pb: NSPasteboard) -> sotty_string_s {
        autoreleasepool {
            let urls =
                pb.readObjects(
                    forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true])
                as? [URL] ?? []
            var bytes: [UInt8] = []
            for url in urls where url.isFileURL {
                url.withUnsafeFileSystemRepresentation { path in
                    guard let path else { return }
                    bytes.append(contentsOf: UnsafeBufferPointer(start: path, count: strlen(path)).map { UInt8(bitPattern: $0) })
                    bytes.append(0)
                }
            }
            return bytes.isEmpty ? none : copy(bytes)
        }
    }

    /// 图片的 PNG 字节。剪贴板有 PNG 直接给；只有 TIFF 时转成 PNG。超限时返回空，填 refused。
    static func readPNG(_ pb: NSPasteboard, refused: UnsafeMutablePointer<sotty_png_refused_s>?)
        -> sotty_string_s
    {
        autoreleasepool {
            if let png = pb.data(forType: .png), !png.isEmpty {
                guard png.count <= maxImageBytes else {
                    refuse(refused, reason: SOTTY_PNG_REFUSED_TOO_LARGE, bytes: png.count)
                    return none
                }
                return copy(png)
            }
            guard let tiff = pb.data(forType: .tiff) else { return none }
            guard tiff.count <= maxTiffBytes else {
                refuse(refused, reason: SOTTY_PNG_REFUSED_TOO_LARGE_TO_CONVERT, bytes: 0)
                return none
            }
            guard let rep = NSBitmapImageRep(data: tiff) else { return none }
            if tooManyPixels(wide: rep.pixelsWide, high: rep.pixelsHigh) {
                refuse(refused, reason: SOTTY_PNG_REFUSED_TOO_LARGE_TO_CONVERT, bytes: 0)
                return none
            }
            guard let png = rep.representation(using: .png, properties: [:]) else { return none }
            guard png.count <= maxImageBytes else {
                refuse(refused, reason: SOTTY_PNG_REFUSED_TOO_LARGE, bytes: png.count)
                return none
            }
            return copy(png)
        }
    }

    /// 写入文字，立即写进去（不用延迟提供数据：后台读剪贴板时系统不用回主线程向我们要数据）。
    static func write(_ pb: NSPasteboard, text: sotty_string_s) {
        let string = Self.string(text)
        pb.clearContents()
        pb.setString(string, forType: .string)
    }

    static func tooManyPixels(wide: Int, high: Int) -> Bool {
        let raw = UInt64(max(wide, 0)).multipliedReportingOverflow(by: UInt64(max(high, 0)))
        guard !raw.overflow else { return true }
        let bytes = raw.partialValue.multipliedReportingOverflow(by: 4)
        return bytes.overflow || bytes.partialValue > UInt64(maxTiffBytes)
    }

    /// 借用的 sotty_string_s 读成 Swift 字符串（Rust 给的是 UTF-8）。
    static func string(_ s: sotty_string_s) -> String {
        guard let ptr = s.ptr, s.len > 0 else { return "" }
        return String(decoding: UnsafeBufferPointer(start: ptr, count: s.len), as: UTF8.self)
    }

    /// 拷出字节（借来的 sotty_string_s，不释放）。
    static func data(_ s: sotty_string_s) -> Data {
        guard let ptr = s.ptr, s.len > 0 else { return Data() }
        return Data(bytes: ptr, count: s.len)
    }

    static func free(_ s: sotty_string_s) {
        Foundation.free(UnsafeMutableRawPointer(mutating: s.ptr))
    }

    private static func refuse(
        _ refused: UnsafeMutablePointer<sotty_png_refused_s>?, reason: Int32, bytes: Int
    ) {
        refused?.pointee = sotty_png_refused_s(reason: UInt8(reason), bytes: UInt64(bytes))
    }

    private static func copy<C: Collection>(_ bytes: C) -> sotty_string_s where C.Element == UInt8 {
        guard let ptr = malloc(max(bytes.count, 1))?.assumingMemoryBound(to: UInt8.self) else {
            return none
        }
        _ = UnsafeMutableBufferPointer(start: ptr, count: bytes.count).initialize(from: bytes)
        return sotty_string_s(ptr: UnsafePointer(ptr), len: bytes.count)
    }
}
