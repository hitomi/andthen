import AppKit
import ApplicationServices
import XCTest

@testable import AndThen

final class FocusBoundaryReplayTests: XCTestCase {
    func testWindowOnlyPasteRequiresTheOriginalDocumentAndFocusKind() {
        let original = InputPosition(document: "draft", windowOnly: true)
        let field = InputPosition(document: "draft")
        let unknown = InputPosition(windowOnly: true)
        XCTAssertTrue(original.matches(original))
        XCTAssertTrue(unknown.matches(unknown))
        XCTAssertFalse(original.matches(field))
        XCTAssertFalse(field.matches(original))
        XCTAssertFalse(original.matches(unknown))
        XCTAssertFalse(unknown.matches(original))
        XCTAssertFalse(original.matches(InputPosition(document: "other", windowOnly: true)))
        XCTAssertFalse(original.matches(InputPosition(document: "draft", failed: true, windowOnly: true)))
    }

    func testWindowOnlyQueueKeepsItsFocusChecksAfterEveryPaste() {
        let initial = InputPosition(document: "draft", windowOnly: true)
        let next = initial.afterPaste.afterPaste
        XCTAssertTrue(next.matches(initial))
        XCTAssertFalse(next.matches(InputPosition(document: "draft", range: NSRange(location: 0, length: 0))))
        XCTAssertFalse(next.matches(InputPosition(document: "other", windowOnly: true)))
        XCTAssertFalse(next.matches(InputPosition(failed: true, windowOnly: true)))
    }

    func testFocusControlOrSecureInputChangesWhileCheckingClipboard() {
        for failure in [InputFailure.noTarget, .accessibility, .sensitive] {
            var frontmost = true
            var allowed = true
            var secure = false
            var checks = 0
            XCTAssertThrowsError(
                try InputDispatchGate.check(
                    allowed: allowed, secure: secure, frontmost: frontmost
                ) {
                    checks += 1
                    // Checking record freshness can wait for a database writer.
                    frontmost = failure != .noTarget
                    allowed = failure != .accessibility
                    secure = failure == .sensitive
                    return true
                }
            ) { XCTAssertEqual($0 as? InputFailure, failure) }
            XCTAssertEqual(checks, 1)
        }
    }

    func testQueueAllowsCaretMovementButNotLossOfPreviouslyAvailableTargetRange() {
        let original = InputPosition(document: "test", range: NSRange(location: 3, length: 6))
        let after = original.afterPaste
        let moved = InputPosition(document: "test", range: NSRange(location: 30, length: 0))
        let unavailable = InputPosition(document: "test")
        XCTAssertTrue(after.matches(moved))
        XCTAssertFalse(after.matches(unavailable))
        XCTAssertFalse(after.afterPaste.matches(unavailable))
        XCTAssertTrue(unavailable.afterPaste.matches(unavailable))
    }

    func testMalformedProtectionFlagCannotAuthorizeTextRead() {
        for value: CFTypeRef in [NSNumber(value: 0), NSNumber(value: 0.0), "false" as CFString] {
            XCTAssertTrue(
                AXSelection.isProtected { field, _ in
                    field == "AXProtectedContent" ? value : nil
                })
        }
        XCTAssertFalse(
            AXSelection.isProtected { field, _ in
                field == "AXProtectedContent" ? kCFBooleanFalse : nil
            })
    }

    func testSingleGlyphHasTrailingCaretFallbackForKeyboardSelection() throws {
        var range = CFRange(location: 7, length: 1)
        let target = try XCTUnwrap(AXValueCreate(.cfRange, &range))
        var rect = CGRect(x: -810, y: 1320, width: 0, height: 20)
        let result = AXUIElement.bounds(of: target) { name, target, output in
            guard name == kAXBoundsForRangeParameterizedAttribute else {
                return .parameterizedAttributeUnsupported
            }
            var span = CFRange()
            XCTAssertTrue(AXValueGetValue(target as! AXValue, .cfRange, &span))
            if span.length > 0 { return .noValue }
            XCTAssertEqual(span.location, 8)
            output = AXValueCreate(.cgRect, &rect)
            return .success
        }
        XCTAssertEqual(result, rect)
    }

    func testSingleGlyphKeepsExactBoundsAndStopsOnTimeout() throws {
        var range = CFRange(location: 7, length: 1)
        let target = try XCTUnwrap(AXValueCreate(.cfRange, &range))
        var rect = CGRect(x: -810, y: 1320, width: 18, height: 20)
        for status: AXError in [.success, .cannotComplete, .apiDisabled] {
            var calls = 0
            let result = AXUIElement.bounds(of: target) { name, _, output in
                calls += 1
                XCTAssertEqual(name, kAXBoundsForRangeParameterizedAttribute)
                if status == .success { output = AXValueCreate(.cgRect, &rect) }
                return status
            }
            XCTAssertEqual(result, status == .success ? rect : nil)
            XCTAssertEqual(calls, 1)
        }
    }
}
