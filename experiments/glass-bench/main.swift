// glass-bench：量 Liquid Glass 侧栏、透明背景放在 Metal 层旁边或上面时的代价
// （docs/research/liquid-glass.md §5）。会开一个真窗口，只由用户在安静窗口里运行（run.sh），
// 不合成任何键鼠事件。
//
// 用法：glass-bench --config A|B|C|D|E --state idle|spinner|full --seconds 60 --warmup 5 --out r.json
//   A 纯色侧栏 + 不透明 Metal（现状）
//   B 玻璃侧栏放在 Metal 层旁边
//   C 玻璃侧栏盖在铺满窗口的 Metal 层上
//   D 透明 Metal（不透明度 0.9），下面是 NSVisualEffectView（behind-window）
//   E 透明 Metal（不透明度 0.9），下面是 NSGlassEffectView（Ghostty 的 macos-glass-regular 做法）
//   idle 只画第一帧；spinner 8 fps；full 每个 vsync 整屏重画
// 结果：每帧 present 的间隔、本进程 CPU 时间，写成一行 JSON。WindowServer 的 CPU 由 run.sh 量。

import AppKit
import Metal
import QuartzCore

let sidebarWidth: CGFloat = 260
let windowSize = NSSize(width: 1600, height: 1000)
/// 终端背景（Sotty Dark 是纯黑；窗口背景色和它一样，见 liquid-glass.md §8）
let background = NSColor(srgbRed: 0, green: 0, blue: 0, alpha: 1)
let sidebarColor = NSColor(srgbRed: 0.08, green: 0.08, blue: 0.09, alpha: 1)
let translucentOpacity: Float = 0.9

struct Options {
    var config = "A"
    var state = "full"
    var seconds = 60.0
    var warmup = 5.0
    var out: String?

    init(_ args: [String]) {
        var it = args.dropFirst().makeIterator()
        while let a = it.next() {
            let v = it.next() ?? ""
            switch a {
            case "--config": config = v
            case "--state": state = v
            case "--seconds": seconds = Double(v) ?? seconds
            case "--warmup": warmup = Double(v) ?? warmup
            case "--out": out = v
            default: fatalError("unknown argument \(a)")
            }
        }
        precondition(["A", "B", "C", "D", "E", "T"].contains(config), "config 是 A–E 或 T")
        precondition(["idle", "spinner", "full"].contains(state), "state 是 idle、spinner、full")
    }

    var translucent: Bool { config == "D" || config == "E" || config == "T" }
}

/// 全屏一个三角形，片元着色器画出像终端文字的格子：每格 9×18 px，按 (格子, 帧号) 哈希决定有没有"字"。
/// full 时每帧所有格子都变；spinner 时只有左上角 4×1 格在变，其余不变（和 Sotty 一样仍整屏 present）
let shaderSource = """
#include <metal_stdlib>
using namespace metal;

struct Uniforms { uint frame; uint changing_cells; float bg_alpha; };

vertex float4 vs(uint vid [[vertex_id]]) {
    float2 p = float2((vid << 1) & 2, vid & 2);
    return float4(p * 2.0 - 1.0, 0.0, 1.0);
}

static float hash(uint2 c, uint f) {
    uint h = c.x * 73856093u ^ c.y * 19349663u ^ f * 83492791u;
    h ^= h >> 13; h *= 0x5bd1e995u; h ^= h >> 15;
    return float(h & 0xffffu) / 65535.0;
}

fragment float4 fs(float4 pos [[position]], constant Uniforms& u [[buffer(0)]]) {
    uint2 cell = uint2(pos.xy) / uint2(9, 18);
    uint2 in_cell = uint2(pos.xy) % uint2(9, 18);
    bool changing = u.changing_cells == 0 || (cell.y == 0 && cell.x < u.changing_cells);
    uint f = changing ? u.frame : 0u;
    bool ink = hash(cell, f) > 0.45 && in_cell.x > 1 && in_cell.x < 8 && in_cell.y > 3 && in_cell.y < 15
        && hash(uint2(pos.xy), f) > 0.35;
    if (ink) { return float4(0.85, 0.85, 0.85, 1.0); }
    // 预乘 alpha：背景是黑色，乘完还是 0
    return float4(0.0, 0.0, 0.0, u.bg_alpha);
}
"""

struct Uniforms {
    var frame: UInt32
    var changingCells: UInt32
    var bgAlpha: Float
}

final class MetalView: NSView {
    let device: MTLDevice
    let queue: MTLCommandQueue
    let pipeline: MTLRenderPipelineState
    let opts: Options
    var frame_no: UInt32 = 0
    var lastDraw: CFTimeInterval = 0
    var presented: [CFTimeInterval] = []
    var recording = false
    var link: CADisplayLink?

    var metalLayer: CAMetalLayer { layer as! CAMetalLayer }

