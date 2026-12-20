import CoreImage
import CoreML
import Foundation
import Vision

/// Public geometry is top-left, normalized, the same coordinate space as a QR preview.
struct CaptureQR: Identifiable, Equatable, Sendable {
    var payload: String
    var bounds: CGRect
    var id: CGRect { bounds }
}

protocol CaptureImageReading: Sendable {
    func recognizeText(_ prepared: RecognitionInput) async throws -> String
    func detectQR(_ prepared: RecognitionInput) async throws -> [CaptureQR]
}

extension CaptureImageReading {
    func visibleCodes(in input: RecognitionInput) async throws -> [CaptureQR] {
        try Task.checkCancellation()
        let codes = try await detectQR(input)
        try Task.checkCancellation()
        return codes.filter { !$0.payload.isEmpty && input.permits($0) }
    }

    func recognizeText(_ document: CaptureDocument) async throws -> String {
        try Task.checkCancellation()
        let text = try await recognizeText(RecognitionInput(document))
        try Task.checkCancellation()
        return text
    }
    func detectQR(_ document: CaptureDocument) async throws -> [CaptureQR] {
        try Task.checkCancellation()
        let input = try RecognitionInput(document)
        let codes = try await detectQR(input)
        try Task.checkCancellation()
        return codes.filter { input.permits($0) }
    }
}

/// This value deliberately carries no reference to the document, original bitmap or markup.
struct RecognitionInput: Sendable {
    let image: CGImage
    let masks: [CGRect]

    init(_ document: CaptureDocument) throws {
        try Task.checkCancellation()
        try self.init(image: CaptureBitmap.image(document.composite), markup: CaptureMarkup.decode(document.markup))
    }

    init(image input: CGImage, markup: CaptureMarkup) throws {
        try Task.checkCancellation()
        try CaptureBitmap.validateSize(input.captureSize)
        let rects = markup.recognitionMasks(size: input.captureSize)
        let w = CGFloat(input.width)
        let h = CGFloat(input.height)
        masks = rects.map {
            CGRect(x: $0.minX / w, y: $0.minY / h, width: $0.width / w, height: $0.height / h)
        }
        let hasAlpha: Bool
        switch input.alphaInfo {
        case .none, .noneSkipFirst, .noneSkipLast: hasAlpha = false
        default: hasAlpha = true
        }
        if rects.isEmpty && !hasAlpha {
            image = input
            return
        }
        try Task.checkCancellation()
        let frame = CGRect(origin: .zero, size: input.captureSize)
        let context = try CaptureBitmap.context(input.captureSize)
        if !rects.contains(where: { $0.contains(frame) }) { context.draw(input, in: frame) }
        try Task.checkCancellation()
        context.setShouldAntialias(false)
        context.setFillColor(CGColor(gray: 1, alpha: 1))
        for rect in rects { context.fill(rect) }
        if hasAlpha {
            let value = Self.matte(for: context)
            context.setBlendMode(.destinationOver)
            context.setFillColor(red: value, green: value, blue: value, alpha: 1)
            context.fill(frame)
        }
        guard let clean = context.makeImage() else { throw CaptureError.invalidImage }
        image = clean
    }

    // Vision sees black lettering on a transparent canvas as black on black.
    // Choose a contrasting matte from already-redacted foreground pixels.
    // Prefer gray for mixed black/white foregrounds, but avoid losing gray text.
    private static func matte(for context: CGContext) -> CGFloat {
        guard let bytes = context.data else { return 0.5 }
        var dark = 0, middle = 0, light = 0
        for y in stride(from: 0, to: context.height, by: max(1, context.height / 48)) {
            let row = bytes.advanced(by: y * context.bytesPerRow).assumingMemoryBound(to: UInt8.self)
            for x in stride(from: 0, to: context.width, by: max(1, context.width / 64)) {
                let i = x * 4, alpha = Int(row[i + 3])
                if alpha == 0 { continue }
                let total = Int(row[i]) + Int(row[i + 1]) + Int(row[i + 2])
                if total <= alpha { dark += 1 }
                else if total >= 2 * alpha { light += 1 }
                else { middle += 1 }
            }
        }
        if middle <= min(dark, light) { return 0.5 }
        return light > dark ? 0 : 1
    }

