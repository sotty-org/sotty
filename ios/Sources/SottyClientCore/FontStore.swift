import Foundation
import CoreText
import CryptoKit
import Observation

public enum FontDownloadError: Error, Equatable {
    /// A chunk did not continue the file as requested.
    case invalidChunk
    case checksumMismatch
    /// The finished file could not be read back to compute its checksum.
    case unreadable
    case io
}

/// Writes one font download to `<sha>.part`, chunk by chunk, and verifies the whole file at the end.
/// Not tied to an actor so the command-line probe can drive it from the transport queue.
public final class FontDownloadSession {
    public let info: HostFont
    public private(set) var nextOffset: UInt64
    private let partURL: URL
    private let finalURL: URL
    private var handle: FileHandle?

    /// Resumes from an existing partial file when `resume` is true and it is not longer than the font.
    public init(info: HostFont, directory: URL, resume: Bool) throws {
        self.info = info
        partURL = directory.appendingPathComponent("\(info.font).part")
        finalURL = FontStore.fileURL(for: info, in: directory)
        let fm = FileManager.default
        do {
            try fm.createDirectory(at: directory, withIntermediateDirectories: true)
            let existing = (try? fm.attributesOfItem(atPath: partURL.path)[.size] as? UInt64) ?? nil
            if !resume || existing.map({ $0 > info.bytes }) ?? true {
                try? fm.removeItem(at: partURL)
                guard fm.createFile(atPath: partURL.path, contents: nil) else { throw FontDownloadError.io }
            }
            let handle = try FileHandle(forWritingTo: partURL)
            nextOffset = try handle.seekToEnd()
            self.handle = handle
        } catch { throw FontDownloadError.io }
    }

    /// Appends a chunk. Returns true when the file is complete.
    public func accept(_ chunk: FontChunk) throws -> Bool {
        guard chunk.font == info.font, chunk.offset == nextOffset, chunk.total == info.bytes,
              !chunk.data.isEmpty || chunk.offset == chunk.total, chunk.offset + UInt64(chunk.data.count) <= chunk.total else {
            throw FontDownloadError.invalidChunk
        }
        do { try handle?.write(contentsOf: chunk.data) } catch { throw FontDownloadError.io }
        nextOffset += UInt64(chunk.data.count)
        return nextOffset == info.bytes
    }

    /// Checks the SHA-256 of the whole file and moves it into the cache; a mismatch deletes it.
    /// Hashes on the calling thread; the app uses `close()`, hashes `partFile` in the background,
    /// then calls `install(digest:)`.
    public func finish() throws -> URL {
        close()
        return try install(digest: Self.sha256(of: partURL))
    }

    public var partFile: URL { partURL }
    public func close() { try? handle?.close(); handle = nil }

    /// Moves the verified file into the cache, or deletes it when the digest does not match.
    /// A nil digest means the file could not be read.
    public func install(digest: String?) throws -> URL {
        close()
        guard let digest else { discard(); throw FontDownloadError.unreadable }
        guard digest == info.font else { discard(); throw FontDownloadError.checksumMismatch }
        let fm = FileManager.default
        do {
            try? fm.removeItem(at: finalURL)
            try fm.moveItem(at: partURL, to: finalURL)
        } catch { discard(); throw FontDownloadError.io }
        return finalURL
    }

    /// Stops writing and keeps the partial file for a later resume.
    public func suspend() { try? handle?.close(); handle = nil }

    public func discard() {
        try? handle?.close(); handle = nil
        try? FileManager.default.removeItem(at: partURL)
    }

    public static func sha256(of url: URL) -> String? {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return nil }
        defer { try? handle.close() }
        var hasher = SHA256()
        while true {
            let data: Data?
            do { data = try handle.read(upToCount: 1 << 20) } catch { return nil }
            // End of file is nil or empty data depending on the OS version.
            guard let data, !data.isEmpty else { break }
            hasher.update(data: data)
        }
        return hasher.finalize().map { String(format: "%02x", $0) }.joined()
    }
}

public enum FontMode: String, CaseIterable, Identifiable {
    case off, iconsOnly, matchMac
    public var id: String { rawValue }
}

