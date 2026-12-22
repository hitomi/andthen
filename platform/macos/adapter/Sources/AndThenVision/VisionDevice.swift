import CAndThenDesktop
import CoreImage
import Vision

package enum VisionDevice {
    @MainActor package static var languages: (fast: Bool, tags: [String])?

    @MainActor private static func make(_ text: Bool) -> VNRequest? {
        if text {
            guard let languages else { return nil }
            let request = VNRecognizeTextRequest()
            request.recognitionLevel = languages.fast ? .fast : .accurate
            request.usesLanguageCorrection = true
            request.recognitionLanguages = languages.tags
            return request
        }
        let request = VNDetectBarcodesRequest()
        request.symbologies = [.qr, .microQR]
        return request
    }

    package static let ports = AndThenVisionDevice(
        create: { text in
            let address: UInt? = MainActor.assumeIsolated {
                make(text).map { UInt(bitPattern: Unmanaged.passRetained($0).toOpaque()) }
            }
            return address.flatMap { UnsafeMutableRawPointer(bitPattern: $0) }
        },
        perform: { raw, pixels, width, height, owner, allow, emit, issue in
            guard let raw, let owner, let allow, let emit, let issue else { return false }
            return autoreleasepool {
                let request = Unmanaged<VNRequest>.fromOpaque(raw).takeUnretainedValue()
                do {
                    try perform(request, pixels, Int(width), Int(height), owner, allow, emit)
                    return true
                } catch {
                    var message = error.localizedDescription
                    message.withUTF8 {
                        issue(owner, AndThenMediaBytes(bytes: $0.baseAddress, length: $0.count))
                    }
                    return false
                }
            }
        },
        cancel: { raw in
            if let raw { Unmanaged<VNRequest>.fromOpaque(raw).takeUnretainedValue().cancel() }
        },
        release: { raw in
            if let raw { Unmanaged<VNRequest>.fromOpaque(raw).release() }
        })

    private struct MissingRecognitionLanguage: LocalizedError {
        var errorDescription: String? {
            String(localized: "当前 OCR 模式不再支持所选语言，请在「设置」的「高级」面板检查识别模式。")
        }
    }

    private static func perform(
        _ request: VNRequest, _ pixels: AndThenMediaBytes, _ width: Int, _ height: Int,
        _ owner: UnsafeMutableRawPointer, _ allow: AndThenAllow, _ emit: AndThenHit
    ) throws {
        // VNImageRequestHandler can retain its input. Give Core Graphics its
        // own protected pixels; only the synchronous callback spans are loans.
        guard (1...32768).contains(width), (1...32768).contains(height),
              width * height <= 96_000_000, pixels.length == width * height * 4,
              let bytes = pixels.bytes, let srgb = CGColorSpace(name: CGColorSpace.sRGB),
              let provider = CGDataProvider(data: Data(bytes: bytes, count: pixels.length) as CFData),
              let image = CGImage(
                width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
                space: srgb,
                bitmapInfo: CGBitmapInfo(rawValue: CGBitmapInfo.byteOrder32Little.rawValue |
                    CGImageAlphaInfo.premultipliedFirst.rawValue),
                provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent)
        else { throw NSError(domain: VNErrorDomain, code: VNErrorCode.invalidImage.rawValue) }

        if let text = request as? VNRecognizeTextRequest {
            let supported = try text.supportedRecognitionLanguages()
            guard !text.recognitionLanguages.isEmpty, text.recognitionLanguages.allSatisfy(supported.contains)
            else { throw MissingRecognitionLanguage() }
        }
        try VNImageRequestHandler(cgImage: image, options: [:]).perform([request])
        for observation in request.results ?? [] {
            guard let detected = observation as? VNDetectedObjectObservation else { continue }
            let box = detected.boundingBox
            let bounds = ATRect(x: box.minX, y: 1 - box.maxY, width: box.width, height: box.height)
            guard allow(owner, bounds) else { continue }
            var text: String
            var words = Data()
            var version: UInt8 = 0
            if let line = observation as? VNRecognizedTextObservation {
                guard let candidate = line.topCandidates(1).first else { continue }
                text = candidate.string
            } else if let code = observation as? VNBarcodeObservation {
                text = code.payloadStringValue ?? ""
                if code.symbology == .qr, let descriptor = code.barcodeDescriptor as? CIQRCodeDescriptor {
                    version = UInt8(clamping: descriptor.symbolVersion)
                    words = descriptor.errorCorrectedPayload
                }
            } else { continue }
            text.withUTF8 { utf8 in
                words.withUnsafeBytes { data in
                    emit(owner, AndThenVisionHit(
                        text: AndThenMediaBytes(bytes: utf8.baseAddress, length: utf8.count),
                        words: AndThenMediaBytes(bytes: data.bindMemory(to: UInt8.self).baseAddress, length: data.count),
                        bounds: bounds, version: version))
                }
            }
        }
    }
}