    fileprivate var fullyMasked: Bool {
        masks.contains { $0.contains(CGRect(x: 0, y: 0, width: 1, height: 1)) }
    }

    /// Recheck supplied results and alternative readers against the visible
    /// image. Even an existence hint must not disclose a covered code.
    func permits(_ code: CaptureQR) -> Bool {
        let box = code.bounds
        guard !box.isInfinite, box.size.width > 0, box.size.height > 0,
              box.minX.isFinite, box.maxX.isFinite, box.minY.isFinite, box.maxY.isFinite else { return masks.isEmpty }
        let vision = CGRect(x: box.minX, y: 1 - box.maxY, width: box.width, height: box.height)
        if !masks.isEmpty && !CGRect(x: 0, y: 0, width: 1, height: 1).contains(vision) { return false }
        return permits(vision)
    }

    func permits(_ box: CGRect, text: Bool = false) -> Bool {
        if masks.isEmpty { return true }
        guard box.size.width > 0, box.size.height > 0,
              box.minX >= 0, box.minY >= 0, box.maxX <= 1, box.maxY <= 1 else { return false }
        // Vision estimates a QR boundary from the finders. The estimate can
        // miss the outermost pixels, even when the payload is fully recovered.
        // Allow two pixels or half a module of a version 1 (21×21) symbol
        // on each edge, including when rechecking supplied positions.
        let dx = max(2 / CGFloat(image.width), box.width / (2 * 21))
        let dy = max(2 / CGFloat(image.height), box.height / (2 * 21))
        let area = text ? box : box.insetBy(dx: -dx, dy: -dy)
        return !masks.contains { $0.intersects(area) }
    }
}

struct VisionImageReader: CaptureImageReading {
    var fast = false
    var languages = ["zh-Hans", "zh-Hant", "en-US"]
    private func perform(_ request: VNRequest, on image: CGImage) async throws {
        try await withTaskCancellationHandler {
            try Task.checkCancellation()
            do {
                try VNImageRequestHandler(cgImage: image, options: [:]).perform([request])
            } catch {
                // Vision reports cancellation with its own error domain.
                try Task.checkCancellation()
                throw error
            }
            try Task.checkCancellation()
        } onCancel: {
            request.cancel()
        }
    }

    /// Keep preference order, but give Vision its own spelling of each tag.
    /// Vision reports "en-US" in its supported list and "en_US" by default.
    func availableLanguages(in supported: [String]) -> [String] {
        func normalized(_ tag: String) -> String {
            tag.replacingOccurrences(of: "_", with: "-").lowercased()
        }
        return languages.compactMap { desired in
            let key = normalized(desired)
            return supported.first { normalized($0) == key }
        }
    }

    private struct MissingRecognitionLanguage: LocalizedError {
        var errorDescription: String? { String(localized: "当前 OCR 模式不再支持所选语言，请在「设置」的「高级」面板检查识别模式。") }
    }

    func recognizeText(_ prepared: RecognitionInput) async throws -> String {
        try Task.checkCancellation()
        if prepared.fullyMasked { return "" }
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = fast ? .fast : .accurate
        request.usesLanguageCorrection = true
        let supported = try request.supportedRecognitionLanguages()
        if !languages.isEmpty {
            let available = availableLanguages(in: supported)
            guard !available.isEmpty else { throw MissingRecognitionLanguage() }
            request.recognitionLanguages = available
        }
        #if DEBUG
        // Hosted macOS runners may not expose a usable GPU or Neural Engine.
        // Exercise real Vision OCR there without changing release inference.
        if ProcessInfo.processInfo.environment["ANDTHEN_TEST_OCR_CPU"] == "1" {
            for (stage, devices) in try request.supportedComputeStageDevices {
                for case .cpu(let cpu) in devices {
                    request.setComputeDevice(.cpu(cpu), for: stage)
                }
            }
        }
        #endif
        try await perform(request, on: prepared.image)
        return (request.results ?? []).filter { prepared.permits($0.boundingBox, text: true) }
            .compactMap { $0.topCandidates(1).first?.string }.joined(separator: "\n")
    }

