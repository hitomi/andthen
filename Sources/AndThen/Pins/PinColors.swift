import Accelerate
import Foundation
import CoreGraphics
import ColorSync
import Synchronization

struct PinSample: Codable, Hashable {
    var x: Int
    var y: Int
}

enum PinEffect: String, Codable { case original, gray, proof }
enum PinColorFormat: String, Codable { case hex = "HEX", rgb = "RGB" }

struct PinSampling: Codable {
    var points: [PinSample] = []
    var selected = 0
    var visible = true
    var original = false
    var automatic = false
    var format: PinColorFormat = .hex
    var region: CGRect?
    var labelPalette = false
    var effect: PinEffect = .original
    var profile: URL?
}

enum PinColorError: LocalizedError {
    case profile
    var errorDescription: String? { "目标 ICC 配置缺失或不适用，已恢复原色。请重新选择配置。" }
}

protocol PinColorAdapter: Sendable {
    var preservesAlpha: Bool { get }
    func preview(_ source: CGImage, settings: PinSampling) throws -> CGImage
}

extension PinColorAdapter {
    var preservesAlpha: Bool { false }

    func raster(_ source: CGImage, settings: PinSampling, markup: Data?) throws -> PinRaster {
        try Task.checkCancellation()
        let masks = try CaptureMarkup.decode(markup).masks(size: source.captureSize)
        let pixels = settings.original ? source : try preview(source, settings: settings)
        return try PinRaster(image: pixels, masks: masks, source: source, preservesAlpha: preservesAlpha)
    }
}

/// A PNG can store its RGB channels independently of coverage. Converting it
/// through 8-bit premultiplied RGBA would reduce a 1/255 opaque pixel to just
/// one bit per channel. Keep straight alpha throughout conversion and sampling.
private final class PinPixels {
    let buffer: vImage_Buffer
    private let format: vImage_CGImageFormat

    init(_ image: CGImage, space: CGColorSpace = CaptureBitmap.sRGB, empty: Bool = false) throws {
        try CaptureBitmap.validateSize(image.captureSize)
        let bits = (space.numberOfComponents + 1) * 8
        guard let format = vImage_CGImageFormat(bitsPerComponent: 8, bitsPerPixel: bits, colorSpace: space,
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue)) else { throw CaptureError.invalidImage }
        self.format = format
        buffer = try empty ? vImage_Buffer(size: image.captureSize, bitsPerPixel: UInt32(bits))
                           : vImage_Buffer(cgImage: image, format: format)
    }

    deinit { buffer.free() }

    func image() throws -> CGImage {
        try Task.checkCancellation()
        return try buffer.createCGImage(format: format)
    }
}

/// The proofing sequence runs from the image profile through the target device
/// and back to sRGB. AppKit handles the final conversion to the active display.
struct PinColorSync: PinColorAdapter {
    let preservesAlpha = true

    // The same interpretation applies if a preview conversion fails.
    static func originalPreview(_ image: CGImage) -> CGImage {
        guard image.colorSpace == CGColorSpaceCreateDeviceRGB() else { return image }
        return image.copy(colorSpace: CaptureBitmap.sRGB) ?? image
    }

    func preview(_ source: CGImage, settings: PinSampling) throws -> CGImage {
        try Task.checkCancellation()
        switch settings.effect {
        case .original:
            // Untagged RGB channels are interpreted as sRGB, without
            // changing the editable image or assigning a device profile.
            return Self.originalPreview(source)
        case .gray:
            guard let gray = CGColorSpace(name: CGColorSpace.genericGrayGamma2_2)
            else { throw CaptureError.invalidImage }
            return try PinPixels(source, space: gray).image()
        case .proof:
            guard let target = settings.profile else { throw PinColorError.profile }
            return try proof(source, profile: target)
        }
    }

