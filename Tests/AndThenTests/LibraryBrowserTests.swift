import Combine
import SwiftUI
import XCTest

@testable import AndThen

extension WorkspaceTests {
    func testGalleryKeysAfterClickingBlankSpace() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        try await withWorkspace { workspace, _ in
            let image = try SampleImages.portraitJPEG()
            for i in 0..<2 {
                let item = LibraryItem(kind: .capture, title: "测试 \(i)", thumbnail: image)
                _ = try workspace.store.saveWithImages(item, image: image, original: image)
            }
            let model = workspace.library
            model.navigate(.all)
            try await loaded(model)
            let ids = model.page.items.map(\.id)
            guard ids.count == 2 else { return XCTFail("需要两张图片") }
            model.select(nil)
            let panel = ToolPanel(key: true)
            defer { panel.contentView = nil; panel.close() }
            panel.contentView = NSHostingView(rootView: LibraryBrowser(model: model, gallery: true))
            panel.setContentSize(CGSize(width: 570, height: 375))
            panel.center()
            panel.makeKeyAndOrderFront(nil)
            try await Task.sleep(for: .milliseconds(220))

            // Only deliver local events to this test window, never to the desktop.
            @MainActor func click(_ type: NSEvent.EventType) throws -> NSEvent {
                try XCTUnwrap(NSEvent.mouseEvent(with: type, location: CGPoint(x: 98, y: 85),
                    modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: panel.windowNumber,
                    context: nil, eventNumber: 1, clickCount: 1, pressure: 1))
            }
            NSApp.postEvent(try click(.leftMouseUp), atStart: true)
            NSApp.sendEvent(try click(.leftMouseDown))
            try await Task.sleep(for: .milliseconds(120))
            @MainActor func press(_ key: UInt16, _ text: String) async throws {
                for type: NSEvent.EventType in [.keyDown, .keyUp] {
                    let event = try XCTUnwrap(NSEvent.keyEvent(with: type, location: .zero,
                        modifierFlags: key > 120 ? [.function, .numericPad] : [],
                        timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: panel.windowNumber,
                        context: nil, characters: text, charactersIgnoringModifiers: text, isARepeat: false, keyCode: key))
                    NSApp.sendEvent(event)
                }
                try await Task.sleep(for: .milliseconds(120))
            }
            try await press(124, "\u{f703}")
            XCTAssertEqual(model.active?.id, ids[0])
            try await press(124, "\u{f703}")
            try await press(49, " ")
            XCTAssertEqual(model.preview, ids[1])
            model.preview = nil
            try await Task.sleep(for: .milliseconds(160))
            try await press(123, "\u{f702}")
            try await press(36, "\r")
            XCTAssertEqual(model.preview, ids[0])
            model.preview = nil
            try await Task.sleep(for: .milliseconds(160))
            try await press(53, "\u{1b}")
            XCTAssertTrue(model.state.chosen.isEmpty)
        }
    }

    func testGallerySelectionPublishesOneConsistentStateAndIgnoresRepeatedTarget() async throws {
        try await withWorkspace { w, _ in
            for i in 0..<5 { try w.store.save(LibraryItem(kind: .note, text: "记录 \(i)")) }
            let model = w.library
            model.navigate(.all)
            try await loaded(model)
            let ids = model.page.items.map(\.id)
            var changes = [SectionState]()
            let token = model.$state.dropFirst().sink { changes.append($0) }
            defer { token.cancel() }
            model.select(ids[0])
            model.select(ids[0])
            model.pick(ids[3], modifiers: .shift)
            model.pick(ids[1], modifiers: .command)
            XCTAssertEqual(changes.count, 3)
            XCTAssertTrue(changes.allSatisfy { value in
                value.focus.map(value.chosen.contains) ?? value.chosen.isEmpty
            })
            XCTAssertEqual(model.selected.map(\.id), [ids[0], ids[2], ids[3]])
            XCTAssertEqual(model.active?.id, ids[3])
        }
    }

    func testGalleryOffscreenSelectedAndMultiAtNarrowWidth() async throws {
        try await withWorkspace { w, _ in
            let store = w.store
            let coast = try SampleImages.portraitJPEG()
            let now = Calendar.current.startOfDay(for: Date()).addingTimeInterval(3600 * 9)
            let yesterday = try XCTUnwrap(Calendar.current.date(byAdding: .day, value: -1, to: now))
            let scene = try store.saveWithImages(
                LibraryItem(kind: .capture, title: "靠近海岸", created: now, thumbnail: coast, favorite: true),
                image: coast, original: coast)
            let link = try store.save(LibraryItem(
                kind: .clipboard, text: "https://example.org/trips/kamakura/\(String(repeating: "coast/", count: 21))",
                created: now - 120, source: "Safari"))
            try store.save(LibraryItem(kind: .clipboard, text: "#206C70", created: now - 300, source: "预览"))
            try store.save(LibraryItem(
                kind: .note, title: "镰仓的海岸线", text: "镰仓的海岸线\n从稻村崎到七里滨，沿海边向西走。\n日落前留半小时看海。",
                created: now - 500))
            try store.save(LibraryItem(kind: .clipboard, text: "相机记得带备用电池。\n在车站东口集合。",
                                       created: yesterday, source: "信息"))
            try store.save(LibraryItem(kind: .clipboard, text: "let tint = palette.first\n    ?? .teal",
                                       created: yesterday - 60, source: "Xcode"))
            try store.save(LibraryItem(kind: .clipboard, text: "/tmp/AndThen/Private/行程.pdf",
                                       created: yesterday - 80, source: "访达",
                                       filePaths: ["/tmp/AndThen/Private/行程.pdf", "/tmp/AndThen/余晖.jpg"]))
            try store.saveWithImages(
                LibraryItem(kind: .clipboard, created: yesterday - 90, source: "照片", thumbnail: coast,
                            searchTerms: ["582 × 706"]), image: coast)
            let model = w.library
            model.navigate(.all, id: scene.id)
            try await loaded(model)
            XCTAssertEqual(model.page.items.count, 8)
            XCTAssertEqual(model.page.days.count, 2)
            let window = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 904, height: 592),
                                 styleMask: [.borderless], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            defer { window.contentView = nil; window.close() }
            let view = NSHostingView(rootView: LibraryBrowser(model: model, gallery: true))
            window.contentView = view
            for (name, width, appearance) in [
                ("gallery", 904.0, NSAppearance.Name.aqua),
                ("gallery-compact", 356.0, NSAppearance.Name.darkAqua)
            ] {
                if width < 400 { model.pick(link.id, modifiers: .command) }
                window.appearance = NSAppearance(named: appearance)
                window.setContentSize(CGSize(width: width, height: 592))
                view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(200))
                view.layoutSubtreeIfNeeded()
                XCTAssertEqual(view.bounds.width, width, accuracy: 1)
                XCTAssertFalse(window.isVisible)
                try saveSnapshot(view, name: name)
            }
            XCTAssertEqual(model.selected.map(\.id), [scene.id, link.id])
        }
    }
}