    init(opts: Options) {
        self.opts = opts
        device = MTLCreateSystemDefaultDevice()!
        queue = device.makeCommandQueue()!
        let lib = try! device.makeLibrary(source: shaderSource, options: nil)
        let desc = MTLRenderPipelineDescriptor()
        desc.vertexFunction = lib.makeFunction(name: "vs")
        desc.fragmentFunction = lib.makeFunction(name: "fs")
        desc.colorAttachments[0].pixelFormat = .bgra8Unorm
        pipeline = try! device.makeRenderPipelineState(descriptor: desc)
        super.init(frame: .zero)
        wantsLayer = true
        layerContentsRedrawPolicy = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    override func makeBackingLayer() -> CALayer {
        let l = CAMetalLayer()
        l.device = device
        l.pixelFormat = .bgra8Unorm
        l.framebufferOnly = true
        l.isOpaque = !opts.translucent
        return l
    }

    override func layout() {
        super.layout()
        let scale = window?.backingScaleFactor ?? 2
        metalLayer.contentsScale = scale
        metalLayer.drawableSize = CGSize(width: bounds.width * scale, height: bounds.height * scale)
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        guard window != nil, link == nil else { return }
        let l = displayLink(target: self, selector: #selector(step(_:)))
        l.add(to: .main, forMode: .common)
        link = l
    }

    @objc func step(_ l: CADisplayLink) {
        let now = l.timestamp
        switch opts.state {
        case "idle":
            if frame_no > 0 { return }
        case "spinner":
            if now - lastDraw < 1.0 / 8.0 { return }
        default:
            break
        }
        lastDraw = now
        draw()
    }

    func draw() {
        guard metalLayer.drawableSize.width > 0, let drawable = metalLayer.nextDrawable() else { return }
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = drawable.texture
        pass.colorAttachments[0].loadAction = .dontCare
        pass.colorAttachments[0].storeAction = .store
        let cb = queue.makeCommandBuffer()!
        let enc = cb.makeRenderCommandEncoder(descriptor: pass)!
        var u = Uniforms(
            frame: frame_no,
            changingCells: opts.state == "spinner" ? 4 : 0,
            bgAlpha: opts.translucent ? translucentOpacity : 1
        )
        enc.setRenderPipelineState(pipeline)
        enc.setFragmentBytes(&u, length: MemoryLayout<Uniforms>.stride, index: 0)
        enc.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        enc.endEncoding()
        if recording {
            drawable.addPresentedHandler { [weak self] d in
                let t = d.presentedTime
                guard t > 0 else { return }
                DispatchQueue.main.async { self?.presented.append(t) }
            }
        }
        cb.present(drawable)
        cb.commit()
        frame_no &+= 1
    }
}

func glassView() -> NSView {
    if #available(macOS 26.0, *) {
        let g = NSGlassEffectView()
        g.style = .regular
        return g
    }
    fatalError("B、C、E 要 macOS 26")
}

func solid(_ c: NSColor) -> NSView {
    let v = NSView()
    v.wantsLayer = true
    v.layer?.backgroundColor = c.cgColor
    return v
}

/// 按配置摆视图。frame 用绝对坐标，窗口不改尺寸
func build(_ opts: Options, in content: NSView) -> MetalView {
    let full = NSRect(origin: .zero, size: windowSize)
    let side = NSRect(x: 0, y: 0, width: sidebarWidth, height: windowSize.height)
    let rest = NSRect(x: sidebarWidth, y: 0, width: windowSize.width - sidebarWidth, height: windowSize.height)
    let metal = MetalView(opts: opts)
    func add(_ v: NSView, _ r: NSRect) {
        v.frame = r
        content.addSubview(v)
    }
    switch opts.config {
    case "A":
        add(solid(sidebarColor), side)
        add(metal, rest)
    case "B":
        add(glassView(), side)
        add(metal, rest)
    case "C":
        add(metal, full)
        add(glassView(), side)
    case "T":
        // 透明背景、不模糊（Sotty 的 window.background_opacity）：和 A 只差窗口和 Metal 层不 opaque
        add(solid(sidebarColor), side)
        add(metal, rest)
    case "D":
        let fx = NSVisualEffectView()
        fx.material = .underWindowBackground
        fx.blendingMode = .behindWindow
        fx.state = .active
        add(fx, full)
        add(solid(sidebarColor), side)
        add(metal, rest)
    default: // E
        let g = glassView()
        if #available(macOS 26.0, *), let g = g as? NSGlassEffectView {
            g.tintColor = background.withAlphaComponent(CGFloat(translucentOpacity))
        }
        add(g, full)
        add(solid(sidebarColor), side)
        add(metal, rest)
    }
    return metal
}

func percentile(_ xs: [Double], _ p: Double) -> Double {
    guard !xs.isEmpty else { return .nan }
    let s = xs.sorted()
    return s[min(s.count - 1, Int((Double(s.count - 1) * p).rounded()))]
}