    private func proof(_ image: CGImage, profile: URL) throws -> CGImage {
        // Restored windows may reference removed profiles. Validate the local
        // device profile before allocating either full-size conversion buffer.
        guard profile.isFileURL, profile.host?.isEmpty != false || profile.host == "localhost",
              (try? profile.resourceValues(forKeys: [.isRegularFileKey]))?.isRegularFile == true,
              let target = try? Data(contentsOf: profile, options: .mappedIfSafe),
              Self.isProofProfile(target),
              let targetICC = ColorSyncProfileCreate(target as CFData, nil)?.takeRetainedValue()
        else { throw PinColorError.profile }
        try Task.checkCancellation()
        // Expand indexed pixels in their palette's own space. Clipping a P3
        // palette or a CMYK separation to sRGB first changes the print proof.
        let embedded = image.colorSpace?.baseColorSpace ?? image.colorSpace
        let space: CGColorSpace
        if let embedded, (embedded.model == .rgb && embedded != CGColorSpaceCreateDeviceRGB())
            || (embedded.model == .cmyk && embedded != CGColorSpaceCreateDeviceCMYK()) {
            space = embedded
        } else { space = CaptureBitmap.sRGB }
        guard let sourceData = space.copyICCData(), let resultData = CaptureBitmap.sRGB.copyICCData(),
              let sourceICC = ColorSyncProfileCreate(sourceData, nil)?.takeRetainedValue(),
              let resultICC = ColorSyncProfileCreate(resultData, nil)?.takeRetainedValue()
        else { throw PinColorError.profile }

        func stage(_ icc: ColorSyncProfile, _ tag: Unmanaged<CFString>, _ intent: Unmanaged<CFString>) -> NSDictionary {
            [
                kColorSyncProfile.takeUnretainedValue() as String: icc,
                kColorSyncTransformTag.takeUnretainedValue() as String: tag.takeUnretainedValue(),
                kColorSyncRenderingIntent.takeUnretainedValue() as String: intent.takeUnretainedValue()
            ]
        }
        let separation = [
            stage(sourceICC, kColorSyncTransformDeviceToPCS, kColorSyncRenderingIntentRelative),
            stage(targetICC, kColorSyncTransformPCSToDevice, kColorSyncRenderingIntentRelative)
        ]
        let simulation = [
            stage(targetICC, kColorSyncTransformDeviceToPCS, kColorSyncRenderingIntentAbsolute),
            stage(resultICC, kColorSyncTransformPCSToDevice, kColorSyncRenderingIntentAbsolute)
        ]
        func convert(_ stages: [NSDictionary], from input: PinPixels, to output: PinPixels) throws {
            try Task.checkCancellation()
            let layout = kColorSyncAlphaLast.rawValue
            defer { withExtendedLifetime((input, output)) {} }
            guard let transform = ColorSyncTransformCreate(stages as CFArray, nil)?.takeRetainedValue(),
                  ColorSyncTransformConvert(transform, image.width, image.height,
                                            output.buffer.data, kColorSync8BitInteger, layout, output.buffer.rowBytes,
                                            input.buffer.data, kColorSync8BitInteger, layout, input.buffer.rowBytes, nil)
            else { throw PinColorError.profile }
        }
        let output = try PinPixels(image, empty: true)
        let input = try PinPixels(image, space: space)
        if space.model == .cmyk, let gray = CGColorSpace(iccData: target as CFData), gray.model == .monochrome {
            // ColorSync can return success but produce black for every patch
            // when it fuses a CMYK → gray → RGB transform. Keep both intents.
            let device = try PinPixels(image, space: gray, empty: true)
            try convert(separation, from: input, to: device)
            try convert(simulation, from: device, to: output)
        } else {
            try convert(separation + simulation, from: input, to: output)
        }
        return try output.image()
    }

    // ColorSync also accepts Lab/XYZ color-space profiles, which cannot
    // simulate a device. ICC header bytes 12...15 identify the device class.
    fileprivate static func isProofProfile(_ header: Data) -> Bool {
        header.count >= 128 && header[36..<40].elementsEqual("acsp".utf8)
            && (header[12..<16].elementsEqual("mntr".utf8) || header[12..<16].elementsEqual("prtr".utf8))
    }

