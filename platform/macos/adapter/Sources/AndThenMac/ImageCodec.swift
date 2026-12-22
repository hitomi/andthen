import CoreGraphics
import Foundation

enum CaptureError: LocalizedError, Equatable {
    case invalidImage, tooLarge

    var errorDescription: String? {
        switch self {
        case .invalidImage: return String(localized: "无法读取或生成图像，请检查原件。")
        case .tooLarge: return String(localized: "图像过大，请缩小选区或画布尺寸。")
        }
    }
}

enum CaptureBitmap {
    static let sRGB = CGColorSpace(name: CGColorSpace.sRGB)!

    static func validateSize(_ size: CGSize) throws {
        // Validate before converting CGFloat to Int or asking Core Graphics
        // for a contiguous bitmap. Rust owns document and crop validation.
        guard (1...32768).contains(size.width), (1...32768).contains(size.height),
              size.width * size.height <= 96_000_000 else { throw CaptureError.tooLarge }
    }
}

extension CGImage {
    var captureSize: CGSize { CGSize(width: width, height: height) }
}
