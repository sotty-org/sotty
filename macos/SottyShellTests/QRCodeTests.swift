// 配对二维码（QRCode.swift）：编进去的字节原样解得回来，模块按整数倍放大，四周的白边够宽，白底
// 黑码、方向是对的。配对内容照 sotty-remote 的 `pairing_lengths` 测试的几种输入拼，长度和它量的
// 一样（206、244、281、346 字节），指纹和 token 换成不重复的十六进制，长度不变。不链接 Rust。

import CoreImage
import XCTest

@testable import SottyShell

final class QRCodeTests: XCTestCase {
    /// 64 个十六进制字符，不全一样。
    static func hex(_ seed: Int) -> String {
        let digits = Array("0123456789abcdef")
        return String((0..<64).map { digits[($0 * 7 + seed) % 16] })
    }

    /// 和 Rust 的 serde_json::to_string(&Pairing) 同样的键顺序和紧凑格式。
    static func pairing(host: String, addresses: [String] = []) -> String {
        var text =
            #"{"version":2,"host":"\#(host)","port":9237,"fingerprint":"\#(hex(3))","token":"\#(hex(5))""#
        if !addresses.isEmpty {
            text += #","addresses":["# + addresses.map { "\"\($0)\"" }.joined(separator: ",") + "]"
        }
        return text + "}"
    }

    /// Tailscale；.local 带 1 个 IP；带 3 个最长的不同网段 IP；63 字符的主机名带 4 个最长的 IP。
    static let samples: [(name: String, payload: String, bytes: Int)] = [
        ("tailscale", pairing(host: "100.101.102.103"), 206),
        ("local + 1", pairing(host: "HenrydeMacBook-Pro.local", addresses: ["192.168.1.20"]), 244),
        (
            "local + 3",
            pairing(
                host: "HenrydeMacBook-Pro.local",
                addresses: ["192.168.100.200", "172.16.100.200", "10.100.100.200"]), 281
        ),
        (
            "long + 4",
            pairing(
                host: String(repeating: "a", count: 63) + ".local",
                addresses: ["192.168.100.200", "192.168.100.201", "192.168.200.200", "192.168.200.201"]),
            346
        ),
    ]

    /// 用 CoreImage 的识别器解回来。
    static func decode(_ image: CGImage) -> CIQRCodeFeature? {
        let detector = CIDetector(
            ofType: CIDetectorTypeQRCode, context: nil,
            options: [CIDetectorAccuracy: CIDetectorAccuracyHigh])
        return detector?.features(in: CIImage(cgImage: image)).compactMap { $0 as? CIQRCodeFeature }.first
    }

    /// 位图的灰度值，第 0 行是上边。
    static func pixels(_ image: CGImage) -> [UInt8] {
        let width = image.width, height = image.height
        var data = [UInt8](repeating: 128, count: width * height)
        data.withUnsafeMutableBytes { buffer in
            let context = CGContext(
                data: buffer.baseAddress, width: width, height: height, bitsPerComponent: 8,
                bytesPerRow: width, space: CGColorSpaceCreateDeviceGray(),
                bitmapInfo: CGImageAlphaInfo.none.rawValue)!
            context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
        }
        return data
    }

    func testTheSamplesHaveTheMeasuredLengths() {
        for sample in Self.samples {
            XCTAssertEqual(sample.payload.utf8.count, sample.bytes, sample.name)
        }
    }

    /// 每份配对在 1x 和 2x 屏上：解出来的字节和输入一样，纠错是 M，版本和模块数对得上。打印各自的
    /// 版本（报告用）。
    func testEverySampleDecodesBackToTheSameBytes() throws {
        for sample in Self.samples {
            for scale: CGFloat in [1, 2] {
                let pixels = Int(QRCode.side * scale)
                let code = try XCTUnwrap(
                    QRCode.render(sample.payload, pixels: pixels, scale: scale), sample.name)
                XCTAssertEqual(code.image.width, pixels)
                XCTAssertEqual(code.image.height, pixels)
                let feature = try XCTUnwrap(Self.decode(code.image), "\(sample.name) @\(scale)x")
                XCTAssertEqual(
                    feature.messageString.map { Data($0.utf8) }, Data(sample.payload.utf8),
                    "\(sample.name) @\(scale)x")
                let descriptor = try XCTUnwrap(feature.symbolDescriptor)
                XCTAssertEqual(descriptor.errorCorrectionLevel, .levelM, sample.name)
                XCTAssertEqual(descriptor.symbolVersion, code.version, sample.name)
                if scale == 2 {
                    let modules = 17 + 4 * code.version
                    print(
                        "QR \(sample.name): \(sample.bytes) bytes, version \(code.version) "
                            + "(\(modules)×\(modules)), \(code.layout.module) px per module at 2x")
                }
            }
        }
    }

