import AppKit
import XCTest

@testable import AndThen

@MainActor private final class DeniedTestBoard: PasteboardAccess {
    let count = 0
    let denied = true
    let sourceMarker: String? = nil
    func read() throws -> PasteContent { XCTFail(); throw InputFailure.clipboard }
    func write(_ content: PasteContent) throws { XCTFail() }
}

@MainActor func withLibraryModel(_ work: (LibraryModel) async throws -> Void) async throws {
    _ = NSApplication.shared
    let suite = UUID().uuidString
    let root = FileManager.default.temporaryDirectory.appendingPathComponent(suite)
    let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
    defer {
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: root)
    }
    let workspace = Workspace(store: try LibraryStore(root: root), prefs: Preferences(defaults),
                              board: DeniedTestBoard(), trial: true)
    defer { workspace.shutdown() }
    try await work(workspace.library)
}

@MainActor func withTestClipboard(
    _ body: (NSPasteboard, SystemPasteboard, ClipboardEngine) async throws -> Void
) async throws {
    let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    let board = NSPasteboard.withUniqueName()
    defer {
        board.releaseGlobally()
        try? FileManager.default.removeItem(at: root)
    }
    let access = SystemPasteboard(board)
    let engine = try ClipboardEngine(store: LibraryStore(root: root), board: access)
    engine.allowed = { _ in true }
    defer { engine.stop() }
    try await body(board, access, engine)
}

@MainActor func withSamplingPin(_ check: (PinSession) async throws -> Void) async throws {
    _ = NSApplication.shared
    let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: root) }
    let owner = try PinController(store: LibraryStore(root: root))
    let screen = PinScreen(id: "portrait", area: CGRect(x: -920, y: -320, width: 920, height: 1440))
    let placement = PinPlacement(CGRect(x: -800, y: -80, width: 360, height: 240), screens: [screen])
    let ctx = try CaptureBitmap.context(CGSize(width: 180, height: 120))
    for (index, rgb) in [[240, 247, 255], [251, 164, 90], [168, 208, 210], [34, 106, 128], [18, 45, 68]]
        .enumerated()
    {
        ctx.setFillColor(
            CGColor(
                red: CGFloat(rgb[0]) / 255, green: CGFloat(rgb[1]) / 255, blue: CGFloat(rgb[2]) / 255, alpha: 1
            ))
        ctx.fill(CGRect(x: 0, y: 96 - 24 * index, width: 180, height: 24))
    }
    let data = try CaptureBitmap.png(XCTUnwrap(ctx.makeImage()))
    let document = CaptureDocument(original: data, composite: data)
    let session = PinSession(
        controller: owner, state: PinState(placement: placement, hidden: true), document: document)
    defer {
        XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
        owner.stopSampling()
        session.shutdown()
        owner.flush()
    }
    owner.selectSamplingSource(session)
    await session.waitForPreview()
    try await check(session)
}

@MainActor func sendTestClick(_ window: NSWindow, at point: CGPoint) throws {
    for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
        let event = try XCTUnwrap(NSEvent.mouseEvent(with: type, location: point, modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
            context: nil, eventNumber: 1, clickCount: 1, pressure: 1))
        window.sendEvent(event)
    }
}
