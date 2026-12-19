import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class PinInspectorListTests: XCTestCase {
    private func render(_ panel: PinPanel, name: String) async throws -> [NSScrollView] {
        let view = try XCTUnwrap(panel.contentViewController?.view)
        for _ in 0..<6 {
            view.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(22))
        }
        XCTAssertFalse(panel.isVisible || panel.isKeyWindow)
        try saveSnapshot(view, name: "inspector-" + name)
        func scrolls(_ v: NSView) -> [NSScrollView] {
            if let scroll = v as? NSScrollView { return [scroll] }
            return v.subviews.flatMap(scrolls)
        }
        return scrolls(view)
    }

    func testNarrowingInspectorKeepsTheLastSwatchVisible() async throws {
        try await withSamplingPin { pin in
            let panel = PinPanel()
            defer {
                panel.contentViewController = nil
                panel.close()
            }
            pin.state.sampling.points = (0..<25).map { PinSample(x: $0, y: $0 == 24 ? 34 : 99) }
            pin.select(24)
            let host = NSHostingController(rootView: PinInspector(session: pin, profiles: []))
            host.sizingOptions = []
            panel.contentViewController = host
            panel.setContentSize(CGSize(width: 750, height: 425))
            _ = try await render(panel, name: "wide")
            panel.setContentSize(CGSize(width: 300, height: 425))
            let areas = try await render(panel, name: "narrow")
            let strip = try XCTUnwrap(areas.first { $0.contentSize.width < ($0.documentView?.frame.width ?? 0) })
            let document = try XCTUnwrap(strip.documentView)
            XCTAssertEqual(strip.documentVisibleRect.maxX, document.frame.width, accuracy: 1)
        }
    }

    func testHiddenLoupeShowsTheSamePixelAsManualPNGAndSkipsUnavailablePoints() async throws {
        try await withSamplingPin { pin in
            let pixel = PinSample(x: 0, y: 0)
            let missing = PinSample(x: 180, y: 0)
            pin.state.sampling.points = [missing, pixel, missing]
            pin.state.sampling.visible = false
            let raster = try XCTUnwrap(pin.raster)
            let value = try XCTUnwrap(raster.color(at: pixel))
            XCTAssertEqual(PinColorCopy.palette.value(in: pin), value.hex)
            XCTAssertNil(PinColorCopy.sample(0, missing).value(in: pin))
            let exported = try CaptureBitmap.image(pin.palettePNG())
            XCTAssertEqual(exported.width, 160)
            XCTAssertEqual(CaptureBitmap.pixel(exported, x: 80, yFromTop: 80)?.hex, value.hex)
            let panel = PinPanel()
            defer {
                panel.contentViewController = nil
                panel.close()
            }
            for (name, point) in [("corner", pixel), ("missing", missing)] {
                let host = NSHostingController(rootView: PinLoupe(raster: raster, point: point, source: "当前预览"))
                host.sizingOptions = []
                panel.contentViewController = host
                panel.setContentSize(CGSize(width: 164, height: 196))
                _ = try await render(panel, name: name)
                let bounds = host.view.bounds
                let rep = try XCTUnwrap(host.view.bitmapImageRepForCachingDisplay(in: bounds))
                host.view.cacheDisplay(in: bounds, to: rep)
                let bitmap = try XCTUnwrap(rep.cgImage)
                let color = try XCTUnwrap(
                    CaptureBitmap.pixel(
                        bitmap, x: bitmap.width / 2, yFromTop: Int(CGFloat(bitmap.height) * 74 / 196)))
                if point == pixel {
                    XCTAssertEqual(color.hex, value.hex)
                } else {
                    XCTAssertNotEqual(color.hex, value.hex)
                }
            }
        }
    }

    func testNudgeAndDeletionRevealCurrentIndexAfterBothListsWereScrolledAway() async throws {
        try await withSamplingPin { pin in
            let panel = PinPanel()
            defer {
                panel.contentViewController = nil
                panel.close()
            }
            pin.state.sampling.points = (0..<310).map { PinSample(x: $0 % 180, y: $0 == 0 ? 34 : 99) }
            pin.state.sampling.format = .rgb
            pin.select(0)
            let host = NSHostingController(rootView: PinInspector(session: pin, profiles: []))
            host.sizingOptions = []
            panel.contentViewController = host
            panel.setContentSize(CGSize(width: 300, height: 410))
            let areas = try await render(panel, name: "first")
            XCTAssertEqual(areas.count, 2)
            let list = try XCTUnwrap(areas.first { $0.contentSize.height < ($0.documentView?.frame.height ?? 0) })
            let strip = try XCTUnwrap(areas.first { $0.contentSize.width < ($0.documentView?.frame.width ?? 0) })
            @MainActor func scrollAway(_ id: String) async throws {
                for _ in 0..<3 {
                    for area in [list, strip] {
                        _ = try XCTUnwrap(area.documentView)
                        area.contentView.scroll(
                            to: CGPoint(x: area === strip ? 1230 : 0, y: area === list ? 1530 : 0))
                        area.reflectScrolledClipView(area.contentView)
                    }
                    try await Task.sleep(for: .milliseconds(36))
                }
                _ = try await render(panel, name: id)
                XCTAssertGreaterThan(list.documentVisibleRect.minY, 500)
                XCTAssertGreaterThan(strip.documentVisibleRect.minX, 500)
            }
            try await scrollAway("away")
            pin.moveSample(PinSample(x: 1, y: 34))
            _ = try await render(panel, name: "nudge")
            XCTAssertEqual(list.documentVisibleRect.minY, 0, accuracy: 1)
            XCTAssertEqual(strip.documentVisibleRect.minX, 0, accuracy: 1)
            try await scrollAway("away-again")
            pin.deleteSample()
            _ = try await render(panel, name: "delete")
            XCTAssertEqual(list.documentVisibleRect.minY, 0, accuracy: 1)
            XCTAssertEqual(strip.documentVisibleRect.minX, 0, accuracy: 1)
            XCTAssertEqual(pin.state.sampling.selected, 0)
            XCTAssertEqual(pin.palette.count, 309)
        }
    }
}
