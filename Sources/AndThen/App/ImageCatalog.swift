import CoreGraphics
import Foundation
import Observation

extension CaptureEditRevision {
    func checkRevision(in store: LibraryStore) throws {
        guard let current = try store.item(id: id, withEvents: false), current.kind == .capture,
            CaptureEditRevision(current) == self else { throw InputFailure.deleted }
    }
}

enum ImageProtection {
    static func merge(_ first: Data?, _ second: Data?) throws -> Data? {
        guard first != second else { return first }
        var masks = try CaptureMarkup.decode(first).sealedMasks
        for rect in try CaptureMarkup.decode(second).sealedMasks where !masks.contains(rect) { masks.append(rect) }
        return try CaptureMarkup(sealedMasks: masks).encoded()
    }
}

@MainActor @Observable final class ImageCatalog {
    let store: LibraryStore
    let reader: any CaptureImageReading
    private let startupIssue: (any Error)?
    private(set) var saving = 0
    private struct Target: Equatable, Sendable {
        let id: UUID
        let version: Int
        let imageID: String
        let markup: Data?

        func matches(_ item: LibraryItem) -> Bool {
            id == item.id && version == item.version && imageID == item.imageID && markup == item.markup
        }

        func current(in store: LibraryStore) throws -> LibraryItem {
            try Task.checkCancellation()
            guard let current = try store.item(id: id, withEvents: false), matches(current) else {
                throw InputFailure.deleted
            }
            try Task.checkCancellation()
            return current
        }
    }

    private struct Job {
        let token = UUID()
        let target: Target
        let force: Bool
        var task: Task<String, Error>?
        var callbacks: [(Result<String, Error>) -> Void]
    }

    // Reserve full-resolution buffers for two active readers. Queued jobs
    // reference their saved image and do not capture another copy of its PNG.
    @ObservationIgnored private var waiting = ArraySlice<UUID>()
    @ObservationIgnored private var running = 0
    @ObservationIgnored private var stopped = false
    private var jobs: [UUID: Job] = [:]
    private var failures: [UUID: (target: Target, message: String)] = [:]

    enum RecognitionStatus: Equatable {
        case pending, queued, recognizing, empty, recognized, failed(String)
    }

    func recognitionStatus(for item: LibraryItem) -> RecognitionStatus {
        if let active = jobs[item.id], active.target.matches(item) {
            return active.task == nil ? .queued : .recognizing
        }
        if let failure = failures[item.id], failure.target.matches(item) {
            return .failed(failure.message)
        }
        guard let text = item.ocr else {
            if let startupIssue { return .failed(startupIssue.localizedDescription) }
            return .pending
        }
        return text.isEmpty ? .empty : .recognized
    }

    init(store: LibraryStore, reader: any CaptureImageReading) {
        self.store = store
        self.reader = reader
        startupIssue = (reader as? UnavailableTextReader)?.issue
    }

    isolated deinit { shutdown() }

    func shutdown() {
        guard !stopped else { return }
        stopped = true
        waiting = []
        let remaining = jobs.values
        jobs.removeAll()
        // Detached work must not outlive its catalog and publish an old
        // adapter's result over the next catalog's recognition.
        for job in remaining {
            job.task?.cancel()
            for callback in job.callbacks { callback(.failure(CancellationError())) }
        }
    }

    @discardableResult func save(_ doc: CaptureDocument, source: String? = nil, title: String? = nil) async throws
        -> LibraryItem
    {
        saving += 1
        defer { saving -= 1 }
        let item = try await Task.detached(priority: .userInitiated) { [store] in
            let marks = try CaptureMarkup.decode(doc.markup)
            let image = try CaptureBitmap.image(doc.composite)
            let images = try LibraryImageWrite(image: doc.composite, original: doc.original)
            if images.imageID != images.originalID || marks.crop != nil {
                let original = try CaptureBitmap.image(doc.original)
                if let crop = marks.crop {
                    guard crop.originalSize == original.captureSize,
                          crop.rect.size == (marks.framedSourceSize ?? image.captureSize)
                    else { throw CaptureError.invalidImage }
                }
            }
            if let source = marks.framedSourceSize {
                guard try marks.frameStyle?.layout(for: source).size == image.captureSize else {
                    throw CaptureError.invalidImage
                }
            }
            let rect = CGRect(origin: .zero, size: marks.framedSourceSize ?? image.captureSize)
            let masked = marks.masks(size: rect.size)
            let terms =
                ["\(image.width) × \(image.height) px"]
                + marks.marks.filter { mark in
                    !mark.text.isEmpty && rect.contains(mark.contentBounds)
                        && !masked.contains(where: { $0.intersects(mark.contentBounds) })
                }.map(\.text)
            let thumbnail = doc.composite.thumbnail()
            return try store.locked {
                let existing = try store.item(id: doc.id, withEvents: false)
                guard existing?.kind == nil || existing?.kind == .capture else { throw InputFailure.deleted }
                if let origin = doc.editOrigin, origin.id == doc.id,
                    existing.map(CaptureEditRevision.init) != origin {
                    throw InputFailure.deleted
                }
                if let existing, existing.imageID == images.imageID, existing.originalID == images.originalID,
                   existing.markup == doc.markup {
                    // A retry can repair missing bytes without creating a new image generation.
                    return try store.saveWithImages(existing, images: images, unchangedCapture: true)
                }
                let date = Date()
                var record =
                    existing
                    ?? LibraryItem(
                        id: doc.id, kind: .capture,
                        title: title ?? ("截图 " + date.formatted(.dateTime.month().day().hour().minute().second())),
                        created: date, lastUsed: date, source: source)
                record.searchTerms = terms
                record.markup = doc.markup
                record.thumbnail = thumbnail
                record.ocr = nil
                if existing != nil {
                    guard record.version < Int.max else { throw InputFailure.deleted }
                    record.version += 1
                }
                return try store.saveWithImages(record, images: images)
            }
        }.value
        doc.receipt?.saved = CaptureEditRevision(item)
        recognize(item, pixels: doc.composite, force: false, completion: nil)
        return item
    }

