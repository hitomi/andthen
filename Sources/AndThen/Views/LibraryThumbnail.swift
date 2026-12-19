import ImageIO
import SwiftUI

/// Decode the catalog preview only. A single worker bounds concurrent image
/// allocations during a fast scroll, including when several views share a row.
actor ThumbnailDecoder {
    static let shared = ThumbnailDecoder()

    /// A tiny wash for gallery letterboxing. Reuse the bounded thumbnail
    /// instead of rendering a second full-size copy with a live blur.
    func backdrop(_ image: CGImage) -> CGImage? {
        guard !Task.isCancelled, let context = CGContext(
            data: nil, width: 3, height: 3, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
        else { return nil }
        context.interpolationQuality = .high
        context.draw(image, in: CGRect(x: 0, y: 0, width: 3, height: 3))
        return context.makeImage()
    }

    func decodeOriginal(_ bytes: Data, maxPixels: Int) -> CGImage? {
        // ImageIO also returns thumbnails from partial images. An original
        // must meet the same completeness checks as a library import.
        guard !Task.isCancelled, CaptureBitmap.readableType(of: bytes) != nil else { return nil }
        return decode(bytes, maxPixels: maxPixels)
    }

    func decode(_ bytes: Data, maxPixels: Int) -> CGImage? {
        guard !Task.isCancelled, maxPixels > 0,
            let source = CGImageSourceCreateWithData(bytes as CFData, [kCGImageSourceShouldCache: false] as CFDictionary) else { return nil }
        return CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixels
        ] as CFDictionary)
    }
}

struct LibraryThumbnail: View {
    let bytes: Data
    let maxPixels: Int
    var fill = false
    var gallery = false

    private struct Request: Equatable {
        let bytes: Data
        let pixels: Int
        let gallery: Bool
    }
    @State private var decoded: (request: Request, image: CGImage?, backdrop: CGImage?)?

    var body: some View {
        let request = Request(bytes: bytes, pixels: maxPixels, gallery: gallery)
        Group {
            if let decoded, decoded.request == request {
                if let image = decoded.image {
                    ZStack {
                        if let background = decoded.backdrop {
                            Image(decorative: background, scale: 1).resizable()
                                .interpolation(.high).opacity(0.28)
                        }
                        Image(decorative: image, scale: 1).resizable()
                            .aspectRatio(contentMode: fill ? .fill : .fit)
                    }
                } else {
                    Image(systemName: "photo").foregroundStyle(.secondary)
                }
            } else {
                Color.clear
            }
        }.task(id: request) {
            guard decoded?.request != request else { return }
            let image = await ThumbnailDecoder.shared.decode(request.bytes, maxPixels: request.pixels)
            var backdrop: CGImage?
            if request.gallery, let image {
                backdrop = await ThumbnailDecoder.shared.backdrop(image)
            }
            if !Task.isCancelled { decoded = (request, image, backdrop) }
        }
    }
}
