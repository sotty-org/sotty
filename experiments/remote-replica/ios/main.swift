// 演示 App：一个铺满屏幕的 CAMetalLayer，交给 Rust（src/ios.rs）画终端；竖着拖动滚历史。
// 内容是 App 包里的 demo.bin（终端输出字节）。

import UIKit

@_silgen_name("demo_new")
func demo_new(_ layer: UnsafeMutableRawPointer, _ w: UInt32, _ h: UInt32, _ scale: Double,
              _ bytes: UnsafePointer<UInt8>, _ len: Int) -> OpaquePointer
@_silgen_name("demo_frame") func demo_frame(_ d: OpaquePointer)
@_silgen_name("demo_scroll") func demo_scroll(_ d: OpaquePointer, _ lines: Int32)

final class TerminalView: UIView {
    override class var layerClass: AnyClass { CAMetalLayer.self }
    private var demo: OpaquePointer?
    private var carried: CGFloat = 0
    private let lineHeight: CGFloat = 16

    override func didMoveToWindow() {
        super.didMoveToWindow()
        guard window != nil, demo == nil else { return }
        let scale = window!.screen.scale
        layer.contentsScale = scale
        let size = bounds.inset(by: safeAreaInsets).size
        let data = (try? Data(contentsOf: Bundle.main.url(forResource: "demo", withExtension: "bin")!)) ?? Data()
        demo = data.withUnsafeBytes { raw in
            demo_new(Unmanaged.passUnretained(layer).toOpaque(), UInt32(size.width * scale),
                     UInt32(size.height * scale), Double(scale),
                     raw.bindMemory(to: UInt8.self).baseAddress!, data.count)
        }
        CADisplayLink(target: self, selector: #selector(tick)).add(to: .main, forMode: .common)
        addGestureRecognizer(UIPanGestureRecognizer(target: self, action: #selector(pan(_:))))
    }

    @objc private func tick() { if let demo { demo_frame(demo) } }

    @objc private func pan(_ g: UIPanGestureRecognizer) {
        guard let demo else { return }
        carried += g.translation(in: self).y
        g.setTranslation(.zero, in: self)
        let lines = Int32(carried / lineHeight)
        if lines != 0 {
            carried -= CGFloat(lines) * lineHeight
            demo_scroll(demo, lines)
        }
    }
}

final class ViewController: UIViewController {
    override func loadView() { view = TerminalView() }
    override var prefersStatusBarHidden: Bool { true }
}

final class AppDelegate: UIResponder, UIApplicationDelegate {}

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    func scene(_ scene: UIScene, willConnectTo _: UISceneSession, options _: UIScene.ConnectionOptions) {
        let window = UIWindow(windowScene: scene as! UIWindowScene)
        window.rootViewController = ViewController()
        window.makeKeyAndVisible()
        self.window = window
    }
}

UIApplicationMain(CommandLine.argc, CommandLine.unsafeArgv, nil, NSStringFromClass(AppDelegate.self))
