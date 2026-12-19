import AppKit
import ApplicationServices
import XCTest

@testable import AndThen

final class AXSelectionTests: XCTestCase {
    func testPrivacyProbeFailsClosedAndStopsOnFirstFailure() {
        for status: AXError in [.cannotComplete, .apiDisabled, .invalidUIElement] {
            for name in [kAXSubroleAttribute, "AXProtectedContent"] {
                var reads = [String]()
                XCTAssertTrue(AXSelection.isProtected { field, error in
                    reads.append(field)
                    if field == name { error = status }
                    return nil
                })
                XCTAssertEqual(reads.last, name)
            }
        }
        XCTAssertTrue(AXSelection.isProtected { _, _ in kAXSecureTextFieldSubrole as CFString })
        XCTAssertTrue(AXSelection.isProtected { name, _ in
            name == "AXProtectedContent" ? kCFBooleanTrue : nil
        })
        XCTAssertTrue(AXSelection.isProtected { name, _ in
            name == "AXProtectedContent" ? "unknown" as CFString : nil
        })
        XCTAssertFalse(AXSelection.isProtected { _, _ in nil })
        XCTAssertFalse(AXSelection.isProtected { name, _ in
            if name == kAXSubroleAttribute { return "AXSearchField" as CFString }
            return kCFBooleanFalse
        })
    }

    func testCollapsedOrFailedPositionNeverRequestsStaleSelection() {
        for position in [InputPosition(failed: true), InputPosition(range: NSRange(location: 9, length: 0))] {
            XCTAssertNil(AXSelection.text(at: position) { XCTFail("unexpected text request"); return "old" })
        }
        XCTAssertNil(AXSelection.text(at: nil) { " \t\n\u{3000}" })
        let source = "  e\u{301}🌊\r\n"
        XCTAssertEqual(AXSelection.text(at: InputPosition()) { source }.map { Array($0.utf8) }, Array(source.utf8))
    }

    func testWebDocumentUsesOnlyTheVerifiedPosition() {
        let original = "https://example.invalid/%E6%B5%B7?q=a%2Fb#one"
        let position = InputPosition(document: original)
        XCTAssertEqual(position.webDocument, original)
        XCTAssertFalse(position.matches(InputPosition(document: original + "2")))
        XCTAssertNil(InputPosition(document: original, failed: true).webDocument)
        for raw in ["https:///empty", "file:///record.txt", "http://u:p@example.invalid", nil] {
            XCTAssertNil(InputPosition(document: raw).webDocument)
        }
    }

    private func range(_ location: Int, _ length: Int) -> AXValue {
        var value = CFRange(location: location, length: length)
        return AXValueCreate(.cfRange, &value)!
    }

    func testAXFailureDoesNotIssueAnotherSynchronousRequest() {
        for stop in [1, 2] {
            var queries = 0
            XCTAssertNil(AXUIElement.bounds(of: range(0, 8)) { _, _, _ in
                queries += 1
                return queries == stop ? .cannotComplete : .parameterizedAttributeUnsupported
            })
            XCTAssertEqual(queries, stop)
        }
        for invalid in [range(Int.max - 1, 2), range(-1, 1), range(0, -1)] {
            XCTAssertNil(AXUIElement.bounds(of: invalid) { _, _, _ in XCTFail(); return .failure })
        }
    }

    func testKeyboardRangeUsesWholeEmojiOrItsTrailingInsertionPoint() {
        for supportsGlyph in [true, false] {
            var rect = CGRect(x: -2121, y: 2610, width: supportsGlyph ? 14 : 0, height: 19)
            let result = AXUIElement.bounds(of: range(7, 6)) { name, target, output in
                if name == kAXRangeForIndexParameterizedAttribute {
                    XCTAssertEqual(target as? Int, 12)
                    guard supportsGlyph else { return .parameterizedAttributeUnsupported }
                    output = self.range(11, 2)
                    return .success
                }
                XCTAssertEqual(name, kAXBoundsForRangeParameterizedAttribute)
                var span = CFRange()
                XCTAssertTrue(AXValueGetValue(target as! AXValue, .cfRange, &span))
                if !supportsGlyph && span.location == 12 { return .illegalArgument }
                XCTAssertEqual(span.location, supportsGlyph ? 11 : 13)
                XCTAssertEqual(span.length, supportsGlyph ? 2 : 0)
                output = AXValueCreate(.cgRect, &rect)
                return .success
            }
            XCTAssertEqual(result, rect)
        }
    }

    func testThreeDisplaysUseVisibleCaretAndKeepMouseOnSpanningInputWindow() {
        let frames = [
            CGRect(x: -2160, y: -1680, width: 2160, height: 3840),
            CGRect(x: 0, y: 0, width: 3840, height: 2160),
            CGRect(x: 0, y: -1600, width: 2560, height: 1600)
        ]
        var visible = frames
        visible[0].origin.y += 62
        visible[0].size.height -= 62
        let window = CGRect(x: -1610, y: -1675, width: 1700, height: 1820)
        let pointer = CGPoint(x: 42, y: 40)
        let hidden = CGRect(x: -1555, y: -1660, width: 0, height: 20)
        for caret in [hidden, nil] {
            let anchor = Placement.anchor(
                caret: caret, window: window, mouse: pointer, frames: frames, visible: visible)
            XCTAssertEqual(anchor.origin, pointer)
        }
        let partial = CGRect(x: -1555, y: -1620, width: 0, height: 20)
        let clipped = Placement.anchor(
            caret: partial, window: window, mouse: pointer, frames: frames, visible: visible)
        XCTAssertEqual(clipped.minY, visible[0].minY)
        XCTAssertEqual(clipped.maxY, partial.maxY)
    }
}