    /// 生成器出来的模块：边长 17 + 4 × 版本；三个角上有定位图形，右下角没有（方向没反）。打印生成器
    /// 自带的白边宽度。
    func testTheMatrixIsUprightWithThreeFinderPatterns() throws {
        let matrix = try XCTUnwrap(QRCode.matrix(Data(Self.samples[1].payload.utf8)))
        XCTAssertEqual(matrix.size, 17 + 4 * matrix.version)
        func finder(_ x0: Int, _ y0: Int) -> Bool {
            // 7×7：外圈黑、第二圈白、中间 3×3 黑。
            for y in 0..<7 {
                for x in 0..<7 {
                    let ring = min(x, y, 6 - x, 6 - y)
                    if matrix[x: x0 + x, y: y0 + y] != (ring != 1) { return false }
                }
            }
            return true
        }
        let far = matrix.size - 7
        XCTAssertTrue(finder(0, 0), "top left")
        XCTAssertTrue(finder(far, 0), "top right")
        XCTAssertTrue(finder(0, far), "bottom left")
        XCTAssertFalse(finder(far, far), "bottom right")
        print("CIQRCodeGenerator margin: \(matrix.generatorMargin) modules")
    }

    /// 模块边长是整数，每个模块里的像素都一样；四周至少 4 个模块的白边；角上是白的、模块是纯黑纯白。
    func testModulesScaleByWholePixelsInsideAQuietZone() throws {
        for sample in Self.samples {
            for pixels in [240, 480, 481, 720] {
                let code = try XCTUnwrap(QRCode.render(sample.payload, pixels: pixels, scale: 2))
                let matrix = try XCTUnwrap(QRCode.matrix(Data(sample.payload.utf8)))
                let m = code.layout.module
                let margin = code.layout.margin
                XCTAssertGreaterThanOrEqual(m, 1)
                // 能放下的最大整数倍：再大一倍就放不下白边。
                XCTAssertGreaterThan(
                    (m + 1) * (matrix.size + 2 * QRCode.quietModules), pixels, "\(sample.name) \(pixels)")
                XCTAssertGreaterThanOrEqual(margin, QRCode.quietModules * m)
                let far = pixels - margin - matrix.size * m
                XCTAssertGreaterThanOrEqual(far, QRCode.quietModules * m)
                XCTAssertLessThanOrEqual(abs(far - margin), 1)
                let gray = Self.pixels(code.image)
                XCTAssertTrue(gray.allSatisfy { $0 == 0 || $0 == 255 }, "only black and white")
                // 白边全白。
                for y in 0..<pixels {
                    for x in 0..<pixels
                    where x < margin || y < margin || x >= pixels - far || y >= pixels - far {
                        if gray[y * pixels + x] != 255 {
                            XCTFail("\(sample.name) \(pixels): quiet zone pixel \(x),\(y) is dark")
                            return
                        }
                    }
                }
                // 每个模块的像素都和模块一样。
                for my in 0..<matrix.size {
                    for mx in 0..<matrix.size {
                        let want: UInt8 = matrix[x: mx, y: my] ? 0 : 255
                        for dy in 0..<m {
                            for dx in 0..<m {
                                let x = margin + mx * m + dx, y = margin + my * m + dy
                                if gray[y * pixels + x] != want {
                                    XCTFail("\(sample.name) \(pixels): module \(mx),\(my) pixel \(dx),\(dy)")
                                    return
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    func testLayoutNeedsRoomForTheQuietZone() {
        XCTAssertEqual(QRCode.layout(modules: 21, pixels: 29), QRCode.Layout(module: 1, margin: 4))
        XCTAssertNil(QRCode.layout(modules: 21, pixels: 28))
        XCTAssertEqual(QRCode.layout(modules: 65, pixels: 480), QRCode.Layout(module: 6, margin: 45))
    }

    /// 超过 M 的容量（version 40 字节模式 2331 字节）时没有码，不崩。
    func testTooLongPayloadHasNoCode() {
        XCTAssertNil(QRCode.render(String(repeating: "x", count: 3000), pixels: 480, scale: 2))
    }
}
