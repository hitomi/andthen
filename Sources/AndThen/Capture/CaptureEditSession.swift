import AndThenCore
import Foundation

/// Lives for the whole edit, even when the host changes from an overlay to a
/// window. A new edit of the same library item gets its own delivery state.
@MainActor final class CaptureEditSession {
    struct Submission {
        let document: CaptureDocument
        let action: CaptureAction
        let revision: Int
    }

    let image: MarkupSession
    private var retry: Submission?
    private var delivery = CaptureDelivery.copyImage
    var hasCopiedResult: Bool { delivery == .saveOnly }
    private(set) var canExportOnly = false
    var status = ""
    var confirmation: CaptureAction { hasCopiedResult ? .save : .copy }
    var retryAvailable: Bool { retry?.revision == image.revision }

    init(image: MarkupSession) { self.image = image }

    func copyResult(_ text: String, using copy: (String) throws -> Void) throws {
        try delivery.copyText(text, using: copy)
    }

    func edited() {
        retry = nil
        canExportOnly = false
        // An edit invalidates the encoded image, not the user's clipboard choice.
    }

    func dismissFeedback() {
        status = ""
        canExportOnly = false
    }

    func prepare(_ action: CaptureAction, revision: Int, screenRect: CGRect?) async throws -> Submission {
        guard revision == image.revision else { throw CancellationError() }
        if action == .copy || action == .retryCopy {
            if let retry, retry.revision == revision {
                return Submission(document: retry.document, action: .retryCopy, revision: revision)
            }
            guard action != .retryCopy else { throw CancellationError() }
        }
        var document = try await image.encodedSnapshot()
        document.screenRect = screenRect
        if action == .copy { document.receipt = CaptureSaveReceipt() }
        return Submission(document: document, action: action, revision: revision)
    }

    func failure(_ error: Error, submission: Submission?) -> String {
        if let submission, error as? CaptureError == .copyFailed {
            // Storage succeeded. Further edits must compare with the version
            // actually committed. A retry only repeats the failed delivery.
            if let saved = submission.document.receipt?.saved { image.editOrigin = saved }
            if image.revision == submission.revision { retry = submission }
            canExportOnly = false
            return CaptureError.copyFailed.localizedDescription
        }
        if let exported = error as? CaptureExportError {
            canExportOnly = false
            return exported.localizedDescription
        }
        canExportOnly = true
        if image.editOrigin != nil, error as? InputFailure == .deleted {
            retry = nil
            return String(localized: "原截图已删除或更改。当前画面已保留，可单独导出 PNG。")
        }
        if (error as? CocoaError)?.code == .fileWriteOutOfSpace { return String(localized: "空间不足，选区已保留。") }
        return String(localized: "未完成保存，选区已保留。") + error.localizedDescription
    }
}