    private static let profileList = PinProfileList(folders: [
        URL(fileURLWithPath: "/System/Library/ColorSync/Profiles"),
        URL(fileURLWithPath: "/Library/ColorSync/Profiles"),
        URL(fileURLWithPath: NSHomeDirectory() + "/Library/ColorSync/Profiles")
    ])
    static var installed: [URL] { profileList.profiles() }
}

/// Share menu discovery across pins. Never cache the profile data used for
/// rendering; previews must notice deletion or replacement immediately.
final class PinProfileList: Sendable {
    private let folders: [URL]
    private let cache = Mutex<(until: ContinuousClock.Instant, urls: [URL])?>(nil)

    init(folders: [URL]) { self.folders = folders }

    func profiles(at now: ContinuousClock.Instant = .now) -> [URL] {
        cache.withLock { current in
            if let current, current.until > now { return current.urls }
            let files = folders.flatMap {
                (try? FileManager.default.contentsOfDirectory(at: $0, includingPropertiesForKeys: [.isRegularFileKey])) ?? []
            }.filter { url in
                guard ["icc", "icm"].contains(url.pathExtension.lowercased()),
                      (try? url.resourceValues(forKeys: [.isRegularFileKey]))?.isRegularFile == true,
                      let file = try? FileHandle(forReadingFrom: url) else { return false }
                defer { try? file.close() }
                guard let header = try? file.read(upToCount: 128) else { return false }
                return PinColorSync.isProofProfile(header)
            }.sorted { $0.lastPathComponent.localizedStandardCompare($1.lastPathComponent) == .orderedAscending }
            current = (now.advanced(by: .seconds(30)), files)
            return files
        }
    }
}

/// This sRGB buffer contains only retrievable pixels. Neither the magnifier
/// nor the palette ever receives the unmasked editable image.
final class PinRaster: @unchecked Sendable {
    private let pixels: PinPixels
    let width: Int
    let height: Int