    private func locateCodes(in image: CGImage) async throws -> [VNBarcodeObservation] {
        let request = VNDetectBarcodesRequest()
        request.symbologies = [.qr, .microQR]
        try await perform(request, on: image)
        return request.results ?? []
    }

    func detectQR(_ prepared: RecognitionInput) async throws -> [CaptureQR] {
        try Task.checkCancellation()
        if prepared.fullyMasked { return [] }
        var observations = try await locateCodes(in: prepared.image)
        var mapping = CGAffineTransform.identity
        if observations.isEmpty, prepared.masks.isEmpty, let retry = QRRetry(prepared.image) {
            observations = try await locateCodes(in: retry.image)
            mapping = retry.mapping
        }
        let unit = CGRect(x: 0, y: 0, width: 1, height: 1)
        var codes: [CaptureQR] = []
        var unreadable = false
        func append(_ result: VNBarcodeObservation, box: CGRect) {
            guard prepared.permits(box) else { return }
            let area = box.intersection(unit)
            guard !area.isEmpty else { return }
            guard let text = result.qrText, !text.isEmpty else {
                unreadable = true
                return
            }
            let bounds = CGRect(x: area.minX, y: 1 - area.maxY, width: area.width, height: area.height)
            let center = CGPoint(x: bounds.midX, y: bounds.midY)
            guard !codes.contains(where: {
                $0.bounds.contains(center) && bounds.contains(CGPoint(x: $0.bounds.midX, y: $0.bounds.midY))
            }) else { return }
            codes.append(CaptureQR(payload: text, bounds: bounds))
        }
        for result in observations { append(result, box: result.boundingBox.applying(mapping)) }

        // The whole-frame pass can miss small symbols on a Retina desktop,
        // even when a larger code in the same image decoded successfully.
        let image = prepared.image
        let w = CGFloat(image.width), h = CGFloat(image.height)
        for tile in Self.searchTiles(width: image.width, height: image.height) {
            try Task.checkCancellation()
            guard let crop = image.cropping(to: tile) else { continue }
            for result in try await locateCodes(in: crop) {
                let b = result.boundingBox
                // Reject partial symbols on artificial seams. Each tile has
                // enough overlap to cover a small symbol in a neighboring tile.
                let pixels = CGRect(x: b.minX * tile.width, y: (1 - b.maxY) * tile.height,
                                    width: b.width * tile.width, height: b.height * tile.height)
                guard max(pixels.width, pixels.height) <= 128,
                      tile.minX == 0 || pixels.minX > 2, tile.maxX == w || pixels.maxX < tile.width - 2,
                      tile.minY == 0 || pixels.minY > 2, tile.maxY == h || pixels.maxY < tile.height - 2
                else { continue }
                append(result, box: CGRect(x: (tile.minX + pixels.minX) / w, y: (h - tile.minY - pixels.maxY) / h,
                                           width: pixels.width / w, height: pixels.height / h))
            }
        }
        try Task.checkCancellation()
        if unreadable && codes.isEmpty { throw CaptureError.unreadableQR }
        return codes.sorted { a, b in
            a.bounds.minY == b.bounds.minY ? a.bounds.minX < b.bounds.minX : a.bounds.minY < b.bounds.minY
        }
    }

    private static func searchTiles(width: Int, height: Int) -> [CGRect] {
        guard max(width, height) > 2048 else { return [] }
        let span = 1536
        let rows = (height + span - 1) / span, columns = (width + span - 1) / span
        let frame = CGRect(x: 0, y: 0, width: width, height: height)
        var tiles: [CGRect] = []
        for row in 0..<rows {
            for column in 0..<columns {
                let x = column * width / columns, y = row * height / rows
                let rect = CGRect(x: x, y: y, width: (column + 1) * width / columns - x,
                                  height: (row + 1) * height / rows - y)
                // A 128 px symbol centered on a seam has 16 px of quiet zone.
                tiles.append(rect.insetBy(dx: -80, dy: -80).intersection(frame))
            }
        }
        return tiles
    }
}

