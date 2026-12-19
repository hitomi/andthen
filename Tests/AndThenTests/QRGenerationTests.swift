import AppKit
import SwiftUI
import XCTest
@testable import AndThen

final class QRGenerationTests: XCTestCase {
    func testByteExactRoundTripThroughPNG() async throws {
        for text in ["é", "e\u{301}", "中文", " \t\r\n海🌊--\"' \n ", String(repeating: "👋", count: 148)] {
            let code = try QRArtwork(text: text, side: 512)
            let results = try await VisionImageReader().detectQR(code.document)
            XCTAssertEqual(results.map { Data($0.payload.utf8) }, [Data(text.utf8)])
        }
    }

    func testMaximumBytePayloadInEveryOutputSize() async throws {
        for text in [String(repeating: "海", count: 777), String(repeating: "a", count: 2331)] {
            XCTAssertEqual(text.utf8.count, QRRequest.byteLimit)
            XCTAssertThrowsError(try QRArtwork(text: text + "a", side: 2048))
            for size in [256, 512, 1024, 2048] {
                let art = try QRArtwork(text: text, side: size)
                let results = try await VisionImageReader().detectQR(art.document)
                XCTAssertEqual(results.count, 1, "\(size)")
                XCTAssertTrue(results.first?.payload.utf8.elementsEqual(text.utf8) == true, "\(size)")
            }
        }
    }

    @MainActor func testLatestRequestWinsAfterSizeChangesAndClearing() async throws {
        let model = QRGeneration(text: "é")
        await model.update()
        let initial = try XCTUnwrap(model.current)
        model.input.text = "e\u{301}"
        XCTAssertNil(model.current)
        await model.update()
        XCTAssertNotEqual(try XCTUnwrap(model.current).png, initial.png)
        model.input.side = 2048
        XCTAssertNil(model.current)
        let slow = Task { await model.update() }
        try await Task.sleep(for: .milliseconds(10))
        model.input.text = ""
        await model.update()
        await slow.value
        XCTAssertNil(model.current)
        model.input = QRRequest(text: "恢复输出", side: 256)
        await model.update()
        XCTAssertEqual(model.current?.request.side, 256)
        model.input.text = String(repeating: "海", count: 778)
        XCTAssertNil(model.current)
        XCTAssertNil(model.target)
    }

    @MainActor func testNativeEditingSuspendsOutputWhileMarkedTextIsActive() async throws {
        _ = NSApplication.shared
        let panel = ToolPanel(key: true)
        defer { panel.contentView = nil; panel.close() }
        let content = GenerateCodeView(text: "é", output: { _, _ in XCTFail() }, message: { _ in XCTFail() })
        let model = content.model
        let view = NSHostingView(rootView: content)
        panel.contentView = view
        panel.setContentSize(CGSize(width: 378, height: 550))
        view.layoutSubtreeIfNeeded()
        func find(_ view: NSView) -> NSTextView? {
            if let editor = view as? NSTextView { return editor }
            return view.subviews.lazy.compactMap { find($0) }.first
        }
        let field = try XCTUnwrap(find(view))
        XCTAssertFalse(field.isRichText || field.smartInsertDeleteEnabled)
        XCTAssertFalse(field.isAutomaticQuoteSubstitutionEnabled || field.isAutomaticDashSubstitutionEnabled)
        XCTAssertFalse(field.isAutomaticTextReplacementEnabled || field.isAutomaticTextCompletionEnabled)
        func waitForOutput() async throws {
            for _ in 0..<120 where model.current == nil { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertNotNil(model.current)
        }
        try await waitForOutput()
        let before = try XCTUnwrap(model.current)
        // The panel must render a readable code even with glass buttons.
        view.layoutSubtreeIfNeeded()
        let bitmap = try XCTUnwrap(view.bitmapImageRepForCachingDisplay(in: view.bounds))
        view.cacheDisplay(in: view.bounds, to: bitmap)
        let png = try XCTUnwrap(bitmap.representation(using: .png, properties: [:]))
        let preview = try await VisionImageReader().detectQR(CaptureDocument(original: png, composite: png))
        XCTAssertEqual(preview.map(\.payload), ["é"])
        field.insertText("e\u{301}", replacementRange: NSRange(location: 0, length: 1))
        XCTAssertNil(model.current)
        try await waitForOutput()
        XCTAssertNotEqual(model.current?.png, before.png)
        field.setMarkedText("hai", selectedRange: NSRange(location: 3, length: 0),
                            replacementRange: NSRange(location: 0, length: 2))
        XCTAssertTrue(field.hasMarkedText())
        XCTAssertTrue(model.composing)
        XCTAssertNil(model.current)
        try await Task.sleep(for: .milliseconds(140))
        XCTAssertNil(model.current)
        field.insertText("海", replacementRange: field.markedRange())
        XCTAssertFalse(model.composing)
        try await waitForOutput()
        XCTAssertEqual(model.current?.request.text, "海")
        field.setMarkedText("an", selectedRange: NSRange(location: 2, length: 0),
                            replacementRange: NSRange(location: 0, length: 1))
        XCTAssertNil(model.current)
        field.unmarkText()
        XCTAssertFalse(model.composing)
        try await waitForOutput()
        XCTAssertEqual(model.current?.request.text, "an")
        XCTAssertFalse(panel.isVisible)
    }
}
