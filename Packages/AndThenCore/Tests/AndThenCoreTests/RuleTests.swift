import AndThenCore
import Foundation
import XCTest

final class RuleTests: XCTestCase {
    func testOnlyExplicitAllWithNoSearchCanCoverTheEntireHistory() throws {
        for category in ClipboardCategory.allCases {
            let blank = ClipboardFilter(query: "  \n", category: category)
            XCTAssertEqual(blank.isFiltered, category != .all)
            let search = ClipboardFilter(query: "  %_ \n", category: category)
            XCTAssertTrue(search.isFiltered)
            XCTAssertEqual(search.term, "%_")
        }
        for invalid in ["Unknown", "全部", "Text", ""] {
            XCTAssertThrowsError(try JSONDecoder().decode(ClipboardCategory.self, from: JSONEncoder().encode(invalid)))
        }
    }

    func testConfirmationAfterCopyingAResult() throws {
        struct Scenario: Decodable {
            enum Step: String, Decodable { case copyText, copyFailed, edit }
            let steps: [Step]
            let confirm: CaptureDelivery
        }
        let url = try XCTUnwrap(Bundle.module.url(forResource: "confirmation", withExtension: "json", subdirectory: "Fixtures"))
        let cases = try JSONDecoder().decode([Scenario].self, from: Data(contentsOf: url))
        XCTAssertFalse(cases.isEmpty)
        for sample in cases {
            var delivery = CaptureDelivery.copyImage
            for step in sample.steps {
                switch step {
                case .copyText: try delivery.copyText("OCR") { XCTAssertEqual($0, "OCR") }
                case .copyFailed: XCTAssertThrowsError(try delivery.copyText("QR") { _ in throw CancellationError() })
                case .edit: break // edits have no clipboard side effects
                }
            }
            XCTAssertEqual(delivery, sample.confirm)
        }
    }

    func testParameterExamples() throws {
        struct Example: Decodable {
            let key: String
            let kind: ActionParameter.Kind
            let options: [String]?
            let defaultValue: String?
            let value: String
            let expected: String?
            let error: String?
        }
        let url = try XCTUnwrap(Bundle.module.url(forResource: "parameters", withExtension: "json", subdirectory: "Fixtures"))
        let cases = try JSONDecoder().decode([Example].self, from: Data(contentsOf: url))
        XCTAssertFalse(cases.isEmpty)
        for example in cases {
            let field = ActionParameter(key: example.key, label: example.key, kind: example.kind,
                                        options: example.options ?? [], defaultValue: example.defaultValue ?? "")
            do {
                let values = try ActionParameter.values([field], overrides: [field.key: example.value])
                XCTAssertNil(example.error)
                XCTAssertEqual(values[field.key], example.expected)
            } catch let issue as ActionParameter.Issue {
                let expected: ActionParameter.Issue
                switch example.error {
                case "invalidKey": expected = .invalidKey
                case "required": expected = .required(field.label)
                case "invalidChoice": expected = .invalidChoice(field.label)
                case "invalidToggle": expected = .invalidToggle(field.label)
                default: throw issue
                }
                XCTAssertEqual(issue, expected)
            }
        }
    }
}