private extension VNBarcodeObservation {
    var qrText: String? {
        // Vision's string accessor strips a leading BOM and stops at NUL.
        // For a single byte-mode segment use the descriptor's complete UTF-8
        // bytes. Leave ECI, numeric, mixed-mode and legacy encodings to Vision.
        guard symbology == .qr, let descriptor = barcodeDescriptor as? CIQRCodeDescriptor,
              (1...40).contains(descriptor.symbolVersion) else { return payloadStringValue }
        let words = [UInt8](descriptor.errorCorrectedPayload)
        let countBytes = descriptor.symbolVersion < 10 ? 1 : 2
        guard words.count > countBytes, words[0] >> 4 == 4 else { return payloadStringValue }
        // The four-bit mode indicator shifts both count and content by a
        // nibble. A zero mode at the end confirms there is no second segment.
        func octet(_ i: Int) -> UInt8 { (words[i] << 4) | (words[i + 1] >> 4) }
        let count = (0..<countBytes).reduce(0) { ($0 << 8) | Int(octet($1)) }
        let end = countBytes + count
        guard end < words.count, words[end] & 0x0f == 0 else { return payloadStringValue }
        let bytes = (countBytes..<end).map(octet)
        if let string = String(validating: bytes, as: UTF8.self) { return string }
        // A truncated string before a binary suffix could look like a URL.
        return bytes.contains(0) ? nil : payloadStringValue
    }
}

/// Dense QR images may fail at both one pixel per module and very large
/// scales. Retry only standalone grayscale codes with two top finder patterns.
/// Keep whole modules and a quiet zone, and map Vision's normalized lower-left
/// coordinates back to the original canvas before publishing any result.
private struct QRRetry {
    let image: CGImage
    let mapping: CGAffineTransform

    init?(_ input: CGImage) {
        let size = input.width
        guard size == input.height, (128...4096).contains(size),
              input.colorSpace?.model == .monochrome, input.bitsPerComponent == 8, input.bitsPerPixel == 8,
              input.bytesPerRow >= size,
              let data = input.dataProvider?.data, input.bytesPerRow <= CFDataGetLength(data) / size,
              let pixels = CFDataGetBytePtr(data) else { return nil }
        var top = 0
        while top < size, memchr(pixels.advanced(by: top * input.bytesPerRow), 0, size) == nil { top += 1 }
        guard top < size, !Task.isCancelled else { return nil }
        let row = UnsafeBufferPointer(start: pixels.advanced(by: top * input.bytesPerRow), count: size)
        guard let left = row.firstIndex(of: 0), let right = row.lastIndex(of: 0) else { return nil }
        let side = right - left + 1
        let finder = row[left...].prefix(while: { $0 == 0 }).count
        guard finder >= 7, finder % 7 == 0,
              row[...right].reversed().prefix(while: { $0 == 0 }).count == finder else { return nil }
        let module = finder / 7
        let modules = side / module
        let bottom = size - top - side
        guard side % module == 0, (21...177).contains(modules), (modules - 21) % 4 == 0,
              bottom >= 0, abs(left - (size - right - 1)) <= 1, abs(top - bottom) <= 1 else { return nil }

        let canvas = 1024
        let extent = modules * (canvas / (modules + 8))
        let margin = (canvas - extent) / 2
        guard canvas != size || extent != side,
              let code = input.cropping(to: CGRect(x: left, y: top, width: side, height: side)),
              let context = CGContext(data: nil, width: canvas, height: canvas, bitsPerComponent: 8,
                                      bytesPerRow: 0, space: CGColorSpaceCreateDeviceGray(),
                                      bitmapInfo: CGImageAlphaInfo.none.rawValue)
        else { return nil }
        context.interpolationQuality = .none
        context.setShouldAntialias(false)
        context.setFillColor(gray: 1, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: canvas, height: canvas))
        context.draw(code, in: CGRect(x: margin, y: margin, width: extent, height: extent))
        guard let normalized = context.makeImage() else { return nil }
        image = normalized
        let ratio = CGFloat(side) / CGFloat(extent)
        let scale = ratio * CGFloat(canvas) / CGFloat(size)
        mapping = CGAffineTransform(a: scale, b: 0, c: 0, d: scale,
                                    tx: (CGFloat(left) - CGFloat(margin) * ratio) / CGFloat(size),
                                    ty: (CGFloat(bottom) - CGFloat(margin) * ratio) / CGFloat(size))
    }
}
