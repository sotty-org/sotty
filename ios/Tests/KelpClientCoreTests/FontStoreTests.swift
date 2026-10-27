import XCTest
import CryptoKit
@testable import KelpClientCore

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

@MainActor final class FontStoreTests: XCTestCase {
    private var directory: URL!
    private let file = Data((0..<2500).map { UInt8(truncatingIfNeeded: $0 &* 7) })
    override func setUp() async throws {
        directory = FileManager.default.temporaryDirectory.appendingPathComponent("kelp-font-tests-\(UUID().uuidString)")
    }
    override func tearDown() async throws { try? FileManager.default.removeItem(at: directory) }
    private var partExists: Bool { FileManager.default.fileExists(atPath: directory.appendingPathComponent("\(sha(file)).part").path) }

    func testDownloadsChunkByChunkVerifiesAndPersists() throws {
        let store = FontStore(directory: directory), source = FakeSource(file)
        store.download(info(file), from: source)
        XCTAssertEqual(source.requests, [0], "one request at a time")
        source.respond()
        XCTAssertEqual(store.status(of: sha(file)), .downloading(received: 1000, total: 2500))
        source.drain()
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

    func testChecksumMismatchDiscardsTheFile() {
        let store = FontStore(directory: directory), source = FakeSource(file)
        let wrong = String(repeating: "e", count: 64)
        store.download(info(file, font: wrong), from: source)
        while source.respond(font: wrong) {}
        guard case .failed = store.status(of: wrong) else { return XCTFail("\(store.status(of: wrong))") }
        XCTAssertFalse(store.isCached(wrong))
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: directory.path).filter { $0.hasPrefix("eeee") }, [])
    }

    func testCancelDeletesThePartialFileAndIgnoresTheLateChunk() {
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

    func testDisconnectPausesAndTheNextDownloadResumes() {
        let store = FontStore(directory: directory), source = FakeSource(file)
        store.download(info(file), from: source)
        source.respond()
        source.failures = [.disconnected]; source.respond()
        XCTAssertEqual(store.status(of: sha(file)), .paused(received: 1000, total: 2500))
        XCTAssertTrue(partExists)
        let next = FakeSource(file)
        FontStore(directory: directory).download(info(file), from: next)
        XCTAssertEqual(next.requests, [1000], "the partial file is resumed")
        store.download(info(file), from: next); next.drain()
        XCTAssertEqual(store.status(of: sha(file)), .cached)
    }

    func testCompletePartialFileFinishesWithAnEmptyLastChunk() {
        let store = FontStore(directory: directory), source = FakeSource(file)
        source.chunk = 2500
        store.download(info(file), from: source)
        source.failures = [.disconnected]; source.respond()
        // Simulate a full partial file left by an interrupted verification.
        FileManager.default.createFile(atPath: directory.appendingPathComponent("\(sha(file)).part").path, contents: file)
        store.download(info(file), from: source)
        XCTAssertEqual(source.requests.last, 2500)
        source.respond()
        XCTAssertEqual(store.status(of: sha(file)), .cached)
    }

    func testHostErrorCodes() {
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
        wait(for: [retried], timeout: 2)
        XCTAssertEqual(busy.requests, [0, 0])
        busy.drain()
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
        offset.drain()
        XCTAssertEqual(store.status(of: sha(other)), .cached)
    }

    func testInvalidChunkIsRejected() {
        let store = FontStore(directory: directory), source = FakeSource(file)
        store.download(info(file), from: source)
        source.respond(offset: 500)
        guard case .failed = store.status(of: sha(file)) else { return XCTFail() }
        XCTAssertFalse(partExists)
    }

    func testDownloadsRunOneAtATime() {
        let store = FontStore(directory: directory), a = FakeSource(file), other = Data(file.reversed()), b = FakeSource(other)
        store.download(info(file), from: a); store.download(info(other), from: b)
        XCTAssertEqual(store.status(of: sha(other)), .queued)
        XCTAssertTrue(b.requests.isEmpty)
        a.drain()
        XCTAssertEqual(b.requests, [0])
        b.drain()
        XCTAssertEqual(store.status(of: sha(other)), .cached)
    }

    func testPicksTheMainStyleAndTheIconFont() {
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

    func testCachedCollectionLoadsWithoutRegistering() throws {
        let data = try Data(contentsOf: URL(fileURLWithPath: "/System/Library/Fonts/Menlo.ttc"))
        let font = HostFont(font: sha(data), family: "Menlo", style: "Bold", roles: ["primary"], bytes: UInt64(data.count), format: "ttc")
        let store = FontStore(directory: directory), source = FakeSource(data)
        source.chunk = 64 * 1024
        store.download(font, from: source); source.drain()
        let descriptor = try XCTUnwrap(store.descriptor(for: font.font))
        XCTAssertEqual(CTFontDescriptorCopyAttribute(descriptor, kCTFontStyleNameAttribute) as? String, "Bold", "the matching face of the collection")
    }
}
