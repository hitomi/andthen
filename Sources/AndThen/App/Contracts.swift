import Foundation

enum ItemKind: String, Codable, CaseIterable, Sendable {
    case capture, clipboard, note, recording, conversation
}

enum UsageAction: String, Codable, Sendable { case copy, paste }

// V1 event strings remain readable even when the rich payload is unavailable.
enum ClipboardFormat: String {
    case plain = "纯文本", rich = "原格式", image = "图片", files = "文件"
}

struct UsageEvent: Codable, Identifiable, Sendable {
    var id: UUID = UUID()
    var action: UsageAction
    var date: Date = Date()
    var app: String?
    var url: String?
    var format: String?
    var payload: Data?
}

struct LibraryItem: Codable, Identifiable, Sendable {
    var id: UUID = UUID()
    var kind: ItemKind
    var title: String = ""
    var text: String = ""
    var created: Date = Date()
    var lastUsed: Date = Date()
    var source: String?
    var url: String?
    var imageID: String?
    var originalID: String?
    var thumbnail: Data?
    var markup: Data?
    var ocr: String?
    var metadata: Data?
    var tags: [String] = []
    var comment: String = ""
    var favorite: Bool = false
    var pinned: Date?
    var events: [UsageEvent] = []
    var version: Int = 1
    var filePaths: [String] = []
    var attachments: [String] = []
    var searchTerms: [String] = []
}
