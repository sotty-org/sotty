import AppKit
import SwiftUI
import XCTest

@testable import SottyShell

@MainActor
final class SettingsPageCacheTests: XCTestCase {
    private var window: NSWindow!
    private var container: SettingsPageContainer!
    private var sidebar: NSTextField!

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 780, height: 580),
            styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let root = NSView(frame: NSRect(x: 0, y: 0, width: 780, height: 580))
        container = SettingsPageContainer(frame: NSRect(x: 190, y: 0, width: 590, height: 580))
        sidebar = NSTextField(frame: NSRect(x: 10, y: 10, width: 160, height: 28))
        root.addSubview(container)
        root.addSubview(sidebar)
        window.contentView = root
    }

    override func tearDown() async throws {
        XCTAssertFalse(window.isVisible)
        window.close()
        window = nil
        container = nil
        sidebar = nil
    }

    private func settle(until ready: () -> Bool) throws {
        let deadline = CACurrentMediaTime() + 2
        repeat {
            _ = CFRunLoopRunInMode(.defaultMode, 0.001, false)
            container.layoutSubtreeIfNeeded()
        } while !ready() && CACurrentMediaTime() < deadline
        XCTAssertTrue(ready(), "destination content did not update before the deadline")
        XCTAssertLessThanOrEqual(CACurrentMediaTime(), deadline)
        guard ready(), CACurrentMediaTime() <= deadline else { throw NSError(domain: "PageCacheTest", code: 1) }
    }

    func testRevisitingRetainsHostButRefreshesContentAndDetachesOldPage() throws {
        var field: NSTextField?
        container.selectPage("first", content: AnyView(Field(value: "before", created: { field = $0 })))
        try settle { field?.stringValue == "before" }
        let first = try XCTUnwrap(container.subviews.first)
        let original = try XCTUnwrap(field)
        container.selectPage("second", content: AnyView(Text("second")))
        XCTAssertNil(first.superview)
        XCTAssertEqual(container.subviews.count, 1)
        let second = try XCTUnwrap(container.subviews.first)
        container.selectPage("first", content: AnyView(Field(value: "after", created: { field = $0 })))
        try settle { field?.stringValue == "after" }
        XCTAssertTrue(container.subviews.first === first)
        XCTAssertTrue(field === original)
        XCTAssertNil(second.superview)
        XCTAssertEqual(container.subviews.count, 1)
    }

    func testSwitchEndsOldPageFieldEditingButKeepsSidebarEditing() throws {
        var field: NSTextField?
        container.selectPage("first", content: AnyView(Field(value: "page", created: { field = $0 })))
        try settle { field?.window != nil }
        let oldField = try XCTUnwrap(field)
        XCTAssertTrue(window.makeFirstResponder(oldField))
        XCTAssertNotNil(oldField.currentEditor(), "exercise the shared AppKit field editor")
        container.selectPage("second", content: AnyView(Text("second")))
        XCTAssertNil(oldField.currentEditor())
        XCTAssertTrue(window.makeFirstResponder(sidebar))
        let editor = try XCTUnwrap(sidebar.currentEditor())
        container.selectPage("first", content: AnyView(Field(value: "updated", created: { field = $0 })))
        XCTAssertTrue(sidebar.currentEditor() === editor)
        XCTAssertTrue(window.firstResponder === editor)
    }

    func testResigningOldPageCanSynchronouslyRequestAnotherPage() throws {
        var responder: Responder?
        container.selectPage("first", content: AnyView(ResponderContent(created: { responder = $0 })))
        try settle { responder?.window != nil }
        let old = try XCTUnwrap(responder)
        XCTAssertTrue(window.makeFirstResponder(old))
        var resigned = 0
        old.onResign = { [unowned self] in
            resigned += 1
            container.selectPage("latest", content: AnyView(Text("latest")))
        }
        container.selectPage("second", content: AnyView(Text("second")))
        XCTAssertEqual(resigned, 1)
        let latest = try XCTUnwrap(container.subviews.first)
        container.selectPage("latest", content: AnyView(Text("refreshed")))
        XCTAssertTrue(container.subviews.first === latest)
        XCTAssertFalse(window.firstResponder === old)
        XCTAssertEqual(container.subviews.count, 1)
    }

    private struct Field: NSViewRepresentable {
        var value: String
        var created: (NSTextField) -> Void
        func makeNSView(context: Context) -> NSTextField {
            let field = NSTextField()
            created(field)
            return field
        }
        func updateNSView(_ view: NSTextField, context: Context) { view.stringValue = value }
    }

    final class Responder: NSView {
        var onResign: () -> Void = {}
        override var acceptsFirstResponder: Bool { true }
        override func resignFirstResponder() -> Bool { onResign(); return true }
    }
    private struct ResponderContent: NSViewRepresentable {
        var created: (Responder) -> Void
        func makeNSView(context: Context) -> Responder { let view = Responder(); created(view); return view }
        func updateNSView(_ view: Responder, context: Context) {}
    }
}
