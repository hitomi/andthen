import Foundation

/// The editor supplies a single frozen revision to every destination. Only the
/// local catalog and editable pins receive original pixels and object layers.
@MainActor struct CaptureOutput {
    let catalog: ImageCatalog
    let clipboard: ClipboardEngine
    let chooseExport: () throws -> URL
    let pin: (CaptureDocument) -> Void
    let presentAI: (AIInput, CaptureDocument) -> Void
    let notice: (String) -> Void

    func save(_ doc: CaptureDocument, action: CaptureAction, source frontmost: String?) async throws {
        let source: String?
        switch doc.source {
        case .window(let owner), .application(let owner): source = owner
        case .frontmost:
            if let origin = doc.editOrigin, origin.id == doc.id, doc.screenRect == nil {
                source = origin.source
            } else {
                source = frontmost
            }
        }
        if action == .windowCopy {
            // A live window is already final. Paste must not wait on thumbnail
            // generation, a volume write, or the catalog lock.
            let copied: Bool
            do { try clipboard.copyImage(doc); copied = true } catch { copied = false }
            do { _ = try await catalog.save(doc, source: source) } catch {
                throw WindowSaveError(copied: copied, reason: error)
            }
            if !copied { throw CaptureError.copyFailed }
            return
        }
        if action == .ai {
            let gate = CaptureGate()
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                gate.completion = continuation
                let input = AIInput(
                    images: [AIImage(data: doc.composite, title: String(localized: "选区"))], origin: "截图", app: source,
                    beforeSend: { [catalog] in
                        if !gate.saved {
                            _ = try await catalog.save(doc, source: source)
                            gate.saved = true
                        }
                        gate.finish(nil)
                    }, onAbandon: { gate.finish(CancellationError()) })
                presentAI(input, doc)
            }
            return
        }
        if action == .export {
            let url = try chooseExport()
            // The save panel may outlive the revision the editor opened.
            // An independent copy uses a fresh ID and can still be exported.
            if let origin = doc.editOrigin, origin.id == doc.id {
                try origin.checkRevision(in: catalog.store)
            }
            try await ImageExport.writePNG(doc.composite, to: url)
        }
        if action == .retryCopy {
            try (doc.receipt?.saved ?? doc.editOrigin)?.checkRevision(in: catalog.store)
        } else {
            do { _ = try await catalog.save(doc, source: source) }
            catch {
                if action == .export {
                    throw CaptureExportError(reason: error)
                }
                throw error
            }
        }
        switch action {
        case .copy, .retryCopy:
            do { try clipboard.copyImage(doc) } catch {
                throw CaptureError.copyFailed
            }
        case .pin: pin(doc)
        default: notice(String(localized: "已存入资料库"))
        }
    }
}

struct WindowSaveError: LocalizedError {
    let copied: Bool
    let reason: Error
    var errorDescription: String? {
        let prefix = copied ? String(localized: "截图已复制，入库失败。") : String(localized: "截图复制和入库均失败，请点缩略图重试。")
        return prefix + reason.localizedDescription
    }
}

struct CaptureExportError: LocalizedError {
    let reason: Error
    var errorDescription: String? {
        String(localized: "PNG 已导出，可编辑记录保存失败。请重试收入资料库。") + reason.localizedDescription
    }
}

@MainActor private final class CaptureGate {
    var saved = false
    var completion: CheckedContinuation<Void, Error>?
    func finish(_ error: Error?) {
        if let error { completion?.resume(throwing: error) } else { completion?.resume() }
        completion = nil
    }
}