final class GalleryCursorTests: XCTestCase {
    func testColumnCountIncludesExactlyFittingGap() {
        XCTAssertEqual(GalleryCursor.columns(for: 158), 1)
        XCTAssertEqual(GalleryCursor.columns(for: 360.5), 1)
        XCTAssertEqual(GalleryCursor.columns(for: 361), 2)
        XCTAssertEqual(GalleryCursor.columns(for: 860), 4)
    }

    func testVerticalArrowsRespectShortRowsAndSeparateDateGrids() {
        var page = LibraryPage()
        let calendar = Calendar.current
        let today = calendar.startOfDay(for: Date())
        for (day, count) in [6, 1, 8].enumerated() {
            let date = calendar.date(byAdding: .day, value: -day, to: today)!
            for _ in 0..<count { page.items.append(LibraryItem(kind: .note, created: date)) }
        }
        page.groupByDay(conversations: false)
        var cursor = GalleryCursor()
        let ids = page.items.map(\.id)
        // Row layout is [0…3] [4,5] • [6] • [7…10] [11…14].
        for (from, to) in [(3, 5), (5, 6), (6, 10), (10, 14), (14, 14)] {
            XCTAssertEqual(cursor.vertical(from: ids[from], down: true, columns: 4, page: page), ids[to])
        }
        for (from, to) in [(14, 10), (10, 6), (6, 5), (5, 3), (3, 3)] {
            XCTAssertEqual(cursor.vertical(from: ids[from], down: false, columns: 4, page: page), ids[to])
        }
        cursor = GalleryCursor()
        XCTAssertEqual(cursor.vertical(from: ids[4], down: false, columns: 4, page: page), ids[0])
        XCTAssertEqual(cursor.vertical(from: ids[7], down: false, columns: 1, page: page), ids[6])
    }
}

