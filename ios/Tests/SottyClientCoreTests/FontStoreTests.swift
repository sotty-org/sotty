import XCTest
import CryptoKit
@testable import SottyClientCore

/// Serves a file in chunks; responses are delivered when the test says so.
@MainActor private final class FakeSource: FontChunkSource {
    var file: Data
    var chunk = 1000
    var requests: [UInt64] = []
    var pending: [(UInt64, (Result<FontChunk, FontFetchError>) -> Void)] = []
    var failures: [FontFetchError] = []
    init(_ file: Data) { self.file = file }
    func fetchFontChunk(font: String, offset: UInt64, completion: @escaping (Result<FontChunk, FontFetchError>) -> Void) {
        requests.append(offset); pending.append((offset, completion))
    }
    /// Answers the oldest request; returns false when nothing was pending.
    @discardableResult func respond(font: String? = nil, offset override: UInt64? = nil) -> Bool {
        guard !pending.isEmpty else { return false }
        let (offset, completion) = pending.removeFirst()
        if !failures.isEmpty { completion(.failure(failures.removeFirst())); return true }
        let start = Int(override ?? offset), end = min(file.count, start + chunk)
        completion(.success(FontChunk(font: font ?? sha(file), offset: UInt64(start), total: UInt64(file.count), data: file.subdata(in: start..<end))))
        return true
    }
    func drain() { while respond() {} }
}

private func sha(_ data: Data) -> String { SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined() }
private func info(_ data: Data, font: String? = nil, roles: [String] = ["symbols"], style: String = "Regular") -> HostFont {
    HostFont(font: font ?? sha(data), family: "Test", style: style, roles: roles, bytes: UInt64(data.count), format: "ttf")
}

/// Waits until no font is being verified in the background.
@MainActor private func settle(_ store: FontStore) async {
    for _ in 0..<1000 {
        if !store.statuses.values.contains(.verifying) { return }
        try? await Task.sleep(for: .milliseconds(2))
    }
    XCTFail("verification did not finish")
}

@MainActor final class FontStoreTests: XCTestCase {
    private var directory: URL!
    private let file = Data((0..<2500).map { UInt8(truncatingIfNeeded: $0 &* 7) })
    override func setUp() async throws {
        directory = FileManager.default.temporaryDirectory.appendingPathComponent("sotty-font-tests-\(UUID().uuidString)")
    }
    override func tearDown() async throws { try? FileManager.default.removeItem(at: directory) }
    private var partExists: Bool { FileManager.default.fileExists(atPath: directory.appendingPathComponent("\(sha(file)).part").path) }

    func testDownloadsChunkByChunkVerifiesAndPersists() async throws {
        let store = FontStore(directory: directory), source = FakeSource(file)
        store.download(info(file), from: source)
        XCTAssertEqual(source.requests, [0], "one request at a time")
        source.respond()
        XCTAssertEqual(store.status(of: sha(file)), .downloading(received: 1000, total: 2500))
        source.drain(); await settle(store)
        XCTAssertEqual(source.requests, [0, 1000, 2000])
        XCTAssertEqual(store.status(of: sha(file)), .cached)
        XCTAssertEqual(try Data(contentsOf: FontStore.fileURL(for: info(file), in: directory)), file)
        XCTAssertFalse(partExists)
        let reopened = FontStore(directory: directory)
        XCTAssertTrue(reopened.isCached(sha(file)), "the cache index survives a restart")
        store.download(info(file), from: source)
        XCTAssertEqual(source.requests.count, 3, "a cached font is not downloaded again")
        reopened.delete(sha(file))
        XCTAssertFalse(FontStore(directory: directory).isCached(sha(file)))
    }

