import Foundation
import ImageIO
import UniformTypeIdentifiers

extension Data {
    /// Shared by the screenshot catalog and clipboard history. Only preview
    /// pixels are encoded, never original image metadata or embedded previews.
    func thumbnail(_ size: Int = 440) -> Data? {
        guard size > 0, let source = CGImageSourceCreateWithData(self as CFData, nil),
            let cg = CGImageSourceCreateThumbnailAtIndex(
                source, 0,
                [
                    kCGImageSourceCreateThumbnailFromImageAlways: true,
                    kCGImageSourceCreateThumbnailWithTransform: true,
                    kCGImageSourceThumbnailMaxPixelSize: size,
                ] as CFDictionary)
        else { return nil }
        // Desktop gaps and translucent artwork must stay transparent when the
        // volume is offline. Check the reduced image, never the full raster.
        if Self.needsAlpha(cg) { return try? CaptureBitmap.png(cg) }
        let out = NSMutableData()
        guard let target = CGImageDestinationCreateWithData(out, UTType.jpeg.identifier as CFString, 1, nil)
        else {
            return nil
        }
        CGImageDestinationAddImage(
            target, cg, [kCGImageDestinationLossyCompressionQuality: 0.78] as CFDictionary)
        guard CGImageDestinationFinalize(target) else { return nil }
        // Flat UI, icons and diagrams can be smaller without JPEG artifacts.
        if let png = try? CaptureBitmap.png(cg), png.count < out.length { return png }
        return out as Data
    }

    private static func needsAlpha(_ image: CGImage) -> Bool {
        switch image.alphaInfo {
        case .none, .noneSkipFirst, .noneSkipLast: return false
        default: break
        }
        let width = image.width, height = image.height
        guard let alpha = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8,
                                    bytesPerRow: 0, space: CGColorSpaceCreateDeviceGray(),
                                    bitmapInfo: CGImageAlphaInfo.alphaOnly.rawValue),
              let bytes = alpha.data else { return true }
        alpha.setBlendMode(.copy)
        alpha.draw(image, in: CGRect(origin: .zero, size: image.captureSize))
        for y in 0..<height {
            let row = UnsafeRawBufferPointer(start: bytes.advanced(by: y * alpha.bytesPerRow), count: width)
            if row.contains(where: { $0 != 255 }) { return true }
        }
        return false
    }
}