/// Fonts downloaded from Macs, cached by SHA-256 under Application Support/Fonts.
/// One download runs at a time, one chunk request at a time; others wait in a queue.
@MainActor @Observable public final class FontStore {
    public enum Status: Equatable {
        case notDownloaded
        case queued
        case downloading(received: UInt64, total: UInt64)
        /// All bytes arrived; the SHA-256 is being computed off the main thread.
        case verifying
        /// The connection closed; the partial file is kept and the next download resumes from it.
        case paused(received: UInt64, total: UInt64)
        case failed(String)
        case cached
    }
    public let directory: URL
    public private(set) var cached: [HostFont] = []
    public private(set) var statuses: [String: Status] = [:]
    @ObservationIgnored private var queue: [(HostFont, FontChunkSource)] = []
    @ObservationIgnored private var active: (session: FontDownloadSession, source: FontChunkSource, generation: UInt64)?
    @ObservationIgnored private var generation: UInt64 = 0
    @ObservationIgnored private var retries = 0
    @ObservationIgnored private var restartedFromZero = false
    @ObservationIgnored public var retryDelay: Duration = .milliseconds(500)
    /// Computes a file's SHA-256. Runs on a background task, never on the main actor.
    @ObservationIgnored public var hasher: @Sendable (URL) -> String? = { FontDownloadSession.sha256(of: $0) }
    /// Partial files of fonts that are not cached are deleted after this long without progress.
    public static let partialLifetime: TimeInterval = 7 * 24 * 3600

    public init(directory: URL = FontStore.defaultDirectory(), now: Date = Date()) {
        self.directory = directory
        // A cache that can be downloaded again does not belong in device backups.
        var url = directory
        try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        var values = URLResourceValues(); values.isExcludedFromBackup = true
        try? url.setResourceValues(values)
        let index = (try? Data(contentsOf: indexURL)).flatMap { try? JSONDecoder().decode([HostFont].self, from: $0) } ?? []
        cached = index.filter { FileManager.default.fileExists(atPath: Self.fileURL(for: $0, in: directory).path) }
        for info in cached { statuses[info.font] = .cached }
        removeStalePartials(now: now)
    }

    /// A partial download stays for resuming, but not forever: a Mac may stop offering the font,
    /// and a partial file can be up to 64 MiB. Leftovers of fonts that are already cached go at once.
    private func removeStalePartials(now: Date) {
        let fm = FileManager.default
        guard let names = try? fm.contentsOfDirectory(atPath: directory.path) else { return }
        for name in names where name.hasSuffix(".part") {
            let url = directory.appendingPathComponent(name)
            let font = String(name.dropLast(".part".count))
            let modified = (try? fm.attributesOfItem(atPath: url.path)[.modificationDate] as? Date) ?? nil
            if isCached(font) || modified.map({ now.timeIntervalSince($0) > Self.partialLifetime }) ?? true {
                try? fm.removeItem(at: url)
            }
        }
    }

