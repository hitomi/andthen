import XCTest

@testable import AndThen

@MainActor final class QRActionContinuityTests: XCTestCase {
    private func destination() throws -> URL {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        addTeardownBlock { try FileManager.default.removeItem(at: root) }
        return root.appendingPathComponent("旧文件.png")
    }

    func testReturningToSameContentOrSizeDuringSaveDoesNotOverwriteExistingFile() async throws {
        let target = try destination()
        let panel = GenerateCodeView(
            text: "é", output: { _, _ in XCTFail("不应复制或贴屏") }, message: { _ in XCTFail("不应显示旧提示") })
        await panel.model.update()
        let image = try XCTUnwrap(panel.model.current)
        let previous = Data("已有文件".utf8)
        for change in 0...2 {
            try previous.write(to: target)
            panel.deliver(.save) {
                switch change {
                case 0:
                    panel.model.input.text = "e\u{301}"
                    panel.model.input.text = "é"
                case 1:
                    panel.model.input.side = 256
                    panel.model.input.side = 512
                default:
                    panel.model.composing = true
                    panel.model.composing = false
                }
                return target
            }
            XCTAssertEqual(try Data(contentsOf: target), previous, "变更 \(change) 后旧保存应失效")
            await panel.model.update()
            XCTAssertEqual(panel.model.current?.request, image.request)
        }
        panel.deliver(.save) { target }
        XCTAssertEqual(try Data(contentsOf: target), image.png)
    }

    func testSaveErrorAfterInputReplacementCannotDescribeCurrentCode() async throws {
        var warnings = [String]()
        let view = GenerateCodeView(text: "旧版本", output: { _, _ in XCTFail() }, message: { warnings.append($0) })
        await view.model.update()
        view.deliver(.save) {
            view.model.input.text = "新版本"
            throw CocoaError(.fileWriteUnknown)
        }
        XCTAssertTrue(warnings.isEmpty)
        await view.model.update()
        view.deliver(.save) { throw CocoaError(.fileWriteUnknown) }
        XCTAssertEqual(warnings.count, 1)
    }

    func testClosingDuringFinalScanValidationDoesNotRepublishClearedPayload() async throws {
        let doc = try QRArtwork(text: "海岸", side: 256).document
        let key = QRScanRequest(doc, supplied: [CaptureQR(payload: "海岸", bounds: .zero)])
        let session = QRScanSession()
        var checks = 0
        await session.read(key, with: VisionImageReader()) {
            checks += 1
            if checks == 2 { session.clear() }
            return true
        }
        XCTAssertEqual(checks, 2)
        XCTAssertNil(session.response)
        XCTAssertNil(session.text(for: key, at: 0))
    }

    func testQueuedCopyAndPinCannotFollowReplacementArtworkOrClosedPanel() async throws {
        var delivered = [Data]()
        var pinned = [Bool]()
        var open = true
        var view = GenerateCodeView(
            text: "旧文字",
            output: { doc, pin in
                delivered.append(doc.composite)
                pinned.append(pin)
            }, message: { _ in XCTFail() })
        view.isCurrent = { _ in open }
        await view.model.update()
        let oldCopy = view.delivery(.copy)
        let oldPin = view.delivery(.pin)
        view.model.input.text = "新文字"
        await view.model.update()
        let expected = try XCTUnwrap(view.model.current?.png)
        oldCopy()
        oldPin()
        XCTAssertTrue(delivered.isEmpty)
        let currentCopy = view.delivery(.copy)
        let currentPin = view.delivery(.pin)
        currentCopy()
        currentPin()
        XCTAssertEqual(delivered, [expected, expected])
        XCTAssertEqual(pinned, [false, true])
        open = false
        currentCopy()
        currentPin()
        XCTAssertEqual(delivered.count, 2)
    }

    func testClosingDuringInitialScanValidationCannotStartARead() async throws {
        let doc = try QRArtwork(text: "海岸", side: 256).document
        let key = QRScanRequest(doc, supplied: [CaptureQR(payload: "海岸", bounds: .zero)])
        let session = QRScanSession()
        var checks = 0
        await session.read(key, with: VisionImageReader()) {
            checks += 1
            if checks == 1 { session.clear() }
            return true
        }
        XCTAssertEqual(checks, 1)
        XCTAssertNil(session.response)
    }
}