    init(image: CGImage, masks: [CGRect], source: CGImage? = nil, preservesAlpha: Bool = false) throws {
        try Task.checkCancellation()
        if let source, image.captureSize != source.captureSize { throw CaptureError.invalidImage }
        width = image.width
        height = image.height
        pixels = try PinPixels(image)
        try Task.checkCancellation()
        let buffer = pixels.buffer
        let frame = CGRect(origin: .zero, size: image.captureSize)
        // Filters that flatten their output must not turn transparent gaps
        // into sample points. Native 8-bit filters preserve alpha directly.
        let original = source ?? image
        if original.bitsPerComponent == 16, !original.bitmapInfo.contains(.floatComponents),
           [.first, .last, .premultipliedFirst, .premultipliedLast].contains(original.alphaInfo) {
            try Self.restoreCoverage(original, buffer: buffer, preserve: preservesAlpha || original === image)
        } else if !preservesAlpha, let source, image !== source {
            guard let coverage = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8,
                bytesPerRow: 0, space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.alphaOnly.rawValue),
                let alpha = coverage.data else { throw CaptureError.invalidImage }
            coverage.draw(source, in: frame)
            for y in 0..<height {
                try Task.checkCancellation()
                let row = alpha.advanced(by: y * coverage.bytesPerRow).assumingMemoryBound(to: UInt8.self)
                let dst = buffer.data.advanced(by: y * buffer.rowBytes).assumingMemoryBound(to: UInt32.self)
                for x in 0..<width where row[x] == 0 { dst[x] = 0 }
            }
        }
        // Source rectangles use bottom-left coordinates. The vImage buffer is top-down.
        for mask in masks {
            try Task.checkCancellation()
            let rect = mask.integral.intersection(frame)
            guard !rect.isEmpty else { continue }
            for y in (height - Int(rect.maxY))..<(height - Int(rect.minY)) {
                memset(buffer.data.advanced(by: y * buffer.rowBytes + Int(rect.minX) * 4), 0, Int(rect.width) * 4)
            }
        }
    }

    // At 16 bits, alpha 1...128 rounds to zero in the straight 8-bit sample
    // buffer. Recover the distinction from the source before clearing masks.
    // Limit each temporary gray/alpha strip to a million pixels.
    private static func restoreCoverage(_ source: CGImage, buffer: vImage_Buffer, preserve: Bool) throws {
        let flags = CGBitmapInfo.byteOrder16Little.rawValue | CGImageAlphaInfo.last.rawValue
        guard let format = vImage_CGImageFormat(bitsPerComponent: 16, bitsPerPixel: 32,
            colorSpace: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGBitmapInfo(rawValue: flags))
        else { throw CaptureError.invalidImage }
        let rows = max(1, 1_000_000 / source.width)
        for start in stride(from: 0, to: source.height, by: rows) {
            try Task.checkCancellation()
            let count = min(rows, source.height - start)
            let rect = CGRect(x: 0, y: start, width: source.width, height: count)
            guard let strip = source.cropping(to: rect) else { throw CaptureError.invalidImage }
            let coverage = try vImage_Buffer(cgImage: strip, format: format)
            defer { coverage.free() }
            for y in 0..<count {
                let alpha = coverage.data.advanced(by: y * coverage.rowBytes).assumingMemoryBound(to: UInt16.self)
                let dst = buffer.data.advanced(by: (start + y) * buffer.rowBytes).assumingMemoryBound(to: UInt8.self)
                for x in 0..<source.width {
                    if alpha[2 * x + 1] == 0 { dst[4 * x + 3] = 0 }
                    else if preserve && dst[4 * x + 3] == 0 { dst[4 * x + 3] = 1 }
                }
            }
        }
    }

    func color(at point: PinSample) -> CaptureColor? {
        guard point.x >= 0, point.x < width, point.y >= 0, point.y < height, let data = pixels.buffer.data else { return nil }
        let p = data.advanced(by: point.y * pixels.buffer.rowBytes + point.x * 4).assumingMemoryBound(to: UInt8.self)
        return Self.decode(p)
    }

    private static func decode(_ p: UnsafePointer<UInt8>) -> CaptureColor? {
        guard p[3] > 0 else { return nil }
        let scale = 1 / CGFloat(255)
        return CaptureColor(red: CGFloat(p[0]) * scale, green: CGFloat(p[1]) * scale, blue: CGFloat(p[2]) * scale)
    }

    // Pixels use a top-left origin. AppKit points (both view and screen) use
    // a bottom-left origin, independently of either display's backing scale.
    func point(_ sample: PinSample, in bounds: CGRect) -> CGPoint {
        CGPoint(x: bounds.minX + (CGFloat(sample.x) + 0.5) * bounds.width / CGFloat(width),
                y: bounds.maxY - (CGFloat(sample.y) + 0.5) * bounds.height / CGFloat(height))
    }

    func pixel(at point: CGPoint, in bounds: CGRect) -> PinSample {
        func index(_ offset: CGFloat, span: CGFloat, count: Int) -> Int {
            guard span > 0, offset > 0 else { return 0 }
            guard offset < span else { return count - 1 }
            return min(count - 1, Int(offset / span * CGFloat(count)))
        }
        return PinSample(x: index(point.x - bounds.minX, span: bounds.width, count: width),
                         y: index(bounds.maxY - point.y, span: bounds.height, count: height))
    }

    func marker(at p: CGPoint, in bounds: CGRect, sampling: PinSampling) -> (index: Int, offset: CGPoint)? {
        guard sampling.visible else { return nil }
        var closest: (index: Int, offset: CGPoint)?
        var distance: CGFloat = 10
        for index in sampling.points.indices.reversed() {
            let center = point(sampling.points[index], in: bounds)
            let offset = CGPoint(x: center.x - p.x, y: center.y - p.y)
            let d = hypot(offset.x, offset.y)
            if d < distance || d == distance && (closest == nil || index == sampling.selected) {
                closest = (index, offset)
                distance = d
            }
        }
        return closest
    }

    func palette(in area: CGRect? = nil, limit: Int = 6) -> [CaptureColor] {
        if let area, area.isEmpty || !area.width.isFinite || !area.height.isFinite
            || !area.origin.x.isFinite || !area.origin.y.isFinite { return [] }
        let frame = CGRect(x: 0, y: 0, width: width, height: height)
        let rect = (area?.integral ?? frame).intersection(frame)
        guard !rect.isEmpty, limit > 0, !Task.isCancelled, let data = pixels.buffer.data else { return [] }
        // Bound the number of bins used for clustering, including for photos.
        struct Group {
            var count = 0
            var red: CGFloat = 0, green: CGFloat = 0, blue: CGFloat = 0
            mutating func add(_ color: CaptureColor, count n: Int = 1) {
                count += n
                red += color.red * CGFloat(n)
                green += color.green * CGFloat(n)
                blue += color.blue * CGFloat(n)
            }
            var average: CaptureColor {
                let n = CGFloat(max(count, 1))
                return CaptureColor(red: red / n, green: green / n, blue: blue / n)
            }
        }
        var histogram = [Int: Group]()
        let rowBytes = pixels.buffer.rowBytes
        let start = data.advanced(by: Int(rect.minY) * rowBytes + Int(rect.minX) * 4)
        let columns = Int(rect.width), rows = Int(rect.height)
        let count = columns * rows, samples = min(count, 25_000)
        var exact = true
        func bin(_ color: CaptureColor, weight: Int) {
            let key = Int(color.red * 31) << 10 | Int(color.green * 31) << 5 | Int(color.blue * 31)
            histogram[key, default: Group()].add(color, count: weight)
        }
        func add(_ pixel: UnsafeRawPointer, weight: Int) {
            let bytes = pixel.assumingMemoryBound(to: UInt8.self)
            guard let color = Self.decode(bytes) else { return }
            // Cluster small palettes in full RGB. Quantizing as soon as there
            // is one extra swatch can turn several close shades into one.
            guard exact else { return bin(color, weight: weight) }
            let key = Int(bytes[0]) << 16 | Int(bytes[1]) << 8 | Int(bytes[2])
            histogram[key, default: Group()].add(color, count: weight)
            if histogram.count > max(64, limit) {
                exact = false
                let swatches = histogram
                histogram = [:]
                for key in swatches.keys.sorted() {
                    if let group = swatches[key] { bin(group.average, weight: group.count) }
                }
            }
        }

        // As in color(at:), coverage determines whether a pixel participates,
        // not its weight. Alpha gradients and invisible RGB must not fragment
        // a flat run and force the approximate photo path.
        @inline(__always) func sampleKey(_ word: UInt32) -> UInt32 {
            let rgba = UInt32(littleEndian: word)
            return rgba >> 24 == 0 ? .max : rgba & 0x00ff_ffff
        }

        // A repeated pattern can have millions of runs but only two colors.
        // Batch weights by RGB before touching the histogram. A collision
        // flushes the old color with its exact count, never a blended value.
        func collectRuns(bounded: Bool) -> Bool {
            var cache = Array(repeating: (key: UInt32.max, pixel: start, count: 0), count: 256)
            var row = 0
            while row < rows {
                if Task.isCancelled { return false }
                let base = start.advanced(by: row * rowBytes)
                let firstRow = row
                row += 1
                while row < rows && memcmp(base, start.advanced(by: row * rowBytes), columns * 4) == 0 {
                    if row % 64 == 0 && Task.isCancelled { return false }
                    row += 1
                }
                let words = base.assumingMemoryBound(to: UInt32.self)
                var x = 0
                while x < columns {
                    let first = x
                    let value = sampleKey(words[x])
                    x += 1
                    while x < columns && sampleKey(words[x]) == value { x += 1 }
                    if value == .max { continue }
                    let weight = (row - firstRow) * (x - first)
                    let slot = Int((value &* 2_654_435_761) >> 24)
                    if cache[slot].key == value {
                        cache[slot].count += weight
                    } else {
                        let old = cache[slot]
                        if old.count > 0 {
                            add(old.pixel, weight: old.count)
                            if bounded && !exact { return false }
                        }
                        cache[slot] = (value, base.advanced(by: first * 4), weight)
                    }
                }
            }
            for entry in cache where entry.count > 0 {
                add(entry.pixel, weight: entry.count)
                if bounded && !exact { return false }
            }
            return true
        }

        if !collectRuns(bounded: count > samples) {
            guard !Task.isCancelled else { return [] }
            exact = true
            histogram.removeAll(keepingCapacity: true)
            // Sample one deterministic position per equal-area interval. A fixed
            // grid can see only blue in an image made of 1 blue + 2 red columns.
            var seed: UInt32 = 173
            var visible = 0
            for i in 0..<samples {
                if i % 512 == 0 && Task.isCancelled { return [] }
                let first = i * count / samples, span = (i + 1) * count / samples - first
                seed = seed &* 1_664_525 &+ 1_013_904_223
                let index = first + Int((UInt64(seed) * UInt64(span)) >> 32)
                let p = start.advanced(by: index / columns * rowBytes + index % columns * 4)
                if p.load(fromByteOffset: 3, as: UInt8.self) > 0 {
                    add(p, weight: span)
                    visible += 1
                }
            }
            // Sparse drawings and heavily masked crops can miss every probe.
            if visible < 64 {
                exact = true
                histogram.removeAll(keepingCapacity: true)
                guard collectRuns(bounded: false) else { return [] }
            }
        }
        let bins = histogram.sorted {
            $0.value.count == $1.value.count ? $0.key < $1.key : $0.value.count > $1.value.count
        }.map { ($0.value.average, $0.value.count) }
        if exact {
            // ColorSync can dither a solid fill by one level per channel.
            // Use its most common actual sample rather than creating a new RGB.
            var swatches: [(CaptureColor, Int)] = []
            for (color, count) in bins {
                if let i = swatches.firstIndex(where: { existing, _ in
                    abs(existing.red - color.red) < 1.5 / 255 && abs(existing.green - color.green) < 1.5 / 255
                        && abs(existing.blue - color.blue) < 1.5 / 255
                }) {
                    swatches[i].1 += count
                } else { swatches.append((color, count)) }
            }
            // Count distinct swatches after consolidating one-level dither,
            // so a few noisy channels cannot occupy multiple palette slots.
            if swatches.count <= limit { return swatches.sorted { $0.1 > $1.1 }.map(\.0) }
        }
        guard let first = bins.first else { return [] }
        func distance(_ a: CaptureColor, _ b: CaptureColor) -> CGFloat {
            let r = a.red-b.red, g = a.green-b.green, b = a.blue-b.blue
            return r*r + g*g + b*b
        }
        var centers = [first.0]
        var nearest = Array(repeating: CGFloat.infinity, count: bins.count)
        while centers.count < min(limit, bins.count) {
            if Task.isCancelled { return [] }
            var best: CGFloat = 0, next: CaptureColor?
            let last = centers[centers.count - 1]
            for i in bins.indices {
                let (color, count) = bins[i]
                nearest[i] = min(nearest[i], distance(color, last))
                let score = nearest[i] * CGFloat(count).squareRoot()
                if score > best { best = score; next = color }
            }
            guard let next, best > 0 else { break }
            centers.append(next)
        }
        var groups = [Group]()
        for _ in 0..<5 {
            if Task.isCancelled { return [] }
            groups = Array(repeating: Group(), count: centers.count)
            for (color, count) in bins {
                var nearest = 0, best = CGFloat.infinity
                for i in centers.indices {
                    let d = distance(color, centers[i])
                    if d < best { best = d; nearest = i }
                }
                groups[nearest].add(color, count: count)
            }
            let updated = groups.filter { $0.count > 0 }.map(\.average)
            if updated == centers { break }
            centers = updated
        }
        return groups.filter { $0.count > 0 }.sorted { $0.count > $1.count }.map(\.average)
    }
}

extension CaptureColor {
    func pinString(_ format: PinColorFormat) -> String {
        format == .hex ? hex : "rgb(" + bytes.map(String.init).joined(separator: ", ") + ")"
    }
}