extension WorkspaceTests {
    func testGalleryBoxSelectionSurvivesLosingFocusedRowAndRepeats() async throws {
        try await withWorkspace { w, _ in
            for i in 0..<5 { try w.store.save(LibraryItem(kind: .note, text: "条目 \(i)")) }
            let model = w.library
            model.navigate(.all)
            try await loaded(model)
            let ids = model.page.items.map(\.id)
            var changes = 0
            let token = model.$state.dropFirst().sink { _ in changes += 1 }
            defer { token.cancel() }
            for _ in 0..<80 { model.selectBox(Set(ids[1...3])) }
            XCTAssertEqual(changes, 1)
            XCTAssertEqual(model.active?.id, ids[1])
            try w.store.delete(id: ids[1])
            model.reload()
            try await loaded(model)
            XCTAssertEqual(model.active?.id, ids[2])
            XCTAssertEqual(model.state.anchor, ids[2])
            XCTAssertEqual(model.selected.map(\.id), [ids[2], ids[3]])
            model.pick(ids[4], modifiers: .shift)
            XCTAssertEqual(model.selected.map(\.id), [ids[2], ids[3], ids[4]])
        }
    }
}

extension GalleryCursorTests {
    func testFilenamesDoNotExposeFallbackOrLoseMultipleReferences() throws {
        let file = LibraryItem(kind: .clipboard, text: "/private/旅行/行程.pdf",
                               filePaths: ["/private/旅行/行程.pdf", "/private/相机/余晖.jpg"])
        XCTAssertEqual(GalleryContent.preview(file), "行程.pdf、余晖.jpg")
        XCTAssertEqual(GalleryContent.preview(LibraryItem(kind: .recording, title: "云.mov", text: "/tmp/云.mov")), "云.mov")
        let code = LibraryItem(kind: .clipboard, text: "    let x = 42\n    return x")
        XCTAssertEqual(GalleryContent.preview(code), code.text)
        let large = LibraryItem(kind: .clipboard, text: String(repeating: "前🌐", count: 500))
        XCTAssertEqual(GalleryContent.preview(large), String(large.text.prefix(360)))
    }

    func testGalleryHexContrastAndSmallBackdropPreserveDecodedPixels() async throws {
        for hex in ["#FFFFFF", "#00FF00", "#808080"] {
            XCTAssertTrue(GalleryContent.usesDarkInk(try XCTUnwrap(ContentSuggestion.hexColor(hex))))
        }
        for hex in ["#000000", "#206C70", "#0000FF"] {
            XCTAssertFalse(GalleryContent.usesDarkInk(try XCTUnwrap(ContentSuggestion.hexColor(hex))))
        }
        let image = try QRArtwork(text: "像素核对", side: 256)
        let preview = await ThumbnailDecoder.shared.decode(image.png, maxPixels: 92)
        let decoded = try XCTUnwrap(preview)
        let original = try CaptureBitmap.png(decoded)
        let wash = await ThumbnailDecoder.shared.backdrop(decoded)
        XCTAssertEqual(wash?.width, 3)
        XCTAssertEqual(wash?.height, 3)
        XCTAssertEqual(original, try CaptureBitmap.png(decoded))
    }
}

