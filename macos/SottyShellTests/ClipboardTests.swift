// host 的剪贴板回调。每个测试用一块私有的剪贴板（pasteboardWithUniqueName），不碰用户的剪贴板。

import AppKit
import CSotty
import XCTest

@testable import SottyShell

final class ClipboardTests: XCTestCase {
    var pb: NSPasteboard!

    override func setUp() {
        pb = NSPasteboard.withUniqueName()
    }

    override func tearDown() {
        pb.releaseGlobally()
    }

    /// 取走字节并释放（和 Rust 一样调 free_string）。
    func take(_ s: sotty_string_s) -> [UInt8]? {
        guard let ptr = s.ptr else {
            XCTAssertEqual(s.len, 0)
            return nil
        }
        let bytes = Array(UnsafeBufferPointer(start: ptr, count: s.len))
        Clipboard.free(s)
        return bytes
    }

    static func tiff(_ wide: Int, _ high: Int) -> Data {
        let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: wide, pixelsHigh: high, bitsPerSample: 8,
            samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
            bytesPerRow: 0, bitsPerPixel: 0)!
        return rep.tiffRepresentation!
    }

    func testEmptyPasteboard() {
        pb.clearContents()
        let snapshot = Clipboard.snapshot(pb)
        XCTAssertEqual(snapshot.kinds, 0)
        XCTAssertEqual(snapshot.change_count, Int64(pb.changeCount))
        XCTAssertNil(take(Clipboard.readText(pb)))
        XCTAssertNil(take(Clipboard.readFileURLs(pb)))
        XCTAssertNil(take(Clipboard.readPNG(pb, refused: nil)))
    }

    func testTextIsWrittenAndReadBack() {
        let text = Array("héllo\nworld".utf8)
        text.withUnsafeBufferPointer {
            Clipboard.write(pb, text: sotty_string_s(ptr: $0.baseAddress, len: $0.count))
        }
        XCTAssertEqual(Clipboard.snapshot(pb).kinds, UInt8(SOTTY_CLIPBOARD_TEXT))
        XCTAssertEqual(take(Clipboard.readText(pb)), text)
    }

    func testOnlyTheFirstTextItemIsRead() {
        pb.clearContents()
        let items = ["one", "two"].map { text -> NSPasteboardItem in
            let item = NSPasteboardItem()
            item.setString(text, forType: .string)
            return item
        }
        pb.writeObjects(items)
        XCTAssertEqual(take(Clipboard.readText(pb)), Array("one".utf8))
    }

    func testPNGIsReadAsIs() throws {
        let rep = NSBitmapImageRep(data: Self.tiff(1, 1))!
        let png = try XCTUnwrap(rep.representation(using: .png, properties: [:]))
        pb.clearContents()
        pb.setData(png, forType: .png)
        XCTAssertNotEqual(Clipboard.snapshot(pb).kinds & UInt8(SOTTY_CLIPBOARD_PNG), 0)
        XCTAssertEqual(take(Clipboard.readPNG(pb, refused: nil)), Array(png))
    }

    func testTIFFOnlyIsConvertedToPNG() throws {
        pb.clearContents()
        pb.setData(Self.tiff(3, 2), forType: .tiff)
        XCTAssertEqual(Clipboard.snapshot(pb).kinds, UInt8(SOTTY_CLIPBOARD_TIFF))
        let png = try XCTUnwrap(take(Clipboard.readPNG(pb, refused: nil)))
        XCTAssertEqual(Array(png.prefix(4)), [0x89, 0x50, 0x4E, 0x47])
        let rep = try XCTUnwrap(NSBitmapImageRep(data: Data(png)))
        XCTAssertEqual([rep.pixelsWide, rep.pixelsHigh], [3, 2])
    }

    func testOversizedPNGIsRefusedWithItsSize() {
        pb.clearContents()
        let size = Clipboard.maxImageBytes + 1
        pb.setData(Data(count: size), forType: .png)
        var refused = sotty_png_refused_s(reason: 0, bytes: 0)
        XCTAssertNil(take(Clipboard.readPNG(pb, refused: &refused)))
        XCTAssertEqual(refused.reason, UInt8(SOTTY_PNG_REFUSED_TOO_LARGE))
        XCTAssertEqual(refused.bytes, UInt64(size))
    }

    func testPixelLimitForTIFF() {
        XCTAssertFalse(Clipboard.tooManyPixels(wide: 8000, high: 8000))
        XCTAssertTrue(Clipboard.tooManyPixels(wide: 8193, high: 8192))
        XCTAssertTrue(Clipboard.tooManyPixels(wide: .max, high: .max))
        XCTAssertFalse(Clipboard.tooManyPixels(wide: -1, high: 10))
    }

    func testFileURLsKeepTheExactPathBytes() throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("sotty-clipboard-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let file = dir.appendingPathComponent("café 1.txt")
        try Data().write(to: file)
        pb.clearContents()
        pb.writeObjects([file as NSURL, URL(string: "https://example.com/")! as NSURL])
        let bytes = try XCTUnwrap(take(Clipboard.readFileURLs(pb)))
        let expected = file.withUnsafeFileSystemRepresentation { String(cString: $0!) }
        XCTAssertEqual(bytes, Array(expected.utf8) + [0], "only the local file, ending in \\0")
    }
}
