import Foundation
import XCTest

@testable import AndThen

final class ContentSuggestionTests: XCTestCase {
    func testOnlyUnambiguousWebAndMailDestinations() {
        for unsafe in [
            "https://a..example", "http://example.com:65536", "https://exam%70le.com",
            "http://example.org:", "https://[foo]/", "javascript:alert(1)",
            "https://a:b@example.org", "mailto:x@example.org", "https://a.org\u{0}foo", "a@example.org\n",
            "a@example..org", ".a@example.org", "a.@example.org", "a..b@example.org", "a@-x.org",
            "a@b-.org", "a@b_.org", "a@example.org?cc=x@example.org", "a@a.org\r\nBcc:b@b.org",
        ] {
            XCTAssertNil(ContentSuggestion.detect(unsafe)?.destination, unsafe)
        }
        for link in ["http://localhost:65535", "https://[::1]:8080", "HTTPS://a.org/a%20b?q=v#frag"] {
            XCTAssertEqual(ContentSuggestion.detect(link)?.destination?.absoluteString, link)
        }
        let mail = "user.name+coast@x-y.example.org"
        XCTAssertEqual(ContentSuggestion.detect(mail)?.destination?.absoluteString, "mailto:" + mail)
    }

    func testOnlyJSONAcceptedByFormattingScript() {
        for invalid in ["[1,]", #"{"a":1,}"#, "[01]", "[1.]", "[1e+]", "[.1]", "[1] []",
                        "\u{a0}[true]", "[false]\u{b}", #"["\T"]"#,
                        String(repeating: "[", count: 257) + String(repeating: "]", count: 257)] {
            XCTAssertNil(ContentSuggestion.detect(invalid), invalid)
        }
        for valid in [#"{"n":1e400,"n":0,"v":[null,true,false,1.2E-8]}"#, " \r\n[{}, []]\t ",
                      #"{"quote":"\",}","esc":"\u0041","value":"汉字"}"#,
                      String(repeating: "[", count: 256) + String(repeating: "]", count: 256)] {
            XCTAssertEqual(ContentSuggestion.detect(valid), .script(UserScript.formatJSON.id))
        }
    }

    func testCanonicalTextBase64AndWrappedInput() {
        for invalid in ["SGVsbG9=", "SGVsbG8==", "SGVsbG8===", "YWJjAB==", "SGVsbG8!", "7aCA", "/////w=="] {
            XCTAssertNil(ContentSuggestion.detect(invalid), invalid)
        }
        for valid in ["SGVs\r\nbG8=", "SGVsbG8=", "TQ==", "5Lit", Data("海👋🏼\0岸".utf8).base64EncodedString()] {
            XCTAssertEqual(ContentSuggestion.detect(valid), .script(UserScript.decodeBase64.id), valid)
        }
    }

    func testTimestampShowsUnitTimezoneAndMilliseconds() {
        let style = Date.FormatStyle().year().month(.twoDigits).day(.twoDigits).hour()
            .minute(.twoDigits).second(.twoDigits)
        for stamp in ["1700000000", "1700000000123", "1700000000999"] {
            let milliseconds = stamp.count == 13
            let date = Date(timeIntervalSince1970: Double(stamp)! / (milliseconds ? 1000 : 1))
            XCTAssertEqual(ContentSuggestion.detect(stamp), .time(date))
            let preview = ContentSuggestion.timestampPreview(date, source: stamp)
            XCTAssertEqual(preview, milliseconds
                ? date.formatted(style.secondFraction(.fractional(3)).timeZone()) + " · 毫秒"
                : date.formatted(style.timeZone()) + " · 秒")
        }
    }

    func testMillisecondDisplayAcrossReferenceEpochs() {
        let format = Date.FormatStyle().year().month(.twoDigits).day(.twoDigits).hour()
            .minute(.twoDigits).second(.twoDigits)
            .secondFraction(.fractional(3)).timeZone()
        for stamp in ["0000000000002", "0978307200001", "1700000000123", "9999999999999"] {
            let seconds = Double(stamp)! / 1000
            let preview = ContentSuggestion.timestampPreview(Date(timeIntervalSince1970: seconds), source: stamp)
            // Use a point strictly inside the matching millisecond as the locale-aware reference.
            XCTAssertEqual(preview, Date(timeIntervalSince1970: seconds + 0.00025).formatted(format) + " · 毫秒")
        }
    }

    func testBinaryNoiseIsNotSuggestedAsText() {
        for token in ["AAAAAAAA", "AAAA", "TRUE"] {
            XCTAssertNil(ContentSuggestion.detect(token))
        }
    }

    func testLargeInputAndBoundedFailure() {
        let raw = String(repeating: "海岸", count: 150_000) + "@"
        let prose = String(repeating: "海岸　日出 ", count: 50_000)
        let whitespace = String(repeating: " ", count: 910_000)
        let longMail = String(repeating: "a", count: 800_000) + "@x.org"
        let plain = String(repeating: "notes123", count: 112_500)
        let input = String(repeating: "[1,2,3],", count: 70_000)
        let start = ContinuousClock.now
        XCTAssertNil(ContentSuggestion.detect(raw))
        XCTAssertNil(ContentSuggestion.detect(longMail)?.destination)
        XCTAssertNil(ContentSuggestion.detect(plain))
        XCTAssertNil(ContentSuggestion.detect(prose))
        XCTAssertNil(ContentSuggestion.detect(whitespace))
        XCTAssertEqual(ContentSuggestion.detect("[" + input + "0]"), .script(UserScript.formatJSON.id))
        print("fixture time", start.duration(to: .now))
        XCTAssertNil(ContentSuggestion.detect(String(repeating: "a", count: 1_000_000)))
    }
}