    func testChecksumMismatchDiscardsTheFile() async {
        let store = FontStore(directory: directory), source = FakeSource(file)
        let wrong = String(repeating: "e", count: 64)
        store.download(info(file, font: wrong), from: source)
        while source.respond(font: wrong) {}
        await settle(store)
        guard case .failed = store.status(of: wrong) else { return XCTFail("\(store.status(of: wrong))") }
        XCTAssertFalse(store.isCached(wrong))
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: directory.path).filter { $0.hasPrefix("eeee") }, [])
    }

    func testUnreadableFileIsNotReportedAsAMismatch() async {
        let store = FontStore(directory: directory), source = FakeSource(file)
        store.hasher = { _ in nil }
        store.download(info(file), from: source)
        source.drain(); await settle(store)
        XCTAssertEqual(store.status(of: sha(file)), .failed("The downloaded font could not be read and was discarded. Try again."))
        XCTAssertFalse(store.isCached(sha(file)))
        XCTAssertFalse(partExists)
    }

    func testCancelDeletesThePartialFileAndIgnoresTheLateChunk() async {
        let store = FontStore(directory: directory), source = FakeSource(file)
        store.download(info(file), from: source)
        source.respond()
        store.cancel(sha(file))
        XCTAssertEqual(store.status(of: sha(file)), .notDownloaded)
        XCTAssertFalse(partExists)
        source.drain()
        XCTAssertEqual(source.requests, [0, 1000], "nothing is requested after the canceled chunk arrives")
        XCTAssertEqual(store.status(of: sha(file)), .notDownloaded)
    }

    func testDisconnectPausesAndTheNextDownloadResumes() async {
        let store = FontStore(directory: directory), source = FakeSource(file)
        store.download(info(file), from: source)
        source.respond()
        source.failures = [.disconnected]; source.respond()
        XCTAssertEqual(store.status(of: sha(file)), .paused(received: 1000, total: 2500))
        XCTAssertTrue(partExists)
        let next = FakeSource(file)
        FontStore(directory: directory).download(info(file), from: next)
        XCTAssertEqual(next.requests, [1000], "the partial file is resumed")
        store.download(info(file), from: next); next.drain(); await settle(store)
        XCTAssertEqual(store.status(of: sha(file)), .cached)
    }

    func testCompletePartialFileFinishesWithAnEmptyLastChunk() async {
        let store = FontStore(directory: directory), source = FakeSource(file)
        source.chunk = 2500
        store.download(info(file), from: source)
        source.failures = [.disconnected]; source.respond()
        // Simulate a full partial file left by an interrupted verification.
        FileManager.default.createFile(atPath: directory.appendingPathComponent("\(sha(file)).part").path, contents: file)
        store.download(info(file), from: source)
        XCTAssertEqual(source.requests.last, 2500)
        source.respond(); await settle(store)
        XCTAssertEqual(store.status(of: sha(file)), .cached)
    }

    func testHostErrorCodes() async {
        let store = FontStore(directory: directory)
        store.retryDelay = .zero
        let busy = FakeSource(file)
        busy.failures = [.host("busy")]
        store.download(info(file), from: busy)
        busy.respond()
        let retried = expectation(description: "busy is retried")
        Task { @MainActor in
            while busy.requests.count < 2 { await Task.yield() }
            retried.fulfill()
        }
        await fulfillment(of: [retried], timeout: 2)
        XCTAssertEqual(busy.requests, [0, 0])
        busy.drain(); await settle(store)
        XCTAssertEqual(store.status(of: sha(file)), .cached)

        let other = Data(file.reversed())
        let gone = FakeSource(other); gone.failures = [.host("unknown_font")]
        store.download(info(other), from: gone); gone.respond()
        XCTAssertEqual(store.status(of: sha(other)), .failed("Your Mac no longer offers this font."))
        let changed = FakeSource(other); changed.respond()
        changed.failures = [.host("font_changed")]
        store.download(info(other), from: changed); changed.respond()
        XCTAssertEqual(store.status(of: sha(other)), .failed("The font changed on your Mac. Try again."))

        let offset = FakeSource(other); offset.failures = [.host("bad_offset")]
        store.download(info(other), from: offset); offset.respond()
        XCTAssertEqual(offset.requests, [0, 0], "bad_offset restarts from zero once")
        offset.drain(); await settle(store)
        XCTAssertEqual(store.status(of: sha(other)), .cached)
    }

    func testInvalidChunkIsRejected() async {
        let store = FontStore(directory: directory), source = FakeSource(file)
        store.download(info(file), from: source)
        source.respond(offset: 500)
        guard case .failed = store.status(of: sha(file)) else { return XCTFail() }
        XCTAssertFalse(partExists)
    }

    func testDownloadsRunOneAtATime() async {
        let store = FontStore(directory: directory), a = FakeSource(file), other = Data(file.reversed()), b = FakeSource(other)
        store.download(info(file), from: a); store.download(info(other), from: b)
        XCTAssertEqual(store.status(of: sha(other)), .queued)
        XCTAssertTrue(b.requests.isEmpty)
        a.drain(); await settle(store)
        XCTAssertEqual(b.requests, [0])
        b.drain(); await settle(store)
        XCTAssertEqual(store.status(of: sha(other)), .cached)
    }

    func testPicksTheMainStyleAndTheIconFont() async {
        let medium = HostFont(font: String(repeating: "1", count: 64), family: "Maple Mono NF CN", style: "Medium", roles: ["primary", "symbols"], bytes: 20_553_556, format: "ttf")
        let bold = HostFont(font: String(repeating: "2", count: 64), family: "Maple Mono NF CN", style: "Bold", roles: ["primary"], bytes: 20_000_000, format: "ttf")
        let italic = HostFont(font: String(repeating: "3", count: 64), family: "Maple Mono NF CN", style: "Medium Italic", roles: ["primary"], bytes: 20_000_000, format: "ttf")
        XCTAssertEqual(FontStore.primaryFont(in: [bold, italic, medium])?.style, "Medium")
        XCTAssertEqual(FontStore.symbolsFont(in: [bold, italic, medium])?.style, "Medium")
        let regular = HostFont(font: String(repeating: "4", count: 64), family: "Menlo", style: "Regular", roles: ["primary"], bytes: 1, format: "ttc")
        let nerd = HostFont(font: String(repeating: "5", count: 64), family: "Symbols Nerd Font", style: "Regular", roles: ["symbols"], bytes: 1, format: "ttf")
        XCTAssertEqual(FontStore.primaryFont(in: [bold, regular, nerd])?.family, "Menlo", "without a combined entry the plain style wins")
        XCTAssertEqual(FontStore.symbolsFont(in: [bold, regular, nerd])?.family, "Symbols Nerd Font")
    }

    func testCachedCollectionLoadsWithoutRegistering() async throws {
        let data = try Data(contentsOf: URL(fileURLWithPath: "/System/Library/Fonts/Menlo.ttc"))
        let font = HostFont(font: sha(data), family: "Menlo", style: "Bold", roles: ["primary"], bytes: UInt64(data.count), format: "ttc")
        let store = FontStore(directory: directory), source = FakeSource(data)
        source.chunk = 64 * 1024
        store.download(font, from: source); source.drain(); await settle(store)
        let descriptor = try XCTUnwrap(store.descriptor(for: font.font))
        XCTAssertEqual(CTFontDescriptorCopyAttribute(descriptor, kCTFontStyleNameAttribute) as? String, "Bold", "the matching face of the collection")
    }

    func testOversizedPartialFileStartsOver() async {
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        FileManager.default.createFile(atPath: directory.appendingPathComponent("\(sha(file)).part").path, contents: Data(count: file.count + 100))
        let store = FontStore(directory: directory), source = FakeSource(file)
        store.download(info(file), from: source)
        XCTAssertEqual(source.requests, [0], "a partial file longer than the font is not resumed")
        source.drain(); await settle(store)
        XCTAssertEqual(store.status(of: sha(file)), .cached)
    }

    func testStalePartialFilesAreRemovedAtLaunch() async throws {
        let fm = FileManager.default
        try fm.createDirectory(at: directory, withIntermediateDirectories: true)
        let old = directory.appendingPathComponent(String(repeating: "a", count: 64) + ".part")
        let fresh = directory.appendingPathComponent(String(repeating: "b", count: 64) + ".part")
        fm.createFile(atPath: old.path, contents: Data(count: 10)); fm.createFile(atPath: fresh.path, contents: Data(count: 10))
        let now = Date()
        try fm.setAttributes([.modificationDate: now.addingTimeInterval(-8 * 24 * 3600)], ofItemAtPath: old.path)
        try fm.setAttributes([.modificationDate: now.addingTimeInterval(-6 * 24 * 3600)], ofItemAtPath: fresh.path)
        _ = FontStore(directory: directory, now: now)
        XCTAssertFalse(fm.fileExists(atPath: old.path), "older than seven days")
        XCTAssertTrue(fm.fileExists(atPath: fresh.path), "kept for resuming")
        // A partial of a font that is already cached is a leftover.
        let store = FontStore(directory: directory), source = FakeSource(file)
        store.download(info(file), from: source); source.drain(); await settle(store)
        fm.createFile(atPath: directory.appendingPathComponent("\(sha(file)).part").path, contents: Data(count: 10))
        _ = FontStore(directory: directory, now: now)
        XCTAssertFalse(partExists)
    }

    func testChecksumIsComputedOffTheMainThread() async {
        let store = FontStore(directory: directory), source = FakeSource(file)
        let onMain = Locked<Bool?>(nil)
        store.hasher = { url in onMain.set(Thread.isMainThread); return FontDownloadSession.sha256(of: url) }
        store.download(info(file), from: source)
        source.drain()
        XCTAssertEqual(store.status(of: sha(file)), .verifying, "the main actor does not wait for the hash")
        await settle(store)
        XCTAssertEqual(onMain.get(), false)
        XCTAssertEqual(store.status(of: sha(file)), .cached)
    }

    func testCancelDuringVerificationDropsTheResult() async {
        let store = FontStore(directory: directory), source = FakeSource(file)
        let other = Data((0..<1800).map { UInt8(truncatingIfNeeded: $0 &* 13) }), otherSource = FakeSource(other)
        // The hash is done before the cancel lands; only the install comes late.
        let gate = DispatchSemaphore(value: 0), returned = Locked(false)
        store.hasher = { url in
            let digest = FontDownloadSession.sha256(of: url)
            // A timeout, so hashing on the main actor fails the test instead of hanging it.
            _ = gate.wait(timeout: .now() + 2)
            returned.set(true)
            return digest
        }
        store.download(info(file), from: source); source.drain()
        store.cancel(sha(file))
        store.download(info(other), from: otherSource)
        otherSource.respond()
        gate.signal()
        for _ in 0..<500 where !returned.get() { try? await Task.sleep(for: .milliseconds(2)) }
        try? await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(store.status(of: sha(file)), .notDownloaded)
        XCTAssertFalse(store.isCached(sha(file)))
        XCTAssertEqual(store.status(of: sha(other)), .downloading(received: 1000, total: 1800), "the late result leaves the next download alone")
        gate.signal()  // for the second font's hash
        otherSource.drain(); await settle(store)
        XCTAssertEqual(store.status(of: sha(other)), .cached)
    }
}

final class Locked<T>: @unchecked Sendable {
    private var value: T
    private let lock = NSLock()
    init(_ value: T) { self.value = value }
    func set(_ new: T) { lock.lock(); value = new; lock.unlock() }
    func get() -> T { lock.lock(); defer { lock.unlock() }; return value }
}