    func recognize(_ item: LibraryItem, force: Bool = false, completion: ((Result<String, Error>) -> Void)? = nil)
    {
        recognize(item, pixels: nil, force: force, completion: completion)
    }

    private func recognize(_ item: LibraryItem, pixels: Data?, force: Bool,
                           completion: ((Result<String, Error>) -> Void)?) {
        guard !stopped else {
            completion?(.failure(CancellationError()))
            return
        }
        guard let imageID = item.imageID else {
            completion?(.failure(InputFailure.unavailable))
            return
        }
        guard force || item.ocr == nil || completion != nil else { return }
        // A disabled engine is a single startup failure. Do not create a
        // worker and a permanent per-item error for every incoming picture.
        if startupIssue != nil, !force, completion == nil { return }
        let id = item.id
        let target = Target(id: id, version: item.version, imageID: imageID, markup: item.markup)
        if let current = jobs[id] {
            guard current.target.version <= target.version else {
                completion?(.failure(InputFailure.deleted))
                return
            }
            if current.target == target, !force {
                if let completion { jobs[id]?.callbacks.append(completion) }
                return
            }
            if current.target.version == target.version, current.target != target {
                // Equal version numbers alone cannot establish which image or
                // set of masks is current. A stale retry must not cancel valid work.
                let token = current.token
                Task { [weak self, store] in
                    do {
                        try await Task.detached(priority: .utility) {
                            _ = try target.current(in: store)
                        }.value
                        guard let self, jobs[id] == nil || jobs[id]?.token == token else {
                            throw CancellationError()
                        }
                        start(target, pixels: pixels, force: force, completion: completion)
                    } catch { completion?(.failure(error)) }
                }
                return
            }
        }
        start(target, pixels: pixels, force: force, completion: completion)
    }

    private func start(_ target: Target, pixels: Data?, force: Bool,
                       completion: ((Result<String, Error>) -> Void)?) {
        guard !stopped else {
            completion?(.failure(CancellationError()))
            return
        }
        let id = target.id
        let previous = jobs[id]
        previous?.task?.cancel()
        let job = Job(target: target, force: force, callbacks: completion.map { [$0] } ?? [])
        failures[id] = nil
        jobs[id] = job
        if running < 2 {
            launch(job, pixels: pixels)
        } else if previous == nil || previous?.task != nil {
            // A replacement of a queued version inherits its place in line.
            waiting.append(id)
        }
        // A cancelled Vision request can still own a buffer until it returns.
        // Settle its callers now and release the slot only on actual completion.
        for callback in previous?.callbacks ?? [] { callback(.failure(CancellationError())) }
    }

    private func launch(_ job: Job, pixels: Data?) {
        running += 1
        let target = job.target
        let id = target.id
        let force = job.force
        // Preflight and commit both validate the exact image and masks. Keep
        // disk reads, Vision and the search-index transaction off the main actor.
        let worker = Task.detached(priority: .utility) { [store, reader, startupIssue] in
            let current = try target.current(in: store)
            if !force, let text = current.ocr { return text }
            if let startupIssue { throw startupIssue }
            guard let data = try pixels ?? store.image(id: target.imageID) else { throw InputFailure.unavailable }
            let document = CaptureDocument(id: id, original: data, composite: data, markup: target.markup)
            let text = try await reader.recognizeText(document)
            return try store.locked {
                let latest = try target.current(in: store)
                if latest.ocr?.utf8.elementsEqual(text.utf8) != true {
                    guard try store.updateOCR(id: id, version: target.version, text: text) else {
                        throw InputFailure.deleted
                    }
                }
                return text
            }
        }
        jobs[id]?.task = worker
        let token = job.token
        Task { [weak self] in
            let result = await worker.result
            guard let self else { return }
            running -= 1
            if let next = waiting.popFirst(), let queued = jobs[next] {
                launch(queued, pixels: nil)
            }
            guard let current = jobs[id], current.token == token else { return }
            self.jobs[id] = nil
            if case let .failure(error) = result, !(error is CancellationError),
                (error as? InputFailure) != .deleted {
                self.failures[id] = (target, error.localizedDescription)
            }
            for callback in current.callbacks { callback(result) }
        }
    }
}
