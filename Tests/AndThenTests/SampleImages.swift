import AppKit
import XCTest

@testable import AndThen

enum SampleImages {
    static func grayPNG(_ gray: CGFloat) throws -> Data {
        let size = CGSize(width: 68, height: 40)
        let context = try CaptureBitmap.context(size)
        context.setFillColor(CGColor(gray: gray, alpha: 1))
        context.fill(CGRect(origin: .zero, size: size))
        return try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
    }

    // Both light and dark regions under the toolbar, with the portrait aspect
    // ratio used by the gallery and mixed-display recording tests.
    static func portraitJPEG() throws -> Data {
        let ctx = try CaptureBitmap.context(CGSize(width: 582, height: 706))
        let colors = [
            CGColor(srgbRed: 0.04, green: 0.14, blue: 0.25, alpha: 1),
            CGColor(srgbRed: 0.12, green: 0.55, blue: 0.64, alpha: 1),
            CGColor(srgbRed: 1, green: 0.93, blue: 0.77, alpha: 1)
        ]
        let gradient = try XCTUnwrap(CGGradient(colorsSpace: CaptureBitmap.sRGB, colors: colors as CFArray, locations: nil))
        ctx.drawLinearGradient(gradient, start: .zero, end: CGPoint(x: 582, y: 706), options: [])
        let image = try XCTUnwrap(ctx.makeImage())
        return try XCTUnwrap(NSBitmapImageRep(cgImage: image).representation(using: .jpeg, properties: [:]))
    }

    // Flat areas, transparent margins and a detailed patch exercise both
    // thumbnail paths. Seeded color variation keeps the multi-volume test stable.
    static func archivePNG(_ index: Int) throws -> Data {
        let width = 240 + index % 7 * 72
        let height = 160 + index % 5 * 64
        let ctx = try CaptureBitmap.context(CGSize(width: width, height: height))
        let margin = index.isMultiple(of: 3) ? 8 : 0
        ctx.setFillColor(red: 0.1, green: 0.3, blue: CGFloat(index % 256) / 255, alpha: 1)
        ctx.fill(CGRect(x: margin, y: margin, width: width - 2 * margin, height: height - 2 * margin))
        var seed = UInt32(index + 1)
        func channel() -> CGFloat {
            seed = seed &* 1_664_525 &+ 1_013_904_223
            return CGFloat(seed >> 24) / 255
        }
        for y in 0..<(24 + index % 4 * 16) {
            for x in 0..<80 {
                ctx.setFillColor(red: channel(), green: channel(), blue: channel(), alpha: 1)
                ctx.fill(CGRect(x: 16 + x * 2, y: 16 + y * 2, width: 2, height: 2))
            }
        }
        return try CaptureBitmap.png(XCTUnwrap(ctx.makeImage()))
    }
}
