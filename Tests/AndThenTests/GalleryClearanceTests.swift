import SwiftUI
import XCTest

@testable import AndThen
@testable import struct AndThen.LibraryItem

@MainActor final class GalleryClearanceTests: XCTestCase {
    @MainActor private final class Board: PasteboardAccess {
        let count = 0
        let denied = true
        let sourceMarker: String? = nil
        func read() throws -> PasteContent { XCTFail(); throw InputFailure.clipboard }
        func write(_ content: PasteContent) throws { XCTFail() }
    }

    private func isolated(_ work: (LibraryModel) async throws -> Void) async throws {
        _ = NSApplication.shared
        let suite = UUID().uuidString
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(suite)
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: root)
        }
        let workspace = Workspace(store: try LibraryStore(root: root), prefs: Preferences(defaults),
                                  board: Board(), trial: true)
        defer { workspace.shutdown() }
        try await work(workspace.library)
    }

    private func loaded(_ model: LibraryModel) async throws {
        for _ in 0..<150 where model.loading { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertFalse(model.loading)
    }

    func testActionBarLeavesAnUnobstructedViewportWhenSelectingAndResizing() async throws {
        try await isolated { model in
            let now = Calendar.current.startOfDay(for: Date()).addingTimeInterval(9 * 3600)
            let coast = try SampleImages.portraitJPEG()
            let image = try model.store.saveWithImages(
                LibraryItem(kind: .capture, title: "靠近海岸", created: now, thumbnail: coast, favorite: true),
                image: coast)
            let link = try model.store.save(LibraryItem(kind: .clipboard,
                text: "https://example.org/trips/kamakura/" + String(repeating: "coast/", count: 20),
                created: now - 120, source: "Safari"))
            try model.store.save(LibraryItem(kind: .clipboard, text: "#206C70", created: now - 300, source: "预览"))
            for i in 1...20 {
                try model.store.save(LibraryItem(kind: .note, title: "海岸 · \(i)",
                    text: "海岸 · \(i)\n从稻村崎到七里滨，沿海边向西走。\n日落前留半小时看海。",
                    created: now - Double(300 * (i + 1))))
            }
            let end = try model.store.save(LibraryItem(kind: .clipboard, text: "#D17045", created: now - 8000,
                                                       source: "调色板"))
            model.navigate(.all, id: image.id)
            try await loaded(model)
            model.pick(link.id, modifiers: .command)
            let size = NSSize(width: 356, height: 592)
            let panel = NSPanel(contentRect: NSRect(origin: .zero, size: size), styleMask: .borderless,
                                backing: .buffered, defer: false)
            panel.isReleasedWhenClosed = false
            panel.appearance = NSAppearance(named: .darkAqua)
            let host = NSHostingView(rootView: LibraryBrowser(model: model, gallery: true))
            panel.contentView = host
            defer { panel.contentView = nil; panel.close() }

            @MainActor func findScroll(_ node: NSView) -> NSScrollView? {
                if let scroll = node as? NSScrollView { return scroll }
                return node.subviews.compactMap(findScroll).first
            }
            @MainActor func check(_ name: String, atEnd: Bool = false) async throws {
                host.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(360))
                host.layoutSubtreeIfNeeded()
                XCTAssertFalse(panel.isVisible)
                try saveSnapshot(host, name: name)
                let scroll = try XCTUnwrap(findScroll(host))
                let frame = scroll.convert(scroll.bounds, to: host)
                let gap = host.isFlipped ? host.bounds.maxY - frame.maxY : frame.minY - host.bounds.minY
                XCTAssertGreaterThanOrEqual(gap, 50, "\(name) 操作区不应占用记录的可见范围")
                XCTAssertGreaterThan(frame.height, host.bounds.height - 90)
                if atEnd {
                    let document = try XCTUnwrap(scroll.documentView)
                    let v = scroll.documentVisibleRect
                    let remaining = document.isFlipped ? document.bounds.maxY - v.maxY : v.minY - document.bounds.minY
                    XCTAssertLessThanOrEqual(remaining, 24, "\(name) 末行来源应随选择进入可见区域")
                }
            }
            try await check("gallery-clearance")
            panel.setContentSize(.init(width: 318, height: 350))
            model.pick(end.id, modifiers: .shift)
            model.scrollTo = end.id
            try await check("gallery-short-batch", atEnd: true)
            panel.setContentSize(.init(width: 240, height: 350))
            try await check("gallery-minimum", atEnd: true)
            panel.setContentSize(.init(width: 318, height: 350))
            model.select(end.id)
            panel.appearance = NSAppearance(named: .aqua)
            try await check("gallery-short-single", atEnd: true)
            model.select(nil)
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(240))
            model.pick(end.id)
            try await check("gallery-first-selection", atEnd: true)
            host.rootView = LibraryBrowser(model: model, gallery: false)
            try await check("gallery-short-list", atEnd: true)
            panel.setContentSize(.init(width: 904, height: 410))
            host.rootView = LibraryBrowser(model: model, gallery: true)
            try await check("gallery-wide-again", atEnd: true)
        }
    }
}