extension WorkspaceTests {
    func testGalleryWithNoSelectionKeepsOldVisiblePageWhenAnotherItemArrives() async throws {
        try await withWorkspace { w, _ in
            let oldest = try w.store.save(LibraryItem(kind: .note, text: "最早的笔记"))
            for index in 0..<208 { try w.store.save(LibraryItem(kind: .note, text: "海面 \(index)")) }
            let model = w.library
            model.navigate(.all, id: oldest.id)
            try await loaded(model)
            let visible = try XCTUnwrap(model.page.items.dropFirst(32).first)
            model.state.top = visible.id
            model.select(nil)
            model.scrollTo = nil
            try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "新复制的内容"))
            model.reload()
            try await loaded(model)
            XCTAssertTrue(model.page.items.contains(where: { $0.id == visible.id }))
            XCTAssertTrue(model.page.hasNewer)
            XCTAssertNil(model.active)
            XCTAssertEqual(model.page.items.count, 100)
            model.state.filter.query = "新复制"
            model.filterChanged()
            try await loaded(model)
            XCTAssertEqual(model.page.items.count, 1)
            XCTAssertNil(model.state.top)
        }
    }
}

extension WorkspaceTests {
    func testGalleryFirstClickSelectsWithoutWaitingForDoubleClick() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        try await withWorkspace { workspace, _ in
            let frame = try CaptureBitmap.context(CGSize(width: 200, height: 100))
            frame.setFillColor(CGColor(gray: 0.7, alpha: 1))
            frame.fill(CGRect(x: 0, y: 0, width: 200, height: 100))
            let bytes = try CaptureBitmap.png(XCTUnwrap(frame.makeImage()))
            let row = try workspace.store.saveWithImages(LibraryItem(kind: .capture, thumbnail: bytes),
                                                          image: bytes, original: bytes)
            let model = workspace.library
            model.navigate(.all)
            try await loaded(model)
            model.select(nil)
            let panel = ToolPanel(key: true)
            defer { panel.contentView = nil; panel.close() }
            let view = NSHostingView(rootView: LibraryBrowser(model: model, gallery: true))
            panel.contentView = view
            panel.setContentSize(CGSize(width: 570, height: 375))
            panel.center()
            panel.makeKeyAndOrderFront(nil)
            try await Task.sleep(for: .milliseconds(180))
            @MainActor func click(_ count: Int) throws {
                for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
                    let event = try XCTUnwrap(NSEvent.mouseEvent(with: type, location: CGPoint(x: 94, y: 260),
                        modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: panel.windowNumber,
                        context: nil, eventNumber: count, clickCount: count, pressure: 1))
                    NSApp.sendEvent(event)
                }
            }
            let start = ContinuousClock.now
            try click(1)
            for _ in 0..<240 where model.active == nil { try await Task.sleep(for: .milliseconds(5)) }
            let delay = start.duration(to: .now)
            print("Gallery selection time", delay, "system double-click interval", NSEvent.doubleClickInterval)
            XCTAssertEqual(model.active?.id, row.id)
            XCTAssertLessThan(delay, .milliseconds(200))
            XCTAssertNil(model.preview)
            try await Task.sleep(for: .milliseconds(55))
            try saveSnapshot(view, name: "gallery-first-click")
            try click(2)
            try await Task.sleep(for: .milliseconds(100))
            XCTAssertEqual(model.preview, row.id)
        }
    }
}
