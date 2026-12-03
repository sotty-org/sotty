// SHOW_DIALOG 的 JSON、NSAlert 的按钮规则、收起时的回报（sotty.h 的 sotty_dialog_s）。sheet 不真的挂
// 到屏幕上：窗口只建不显示，挂不上时当场回报的路径在这里测，挂上以后的交互写成手动步骤。

import AppKit
import XCTest

@testable import SottyShell

@MainActor
final class DialogTests: XCTestCase {
    static let confirm = Data(
        #"{"kind":"confirm","title":"Quit Sotty?","body":"A task is running.","confirm":"Quit","cancel":"Cancel"}"#
            .utf8)
    static let notice = Data(#"{"kind":"notice","title":"Config error","body":"Line 3."}"#.utf8)

    var window: NSWindow!
    var reports: [(UInt64, DialogPresenter.Outcome)] = []
    var presenter: DialogPresenter!

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 300, height: 200), styleMask: [.titled],
            backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        reports = []
        presenter = DialogPresenter(window: window) { [unowned self] id, outcome in
            reports.append((id, outcome))
        }
    }

    func testSpecs() throws {
        let confirm = try XCTUnwrap(DialogSpec(json: Self.confirm))
        XCTAssertEqual(confirm.kind, .confirm)
        XCTAssertEqual(confirm.confirm, "Quit")
        let notice = try XCTUnwrap(DialogSpec(json: Self.notice))
        XCTAssertEqual(notice.kind, .notice)
        XCTAssertEqual(notice.body, "Line 3.")

        for bad in [
            "", "{", #"{"kind":"prompt","title":"t","body":"b"}"#,
            #"{"kind":"confirm","title":"t","body":"b"}"#, #"{"kind":"notice","title":"t"}"#,
        ] {
            XCTAssertNil(DialogSpec(json: Data(bad.utf8)), bad)
        }
    }

    func testConfirmButtons() throws {
        let alert = DialogPresenter.alert(for: try XCTUnwrap(DialogSpec(json: Self.confirm)))
        XCTAssertEqual(alert.alertStyle, .warning)
        XCTAssertEqual(alert.messageText, "Quit Sotty?")
        XCTAssertEqual(alert.informativeText, "A task is running.")
        // 第一个按钮排在最右边。
        XCTAssertEqual(alert.buttons.map(\.title), ["Cancel", "Quit"])
        XCTAssertEqual(alert.buttons.map(\.keyEquivalent), ["\u{1b}", "\r"], "Esc cancels, Return confirms")
    }

    func testNoticeHasOnlyOK() throws {
        let alert = DialogPresenter.alert(for: try XCTUnwrap(DialogSpec(json: Self.notice)))
        XCTAssertEqual(alert.alertStyle, .warning)
        XCTAssertEqual(alert.buttons.map(\.title), ["OK"])
    }

    func testOutcomes() {
        typealias P = DialogPresenter
        XCTAssertEqual(P.outcome(kind: .confirm, response: .alertSecondButtonReturn), .confirmed)
        XCTAssertEqual(P.outcome(kind: .confirm, response: .alertFirstButtonReturn), .cancelled)
        XCTAssertEqual(P.outcome(kind: .confirm, response: .cancel), .cancelled)
        XCTAssertEqual(P.outcome(kind: .notice, response: .alertFirstButtonReturn), .ended)
        XCTAssertEqual(P.outcome(kind: .notice, response: .cancel), .ended)
    }

    /// 窗口不在屏幕上：挂不上，当场回报，确认框当作取消。
    func testAHiddenWindowReportsRightAway() {
        presenter.show(id: 7, json: Self.confirm)
        presenter.show(id: 8, json: Self.notice)
        XCTAssertNil(window.attachedSheet)
        XCTAssertEqual(reports.map(\.0), [7, 8])
        XCTAssertEqual(reports.map(\.1), [.cancelled, .ended])
    }

    func testMalformedJSONIsCancelled() {
        presenter.show(id: 3, json: Data("not json".utf8))
        XCTAssertEqual(reports.map(\.0), [3])
        XCTAssertEqual(reports.map(\.1), [.cancelled])
    }

    /// 挂着的是自己刚收起的 sheet 时等它离开，不当场答成取消（DISMISS 后紧接着来的确认）；
    /// 挂着别人的 sheet、或者窗口不在屏幕上时当场回报。
    func testPlacement() {
        typealias P = DialogPresenter
        let ours = NSWindow()
        let other = NSWindow()
        XCTAssertEqual(P.placement(onScreen: true, attached: nil, ours: ours), .attach)
        XCTAssertEqual(P.placement(onScreen: true, attached: nil, ours: nil), .attach)
        XCTAssertEqual(P.placement(onScreen: true, attached: ours, ours: ours), .wait)
        XCTAssertEqual(P.placement(onScreen: true, attached: other, ours: ours), .refuse)
        XCTAssertEqual(P.placement(onScreen: true, attached: other, ours: nil), .refuse)
        XCTAssertEqual(P.placement(onScreen: false, attached: nil, ours: nil), .refuse)
        XCTAssertEqual(P.placement(onScreen: false, attached: ours, ours: ours), .refuse)
    }

    func testDismissingNothingReportsNothing() {
        presenter.dismiss(id: 1)
        presenter.dismissAll()
        XCTAssertTrue(reports.isEmpty)
    }
}