    public nonisolated static func defaultDirectory() -> URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first ?? FileManager.default.temporaryDirectory
        return base.appendingPathComponent("Fonts", isDirectory: true)
    }
    nonisolated static func fileURL(for info: HostFont, in directory: URL) -> URL {
        directory.appendingPathComponent("\(info.font).\(info.format)")
    }
    private var indexURL: URL { directory.appendingPathComponent("index.json") }

    public func status(of font: String) -> Status { statuses[font] ?? .notDownloaded }
    public func isCached(_ font: String) -> Bool { cached.contains { $0.font == font } }

    /// The font to show icons with: the first one offering symbols.
    public nonisolated static func symbolsFont(in fonts: [HostFont]) -> HostFont? {
        fonts.first { $0.roles.contains(.symbols) }
    }
    /// The terminal's main style. The host marks the main font that also carries the icons with both
    /// roles; other styles (bold, italic) are listed as primary only and are not needed.
    public nonisolated static func primaryFont(in fonts: [HostFont]) -> HostFont? {
        let primary = fonts.filter { $0.roles.contains(.primary) }
        return primary.first { $0.roles.contains(.symbols) }
            ?? primary.first { !$0.style.localizedCaseInsensitiveContains("bold") && !$0.style.localizedCaseInsensitiveContains("italic") }
            ?? primary.first
    }

    public func download(_ info: HostFont, from source: FontChunkSource) {
        guard info.isValid, !isCached(info.font), active?.session.info.font != info.font, !queue.contains(where: { $0.0.font == info.font }) else { return }
        queue.append((info, source)); statuses[info.font] = .queued
        startNext()
    }

    /// Stops a download and deletes its partial file.
    public func cancel(_ font: String) {
        queue.removeAll { $0.0.font == font }
        if let active, active.session.info.font == font {
            active.session.discard(); self.active = nil; generation += 1
        }
        if !isCached(font) { statuses[font] = .notDownloaded }
        startNext()
    }

    public func delete(_ font: String) {
        cancel(font)
        if let info = cached.first(where: { $0.font == font }) { try? FileManager.default.removeItem(at: Self.fileURL(for: info, in: directory)) }
        try? FileManager.default.removeItem(at: directory.appendingPathComponent("\(font).part"))
        cached.removeAll { $0.font == font }
        statuses[font] = .notDownloaded
        saveIndex()
    }

    /// Loads a cached font without registering it with the system. A collection (ttc) is searched
    /// for the matching family and style.
    public func descriptor(for font: String) -> CTFontDescriptor? {
        guard let info = cached.first(where: { $0.font == font }),
              let data = try? Data(contentsOf: Self.fileURL(for: info, in: directory), options: .alwaysMapped),
              let descriptors = CTFontManagerCreateFontDescriptorsFromData(data as CFData) as? [CTFontDescriptor], !descriptors.isEmpty else { return nil }
        func attribute(_ d: CTFontDescriptor, _ key: CFString) -> String? { CTFontDescriptorCopyAttribute(d, key) as? String }
        return descriptors.first { attribute($0, kCTFontFamilyNameAttribute) == info.family && attribute($0, kCTFontStyleNameAttribute) == info.style }
            ?? descriptors.first { attribute($0, kCTFontFamilyNameAttribute) == info.family }
            ?? descriptors[0]
    }

    private func startNext() {
        guard active == nil, !queue.isEmpty else { return }
        let (info, source) = queue.removeFirst()
        retries = 0; restartedFromZero = false
        do {
            let session = try FontDownloadSession(info: info, directory: directory, resume: true)
            generation += 1
            active = (session, source, generation)
            requestNext()
        } catch {
            statuses[info.font] = .failed("The font could not be saved on this device.")
            startNext()
        }
    }

    private func requestNext() {
        guard let active else { return }
        let session = active.session, generation = active.generation
        statuses[session.info.font] = .downloading(received: session.nextOffset, total: session.info.bytes)
        active.source.fetchFontChunk(font: session.info.font, offset: session.nextOffset) { [weak self] result in
            guard let self, let current = self.active, current.generation == generation else { return }
            self.handle(result, session: session)
        }
    }

    private func handle(_ result: Result<FontChunk, FontFetchError>, session: FontDownloadSession) {
        let font = session.info.font
        switch result {
        case .success(let chunk):
            retries = 0
            do {
                guard try session.accept(chunk) else { requestNext(); return }
                verify(session)
            } catch FontDownloadError.checksumMismatch {
                end(failure: "The downloaded font did not match and was discarded. Try again.")
            } catch FontDownloadError.io {
                session.discard(); end(failure: "The font could not be saved on this device.")
            } catch {
                session.discard(); end(failure: "Your Mac sent an invalid font chunk. Try again.")
            }
        case .failure(.disconnected), .failure(.host("superseded")):
            session.suspend()
            statuses[font] = .paused(received: session.nextOffset, total: session.info.bytes)
            active = nil; startNext()
        case .failure(.host("busy")) where retries < 3:
            retries += 1
            let generation = active?.generation
            Task { @MainActor [weak self] in
                guard let self else { return }
                try? await Task.sleep(for: self.retryDelay)
                if self.active?.generation == generation { self.requestNext() }
            }
        case .failure(.host("bad_offset")) where !restartedFromZero:
            // The partial file does not fit the host's file; start over once.
            restartedFromZero = true
            session.discard()
            guard let source = active?.source, let fresh = try? FontDownloadSession(info: session.info, directory: directory, resume: false) else {
                end(failure: "The font could not be saved on this device."); return
            }
            generation += 1
            active = (fresh, source, generation)
            requestNext()
        case .failure(.host("unknown_font")):
            session.discard(); end(failure: "Your Mac no longer offers this font.")
        case .failure(.host("font_changed")):
            session.discard(); end(failure: "The font changed on your Mac. Try again.")
        case .failure:
            session.discard(); end(failure: "Your Mac could not send the font. Try again.")
        }
    }

    /// Hashes up to 64 MiB in the background, then installs the file on the main actor.
    private func verify(_ session: FontDownloadSession) {
        guard let generation = active?.generation else { return }
        session.close()
        statuses[session.info.font] = .verifying
        let url = session.partFile, hasher = self.hasher
        Task.detached(priority: .utility) {
            let digest = hasher(url)
            await MainActor.run { [weak self] in self?.install(session, digest: digest, generation: generation) }
        }
    }

    private func install(_ session: FontDownloadSession, digest: String?, generation: UInt64) {
        // A cancel during hashing already deleted the file and moved on.
        guard active?.generation == generation else { return }
        let font = session.info.font
        do {
            _ = try session.install(digest: digest)
            cached.removeAll { $0.font == font }; cached.append(session.info)
            statuses[font] = .cached
            saveIndex()
            end()
        } catch FontDownloadError.checksumMismatch {
            end(failure: "The downloaded font did not match and was discarded. Try again.")
        } catch FontDownloadError.unreadable {
            end(failure: "The downloaded font could not be read and was discarded. Try again.")
        } catch {
            end(failure: "The font could not be saved on this device.")
        }
    }

    private func end(failure: String? = nil) {
        if let failure, let font = active?.session.info.font { statuses[font] = .failed(failure) }
        active = nil
        startNext()
    }

    private func saveIndex() {
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        if let data = try? JSONEncoder().encode(cached) { try? data.write(to: indexURL, options: .atomic) }
    }
}