func cpuSeconds() -> Double {
    var u = rusage()
    getrusage(RUSAGE_SELF, &u)
    func secs(_ t: timeval) -> Double { Double(t.tv_sec) + Double(t.tv_usec) / 1e6 }
    return secs(u.ru_utime) + secs(u.ru_stime)
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    let opts: Options
    var window: NSWindow!
    var metal: MetalView!

    init(opts: Options) { self.opts = opts }

    func applicationDidFinishLaunching(_ n: Notification) {
        window = NSWindow(
            contentRect: NSRect(x: 80, y: 80, width: windowSize.width, height: windowSize.height),
            styleMask: [.titled, .closable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        window.title = "glass-bench \(opts.config) \(opts.state)"
        window.titlebarAppearsTransparent = true
        if opts.translucent {
            window.isOpaque = false
            window.backgroundColor = .clear
        } else {
            window.backgroundColor = background
        }
        let content = NSView(frame: NSRect(origin: .zero, size: windowSize))
        content.wantsLayer = true
        window.contentView = content
        metal = build(opts, in: content)
        window.makeKeyAndOrderFront(nil)
        NSApp.activate()

        DispatchQueue.main.asyncAfter(deadline: .now() + opts.warmup) { [self] in
            metal.presented.removeAll()
            metal.recording = true
            let cpu0 = cpuSeconds()
            let t0 = CACurrentMediaTime()
            // run.sh 看到这一行才开始量 WindowServer
            print("MEASURE_START")
            fflush(stdout)
            DispatchQueue.main.asyncAfter(deadline: .now() + opts.seconds) { [self] in
                let wall = CACurrentMediaTime() - t0
                let cpu = cpuSeconds() - cpu0
                let p = metal.presented
                let gaps = zip(p.dropFirst(), p).map { ($0 - $1) * 1000 }
                let fields: [String: Any] = [
                    "config": opts.config,
                    "state": opts.state,
                    "seconds": wall,
                    "frames": p.count,
                    "interval_p50_ms": percentile(gaps, 0.5),
                    "interval_p99_ms": percentile(gaps, 0.99),
                    "interval_max_ms": gaps.max() ?? .nan,
                    "self_cpu_pct": cpu / wall * 100,
                    "os": ProcessInfo.processInfo.operatingSystemVersionString,
                ]
                // idle 只画一帧，没有间隔，百分位是 NaN；JSONSerialization 遇到 NaN 会抛异常，写成 null
                let r = fields.mapValues { v -> Any in
                    if let d = v as? Double, !d.isFinite { return NSNull() }
                    return v
                }
                let json = String(data: try! JSONSerialization.data(withJSONObject: r, options: [.sortedKeys]), encoding: .utf8)!
                print("RESULT", json)
                fflush(stdout)
                if let out = opts.out {
                    try! (json + "\n").write(toFile: out, atomically: true, encoding: .utf8)
                }
                NSApp.terminate(nil)
            }
        }
    }
}

/// `--check`：不开窗口，编译着色器、离屏画一帧 full 和一帧透明背景，检查像素，给自动检查用
func check() {
    let device = MTLCreateSystemDefaultDevice()!
    let lib = try! device.makeLibrary(source: shaderSource, options: nil)
    let desc = MTLRenderPipelineDescriptor()
    desc.vertexFunction = lib.makeFunction(name: "vs")
    desc.fragmentFunction = lib.makeFunction(name: "fs")
    desc.colorAttachments[0].pixelFormat = .bgra8Unorm
    let pipeline = try! device.makeRenderPipelineState(descriptor: desc)
    let (w, h) = (90, 36)
    let td = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: w, height: h, mipmapped: false)
    td.usage = .renderTarget
    td.storageMode = .shared
    for alpha: Float in [1, translucentOpacity] {
        let tex = device.makeTexture(descriptor: td)!
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = tex
        pass.colorAttachments[0].loadAction = .dontCare
        pass.colorAttachments[0].storeAction = .store
        let cb = device.makeCommandQueue()!.makeCommandBuffer()!
        let enc = cb.makeRenderCommandEncoder(descriptor: pass)!
        var u = Uniforms(frame: 1, changingCells: 0, bgAlpha: alpha)
        enc.setRenderPipelineState(pipeline)
        enc.setFragmentBytes(&u, length: MemoryLayout<Uniforms>.stride, index: 0)
        enc.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        enc.endEncoding()
        cb.commit()
        cb.waitUntilCompleted()
        var px = [UInt8](repeating: 0, count: w * h * 4)
        tex.getBytes(&px, bytesPerRow: w * 4, from: MTLRegionMake2D(0, 0, w, h), mipmapLevel: 0)
        let ink = stride(from: 0, to: px.count, by: 4).filter { px[$0 + 3] == 255 && px[$0] > 200 }.count
        let bg = stride(from: 0, to: px.count, by: 4).filter { px[$0] == 0 }.map { px[$0 + 3] }
        precondition(ink > 0 && ink < w * h / 2, "字的像素数不对：\(ink)")
        // 0.9 × 255 = 229.5，GPU 取 229 还是 230 都行
        let want = Int((alpha * 255).rounded())
        precondition(Set(bg).count == 1 && abs(Int(bg[0]) - want) <= 1, "背景 alpha 不对：\(Set(bg))")
        print("check ok: alpha \(alpha), ink \(ink) / \(w * h)")
    }
}

if CommandLine.arguments.contains("--check") {
    check()
    exit(0)
}

let opts = Options(CommandLine.arguments)
let app = NSApplication.shared
app.setActivationPolicy(.regular)
let delegate = AppDelegate(opts: opts)
app.delegate = delegate
app.run()
