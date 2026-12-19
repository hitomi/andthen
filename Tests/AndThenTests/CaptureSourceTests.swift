import AppKit
import XCTest
@testable import AndThen

extension WorkspaceTests {
    func testRecordingOutlineStaysOnTargetScreenWithoutEnteringStream() {
        _ = NSApplication.shared
        let frame = CGRect(x: -1080, y: -760, width: 1080, height: 1920)
        let screen = CaptureScreen(id: 2, frame: frame, scale: 2, rotation: 90)
        XCTAssertEqual(RecordingPlacement.outline(around: frame, on: frame), frame)
        let box = CGRect(x: -800, y: -500, width: 350, height: 200)
        XCTAssertEqual(RecordingPlacement.outline(around: box, on: frame), box.insetBy(dx: -3, dy: -3))
        for x in [frame.minX, frame.maxX - box.width] {
            for y in [frame.minY, frame.maxY - box.height] {
                let region = CGRect(origin: CGPoint(x: x, y: y), size: box.size)
                let outline = RecordingPlacement.outline(around: region, on: frame)
                XCTAssertTrue(frame.contains(outline))
                XCTAssertTrue(outline.contains(region))
                XCTAssertEqual(outline.size, CGSize(width: box.width + 3, height: box.height + 3))
            }
        }
        let outline = CapturePanel(frame: .zero, level: 1)
        defer { outline.close() }
        for kind in RecordingKind.allCases {
            let plan = RecordingPlan(screen: screen, kind: kind, bounds: frame)
            XCTAssertFalse(plan.allowsOwnWindow(20, layer: outline.level.rawValue, pins: [2], control: 3))
        }
    }

    func testFrozenWindowSourceFollowsSelectionAndFeedsAIAndLibrary() async throws {
        try await withWorkspace { w, _ in
            let owner = w.capture
            let screen = CaptureScreen(id: 1, frame: CGRect(x: 0, y: 0, width: 360, height: 180), scale: 1)
            let image = try XCTUnwrap(CaptureBitmap.context(screen.frame.size).makeImage())
            let box = CGRect(x: 20, y: 20, width: 110, height: 90)
            let a = CaptureWindow(id: 1, frame: box, isPin: false, ownerPID: 42, ownerName: "窗口甲")
            let b = CaptureWindow(id: 2, frame: box.offsetBy(dx: 160, dy: 0), isPin: false,
                                  ownerPID: 43, ownerName: "窗口乙")
            let start = CGPoint(x: 65, y: 50)
            let scene = FrozenDesktop(displays: [FrozenDisplay(screen: screen, image: image)], windows: [a, b])
            try owner.prepareSelection(scene, repeatLast: false, pointer: start, includingPins: false)
            defer { owner.cancel() }
            owner.begin(at: start)
            owner.end(at: start)
            XCTAssertEqual(owner.selectedWindow?.id, a.id)
            owner.cancel()
            let next = CGPoint(x: b.frame.midX, y: b.frame.midY)
            try owner.prepareSelection(scene, repeatLast: false, pointer: next, includingPins: false)
            owner.begin(at: next)
            owner.end(at: next)
            XCTAssertEqual(owner.selectedWindow?.id, b.id)
            let canvas = try XCTUnwrap(owner.canvas)
            let crop = try canvas.snapshot()
            var proposal: AIInput?
            let output = CaptureOutput(catalog: w.catalog, clipboard: w.clipboard,
                chooseExport: { throw CaptureError.invalidImage }, pin: { _ in XCTFail() },
                presentAI: { input, _ in proposal = input }, notice: { _ in })
            @MainActor func sendToAI(_ doc: CaptureDocument) async throws {
                proposal = nil
                let send = Task { try await output.save(doc, action: .ai, source: "前台") }
                for _ in 0..<200 where proposal == nil { try await Task.sleep(for: .milliseconds(5)) }
                let input = try XCTUnwrap(proposal)
                defer { input.onAbandon?() }
                XCTAssertEqual(input.app, "窗口乙")
                try await input.beforeSend?()
                try await send.value
                XCTAssertEqual(try w.store.item(id: doc.id)?.source, "窗口乙")
            }
            try await sendToAI(crop)
            let item = try XCTUnwrap(w.store.item(id: crop.id))
            var reopened = try item.document(in: w.store)
            reopened.editOrigin = CaptureEditRevision(item)
            try await sendToAI(MarkupCanvas(document: reopened).snapshot())

            owner.begin(at: next)
            owner.end(at: CGPoint(x: next.x + 20, y: next.y))
            XCTAssertNil(owner.selectedWindow)
            guard case .frontmost = try canvas.snapshot().source else { return XCTFail("移动选区应取消窗口来源") }
            let unknown = CaptureWindow(id: 9, frame: box, isPin: false, ownerName: "未核实")
            guard case .window(nil) = unknown.source else { return XCTFail("不可按名称猜测来源") }
            var other = try canvas.snapshot()
            other.id = UUID()
            other.source = unknown.source
            try await output.save(other, action: .save, source: "前台")
            let stored = try XCTUnwrap(w.store.item(id: other.id))
            XCTAssertNil(stored.source)
        }
    }
}
