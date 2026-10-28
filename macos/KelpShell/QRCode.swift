// 配对二维码（docs/design/remote-qr-pairing.md §8）：CoreImage 的 CIQRCodeGenerator 出模块，自己按
// 整数倍、最近邻画成位图。白底黑码，深色模式也一样；四周至少 4 个模块的白边（扫码器要的静区）。
//
// 生成器出的图一个模块一个像素，自带一圈白边。先把它画成灰度位图，按黑色像素的外框取出模块，再画
// 到目标大小：模块边长取能放下"模块数 + 两边各 4 个模块"的最大整数倍，剩下的像素都算进白边，图正好
// 是目标的像素数，显示时不再缩放。

import CoreGraphics
import CoreImage

enum QRCode {
    /// 面板上显示的边长（pt）。
    static let side: CGFloat = 240
    /// 四周白边至少几个模块。
    static let quietModules = 4

    /// 一个符号的模块。dark[y * size + x]，y 从上往下。
    struct Matrix: Equatable {
        var size: Int
        var dark: [Bool]
        /// 生成器自带的白边（模块数）。
        var generatorMargin: Int

        subscript(x x: Int, y y: Int) -> Bool { dark[y * size + x] }

        /// ISO 18004 的版本：边长 17 + 4 × 版本。
        var version: Int { (size - 17) / 4 }
    }

    /// 画好的码。payload 是编进去的字符串，按它和像素数判断要不要重画。
    struct Rendered: Equatable {
        var payload: String
        var image: CGImage
        /// 位图的边长（像素）。
        var pixels: Int
        /// 显示时一个像素多少 pt 的倒数（窗口的 backingScaleFactor）。
        var scale: CGFloat
        var layout: Layout
        var version: Int

        static func == (a: Self, b: Self) -> Bool {
            a.payload == b.payload && a.pixels == b.pixels && a.scale == b.scale && a.image === b.image
        }
    }

    /// 模块怎么摆进位图。
    struct Layout: Equatable {
        /// 模块的边长（像素），整数。
        var module: Int
        /// 左边、上边的白边（像素）。右边、下边是剩下的，最多多 1 像素。
        var margin: Int
    }

    /// 字节模式、纠错 M。编不进去（太长）时 nil。
    static func matrix(_ payload: Data) -> Matrix? {
        guard let filter = CIFilter(name: "CIQRCodeGenerator") else { return nil }
        filter.setValue(payload, forKey: "inputMessage")
        filter.setValue("M", forKey: "inputCorrectionLevel")
        guard let output = filter.outputImage else { return nil }
        let extent = output.extent.integral
        let width = Int(extent.width)
        let height = Int(extent.height)
        guard width > 0, width == height else { return nil }
        // 不做颜色管理：模块只有 0 和 1。
        let context = CIContext(options: [.workingColorSpace: NSNull(), .outputColorSpace: NSNull()])
        guard let cg = context.createCGImage(output, from: extent),
            let gray = grayscale(cg, width: width, height: height)
        else { return nil }
        // 黑色像素的外框就是符号：三个角上有定位图形，外框正好是整个符号。
        var minX = width, minY = height, maxX = -1, maxY = -1
        for y in 0..<height {
            for x in 0..<width where gray[y * width + x] < 128 {
                minX = min(minX, x)
                maxX = max(maxX, x)
                minY = min(minY, y)
                maxY = max(maxY, y)
            }
        }
        let size = maxX - minX + 1
        guard maxX >= 0, size == maxY - minY + 1, size >= 21, (size - 17) % 4 == 0 else { return nil }
        var dark = [Bool](repeating: false, count: size * size)
        for y in 0..<size {
            for x in 0..<size {
                dark[y * size + x] = gray[(y + minY) * width + x + minX] < 128
            }
        }
        return Matrix(size: size, dark: dark, generatorMargin: minX)
    }

    /// 灰度位图，第 0 行是图的上边。
    private static func grayscale(_ image: CGImage, width: Int, height: Int) -> [UInt8]? {
        var pixels = [UInt8](repeating: 255, count: width * height)
        let drawn = pixels.withUnsafeMutableBytes { buffer -> Bool in
            guard
                let context = CGContext(
                    data: buffer.baseAddress, width: width, height: height, bitsPerComponent: 8,
                    bytesPerRow: width, space: CGColorSpaceCreateDeviceGray(),
                    bitmapInfo: CGImageAlphaInfo.none.rawValue)
            else { return false }
            context.interpolationQuality = .none
            context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        return drawn ? pixels : nil
    }

    /// 边长 `pixels` 的位图里怎么摆 `modules` 个模块：模块边长是整数，四周至少 quietModules 个模块
    /// 的白边。放不下时 nil。
    static func layout(modules: Int, pixels: Int) -> Layout? {
        let module = pixels / (modules + 2 * quietModules)
        guard modules > 0, module >= 1 else { return nil }
        return Layout(module: module, margin: (pixels - modules * module) / 2)
    }

    /// 画成边长 `pixels` 的灰度位图，白底黑码。
    static func image(_ matrix: Matrix, pixels: Int) -> (CGImage, Layout)? {
        guard let layout = layout(modules: matrix.size, pixels: pixels),
            let context = CGContext(
                data: nil, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: 0,
                space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.none.rawValue)
        else { return nil }
        context.setShouldAntialias(false)
        context.setFillColor(gray: 1, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: pixels, height: pixels))
        context.setFillColor(gray: 0, alpha: 1)
        let m = layout.module
        for y in 0..<matrix.size {
            for x in 0..<matrix.size where matrix[x: x, y: y] {
                // CG 的 y 轴朝上：第 y 行（从上数）的底边在 pixels - margin - (y + 1) × m。
                context.fill(
                    CGRect(
                        x: layout.margin + x * m, y: pixels - layout.margin - (y + 1) * m, width: m,
                        height: m))
            }
        }
        guard let image = context.makeImage() else { return nil }
        return (image, layout)
    }

    /// 字符串的 UTF-8 字节原样编进去，画成边长 `pixels` 的位图。
    static func render(_ payload: String, pixels: Int, scale: CGFloat) -> Rendered? {
        guard let matrix = matrix(Data(payload.utf8)),
            let (image, layout) = image(matrix, pixels: pixels)
        else { return nil }
        return Rendered(
            payload: payload, image: image, pixels: pixels, scale: scale, layout: layout,
            version: matrix.version)
    }
}
