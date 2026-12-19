import AppKit
import Foundation

enum ContentSuggestion: Equatable {
    case link(URL)
    case mail(URL)
    case rgb(String)
    case script(UUID)
    case time(Date)
    var destination: URL? {
        switch self {
        case .link(let url), .mail(let url): return url
        default: return nil
        }
    }
    static func hexColor(_ text: String) -> NSColor? {
        guard text.utf8.count == 7, text.first == "#", text.dropFirst().allSatisfy(\.isHexDigit),
            let n = Int(text.dropFirst(), radix: 16)
        else {
            return nil
        }
        return NSColor(
            srgbRed: CGFloat(n >> 16) / 255, green: CGFloat(n >> 8 & 255) / 255, blue: CGFloat(n & 255) / 255,
            alpha: 1)
    }
    static func timestampPreview(_ date: Date, source: String) -> String {
        let format = Date.FormatStyle().year().month(.twoDigits).day(.twoDigits).hour()
            .minute(.twoDigits).second(.twoDigits)
        if source.utf8.count == 13 {
            // Conversion between the Unix and Foundation epochs can leave a
            // millisecond just below the formatter's truncation boundary.
            let step = max(date.timeIntervalSinceReferenceDate.ulp, date.timeIntervalSince1970.ulp)
            let precise = date.addingTimeInterval(step)
            return precise.formatted(format.secondFraction(.fractional(3)).timeZone()) + String(localized: " · 毫秒")
        }
        return date.formatted(format.timeZone()) + String(localized: " · 秒")
    }

    static func detect(_ text: String) -> Self? {
        let size = text.utf8.count
        guard size > 0, size < 1_000_000 else { return nil }
        if let c = hexColor(text) {
            return .rgb(
                "rgb(\(Int(round(c.redComponent * 255))), \(Int(round(c.greenComponent * 255))), \(Int(round(c.blueComponent * 255))))"
            )
        }
        if let url = SafeLink.url(text) { return .link(url) }
        if size <= 254, let url = email(text) { return .mail(url) }
        if (size == 10 || size == 13), text.utf8.allSatisfy({ (48...57).contains($0) }), let time = Double(text) {
            return .time(Date(timeIntervalSince1970: size == 10 ? time : time / 1000))
        }
        var input = text
        let json = input.withUTF8 { bytes -> Bool? in
            var probe = JSONProbe(bytes: bytes)
            return probe.isContainer()
        }
        if let json { return json ? .script(UserScript.formatJSON.id) : nil }
        if isBase64Text(text) { return .script(UserScript.decodeBase64.id) }
        return nil
    }

    private static func email(_ text: String) -> URL? {
        guard let at = text.firstIndex(of: "@"), text[..<at].utf8.count <= 64,
              !text.hasPrefix("."), !text[..<at].hasSuffix("."), !text.contains(".."),
              text.range(of: #"\A[\p{L}\p{N}_.+-]+@(?:[\p{L}\p{N}](?:[\p{L}\p{N}-]{0,61}[\p{L}\p{N}])?\.)+[a-zA-Z]{2,63}\z"#,
                         options: .regularExpression) != nil
        else { return nil }
        return URL(string: "mailto:" + text)
    }

    private static func isBase64Text(_ text: String) -> Bool {
        // Match the worker's JavaScript whitespace, including wrapped lines. Never
        // ignore unknown symbols. Foundation accepts invalid trailing padding bits.
        let encoded: String
        if text.rangeOfCharacter(from: base64Whitespace) != nil {
            var compact = ""
            compact.reserveCapacity(text.utf8.count)
            for scalar in text.unicodeScalars where !base64Whitespace.contains(scalar) {
                guard scalar.isASCII else { return false }
                compact.unicodeScalars.append(scalar)
            }
            encoded = compact
        } else { encoded = text }
        guard !encoded.isEmpty, encoded.utf8.count % 4 == 0,
              let data = Data(base64Encoded: encoded),
              let decoded = String(data: data, encoding: .utf8),
              data.base64EncodedString().utf8.elementsEqual(encoded.utf8)
        else { return false }
        // Common non-encoded strings such as TRUE and AAAAAAAA decode to
        // binary control bytes. Preserve embedded NUL in real text.
        return decoded.rangeOfCharacter(from: binaryControls) == nil
            && decoded.rangeOfCharacter(from: visibleText) != nil
    }

