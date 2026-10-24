// 输出那一半的观测端（G11 A）：用 ScreenCaptureKit 只抓被测终端的一个窗口，而且只抓窗口正中 4×4 点
// 的一小块（sourceRect）。probe 的格子在终端网格正中；网格不在窗口正中时（比如开着侧栏），用
// --dx、--dy 把这一小块挪过去（点，正数向右、向下）。每来一帧新画面，记下 WindowServer 显示它的
// 时刻（SCStreamFrameInfoDisplayTime，mach_absolute_time 的 tick）和这一小块中心像素的亮度。
// 帧不落盘，日志里只有时间和亮度。
//
//   open -n LatencyCapture.app --args --pid <终端的 PID> --out <capture.tsv> [--seconds 120]
//       [--dx <点>] [--dy <点>]
//
// 要"录屏与系统录音"权限，给的是 LatencyCapture.app 自己（用 open 起，不从终端起），见 README。

import CoreMedia
import CoreVideo
import Foundation
import ScreenCaptureKit

func arg(_ name: String) -> String? {
    let a = CommandLine.arguments
    guard let i = a.firstIndex(of: name), i + 1 < a.count else { return nil }
    return a[i + 1]
}

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data("capture: \(message)\n".utf8))
    exit(1)
}

final class Recorder: NSObject, SCStreamOutput, SCStreamDelegate {
    let out: FileHandle
    var frames = 0

    init(out: FileHandle) { self.out = out }

    func stream(
        _ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType
    ) {
        guard type == .screen,
            let infos = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
                as? [[SCStreamFrameInfo: Any]],
            let info = infos.first,
            let raw = info[.status] as? Int, SCFrameStatus(rawValue: raw) == .complete,
            let shown = info[.displayTime] as? UInt64,
            let pixels = CMSampleBufferGetImageBuffer(sample)
        else { return }
        CVPixelBufferLockBaseAddress(pixels, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(pixels, .readOnly) }
        guard let base = CVPixelBufferGetBaseAddress(pixels) else { return }
        // BGRA，取中心那个像素。
        let (w, h) = (CVPixelBufferGetWidth(pixels), CVPixelBufferGetHeight(pixels))
        let p = base.advanced(by: (h / 2) * CVPixelBufferGetBytesPerRow(pixels) + (w / 2) * 4)
            .assumingMemoryBound(to: UInt8.self)
        let luma = (Int(p[2]) * 299 + Int(p[1]) * 587 + Int(p[0]) * 114) / 1000
        frames += 1
        out.write(Data("\(shown)\t\(luma)\n".utf8))
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        fail("stream stopped: \(error.localizedDescription)")
    }
}

guard let pid = arg("--pid").flatMap(Int32.init) else { fail("--pid <terminal pid> is required") }
guard let outPath = arg("--out") else { fail("--out <file> is required") }
let seconds = arg("--seconds").flatMap(Double.init) ?? 120
let dx = arg("--dx").flatMap(Double.init) ?? 0
let dy = arg("--dy").flatMap(Double.init) ?? 0

let content: SCShareableContent
do {
    content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
} catch {
    fail("no screen recording permission? \(error.localizedDescription)")
}
// 这个进程在屏幕上最大的一个普通窗口。
guard
    let window = content.windows
        .filter({ $0.owningApplication?.processID == pid && $0.windowLayer == 0 })
        .max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height })
else { fail("no on-screen window for pid \(pid)") }

let source = CGRect(
    x: window.frame.width / 2 + dx - 2, y: window.frame.height / 2 + dy - 2, width: 4, height: 4)
guard CGRect(origin: .zero, size: window.frame.size).contains(source) else {
    fail("--dx \(dx) --dy \(dy) puts the sample outside the \(window.frame.size) window")
}

FileManager.default.createFile(atPath: outPath, contents: nil)
guard let out = FileHandle(forWritingAtPath: outPath) else { fail("cannot write \(outPath)") }
out.write(
    Data(
        "# capture pid=\(pid) window=\(Int(window.frame.width))x\(Int(window.frame.height)) dx=\(dx) dy=\(dy)\n"
            .utf8))

let config = SCStreamConfiguration()
config.sourceRect = source
// 输出 8×8 像素（Retina 上就是 4×4 点原样）。
config.width = 8
config.height = 8
config.minimumFrameInterval = .zero
config.showsCursor = false
config.pixelFormat = kCVPixelFormatType_32BGRA
config.queueDepth = 3

let recorder = Recorder(out: out)
let stream = SCStream(
    filter: SCContentFilter(desktopIndependentWindow: window), configuration: config,
    delegate: recorder)
do {
    try stream.addStreamOutput(
        recorder, type: .screen, sampleHandlerQueue: DispatchQueue(label: "capture"))
    // 显式用带回调的版本：顶层代码里 `try await stream.startCapture()` 会解析成回调为 nil 的同步调用，
    // 不等启动完、也拿不到错误。
    try await withCheckedThrowingContinuation { (done: CheckedContinuation<Void, Error>) in
        stream.startCapture { error in
            if let error { done.resume(throwing: error) } else { done.resume() }
        }
    }
} catch {
    fail("start: \(error.localizedDescription)")
}
try await Task.sleep(nanoseconds: UInt64(seconds * 1e9))
// 只记内容变了的帧（.complete），最后一帧不等于录到哪里：停的时刻另外记下，analyze 用它判断
// 哪些切换的整段都在录的范围里。和 displayTime、probe 的 T0 一样是 mach_absolute_time 的 tick。
let stopped = mach_absolute_time()
await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
    stream.stopCapture { _ in done.resume() }
}
out.write(Data("# frames=\(recorder.frames) stopped=\(stopped)\n".utf8))
try? out.close()
exit(0)