    private static let binaryControls = CharacterSet(charactersIn: Unicode.Scalar(1)...Unicode.Scalar(31))
        .subtracting(CharacterSet.whitespacesAndNewlines)
    private static let visibleText = CharacterSet.controlCharacters.union(.whitespacesAndNewlines).inverted
    private static let base64Whitespace = CharacterSet.whitespacesAndNewlines
        .subtracting(CharacterSet(charactersIn: "\u{0085}\u{200B}"))
        .union(CharacterSet(charactersIn: "\u{feff}"))
}

// Validate the container syntax without allocating an object tree or converting
// number literals. JSONSerialization accepts trailing commas and rejects large
// exponents, both unlike the formatter in ScriptWorker.
private struct JSONProbe {
    let bytes: UnsafeBufferPointer<UInt8>
    var index = 0
    private var byte: UInt8 { index < bytes.count ? bytes[index] : 0 }

    mutating func isContainer() -> Bool? {
        skipSpace()
        guard index < bytes.count else { return false }
        guard byte == UInt8(ascii: "{") || byte == UInt8(ascii: "[") else { return nil }
        guard value(depth: 0) else { return false }
        skipSpace()
        return index == bytes.count
    }

    private mutating func skipSpace() {
        while byte == 32 || byte == 9 || byte == 10 || byte == 13 { index += 1 }
    }

    private mutating func take(_ symbol: Unicode.Scalar) -> Bool {
        guard byte == UInt8(ascii: symbol) else { return false }
        index += 1
        return true
    }

    private mutating func value(depth: Int) -> Bool {
        skipSpace()
        switch byte {
        case UInt8(ascii: "{"), UInt8(ascii: "["):
            guard depth < 256 else { return false }
            let object = byte == UInt8(ascii: "{")
            let end: Unicode.Scalar = object ? "}" : "]"
            index += 1
            skipSpace()
            if take(end) { return true }
            repeat {
                if object {
                    skipSpace()
                    guard string() else { return false }
                    skipSpace()
                    guard take(":") else { return false }
                }
                guard value(depth: depth + 1) else { return false }
                skipSpace()
            } while take(",")
            return take(end)
        case UInt8(ascii: "\""): return string()
        case UInt8(ascii: "t"): return literal("true")
        case UInt8(ascii: "f"): return literal("false")
        case UInt8(ascii: "n"): return literal("null")
        default:
            _ = take("-")
            guard take("0") || digits() else { return false }
            if take("."), !digits() { return false }
            if take("e") || take("E") {
                _ = take("-") || take("+")
                return digits()
            }
            return true
        }
    }

    private mutating func literal(_ word: String) -> Bool {
        for b in word.utf8 {
            guard byte == b else { return false }
            index += 1
        }
        return true
    }

    private mutating func digits() -> Bool {
        let start = index
        while (48...57).contains(byte) { index += 1 }
        return index > start
    }

    private mutating func string() -> Bool {
        guard take("\"") else { return false }
        while byte >= 32 {
            if take("\"") { return true }
            guard take("\\") else { index += 1; continue }
            if take("u") { // Unicode escape
                for _ in 0..<4 {
                    switch byte {
                    case 48...57, 65...70, 97...102: index += 1
                    default: return false
                    }
                }
            } else {
                switch byte {
                case 34, 92, 47, 98, 102, 110, 114, 116: index += 1 // " \ / b f n r t
                default: return false
                }
            }
        }
        return false
    }
}
