import AppKit
import Carbon.HIToolbox
import ImageIO

extension UsageEvent {
    var hasOriginalFormat: Bool { action == .copy && (payload != nil || format == ClipboardFormat.rich.rawValue) }
}

extension ContentAction {
    var usesAI: Bool {
        switch self {
        case .chooseAI, .followUp(.ai, _): true
        default: false
        }
    }

    var needsOriginalFormat: Bool {
        if case .copy = self { return true }
        return false
    }
}

struct PasteContent: Sendable {
    var text = "" { didSet { checkedFormats = false } }
    private var checkedFormats = false
    var formats: [String: Data] = [:] { didSet { checkedFormats = false } }
    var image: Data?
    var masks: Data?
    var files: [String] = []
    var isText: Bool { image == nil && files.isEmpty }
    var imageDocument: CaptureDocument? {
        image.map { CaptureDocument(original: $0, composite: $0, markup: masks) }
    }
    var format: String {
        let kind: ClipboardFormat = image != nil ? .image : !files.isEmpty ? .files : formats.isEmpty ? .plain : .rich
        return kind.rawValue
    }
    var serialized: Data? { formats.isEmpty ? nil : try? PropertyListEncoder().encode(formats) }
    var summary: String {
        if let image { return image.pixelDescription }
        if !files.isEmpty {
            return files.map { URL(fileURLWithPath: $0).lastPathComponent }.joined(separator: "、")
        }
        return text
    }
    init(
        text: String = "", formats: [String: Data] = [:], image: Data? = nil, masks: Data? = nil,
        files: [String] = []
    ) {
        self.text = text
        self.formats = formats
        self.image = image
        self.masks = masks
        self.files = files
    }
    init(_ item: LibraryItem, store: LibraryStore, event: UsageEvent? = nil, plain: Bool = false) throws {
        text = item.text
        files = item.filePaths
        if let id = item.imageID {
            guard let data = try store.image(id: id) else { throw InputFailure.unavailable }
            image = data
            masks = try CaptureDocument(original: data, composite: data, markup: item.markup)
                .flattenedMarkup()
        } else if !plain, let copy = event ?? item.recentCopy, copy.hasOriginalFormat {
            guard let bytes = copy.payload, let restored = Self.originalFormats(bytes, matching: text) else {
                throw InputFailure.originalFormat
            }
            formats = restored
            checkedFormats = true
        }
    }

    static func originalFormats(_ bytes: Data, matching text: String? = nil) -> [String: Data]? {
        var rendered: NSAttributedString?
        return originalFormats(bytes, matching: text, renderedRTF: &rendered)
    }

    static func originalFormats(_ bytes: Data, matching text: String? = nil,
                                renderedRTF: inout NSAttributedString?) -> [String: Data]? {
        renderedRTF = nil
        guard let decoded = try? PropertyListDecoder().decode([String: Data].self, from: bytes) else { return nil }
        return validated(decoded, matching: text, renderedRTF: &renderedRTF)
    }

    fileprivate func formatsForWriting() throws -> [String: Data] {
        guard !formats.isEmpty, !checkedFormats else { return formats }
        var rendered: NSAttributedString?
        guard let valid = Self.validated(formats, matching: text, renderedRTF: &rendered) else {
            throw InputFailure.originalFormat
        }
        return valid
    }

    private static func validated(_ decoded: [String: Data], matching text: String?,
                                  renderedRTF: inout NSAttributedString?) -> [String: Data]? {
        let rtf = NSPasteboard.PasteboardType.rtf.rawValue
        let html = NSPasteboard.PasteboardType.html.rawValue
        var valid = [String: Data]()
        if let data = decoded[rtf], let rendered = parseRTF(data),
           text.map({ matchesRTFBody(rendered.string, $0) }) ?? true {
            renderedRTF = rendered
            valid[rtf] = data
        }
        if let data = decoded[html], isHTMLFragment(data) { valid[html] = data }
        return valid.isEmpty ? nil : valid
    }

    // Rich targets may prefer RTF over the selected plain text. Reject a
    // different body but tolerate line-ending conversions by the RTF reader.
    private static func matchesRTFBody(_ rich: String, _ plain: String) -> Bool {
        rich == plain || rich.elementsEqual(plain) { $0 == $1 || ($0.isNewline && $1.isNewline) }
    }

    fileprivate static func parseRTF(_ data: Data) -> NSAttributedString? {
        // The importer tolerates truncated groups. Require a complete outer
        // document as well as locally readable, nonempty content.
        guard data.starts(with: #"{\rtf"#.utf8),
              data.last(where: { ![0, 9, 10, 13, 32].contains($0) }) == UInt8(ascii: "}"),
              let text = NSAttributedString(rtf: data, documentAttributes: nil), text.length > 0
        else { return nil }
        return text
    }

    // Only check the local byte encoding and fragment boundary. Importing
    // HTML into an attributed string can trigger external resource loads.
    private static func isHTMLFragment(_ data: Data) -> Bool {
        let text: String?
        if data.starts(with: [0xff, 0xfe]) || data.starts(with: [0xfe, 0xff]) {
            guard data.count.isMultiple(of: 2) else { return false }
            text = String(data: data, encoding: .utf16)
        } else {
            text = String(validating: data, as: UTF8.self)
        }
        guard let utf8 = text?.utf8 else { return false }
        let bytes = utf8.dropLast(utf8.last == 0 ? 1 : 0)
        guard !bytes.contains(0), let open = bytes.firstIndex(of: UInt8(ascii: "<")),
              let lastOpen = bytes.lastIndex(of: UInt8(ascii: "<")),
              let close = bytes.lastIndex(of: UInt8(ascii: ">")), close > lastOpen
        else { return false }
        let tag = bytes[bytes.index(after: open)...]
        guard let first = tag.first else { return false }
        return (65...90).contains(first) || (97...122).contains(first) || first == UInt8(ascii: "!")
    }

    fileprivate var referencesAvailable: Bool {
        files.allSatisfy {
            $0.hasPrefix("/") && !$0.utf8.contains(0) && FileManager.default.isReadableFile(atPath: $0)
        }
    }
}

extension LibraryItem {
    // A copy without an app must not inherit the first copy's attribution.
    func sourceApp(for copy: UsageEvent?) -> String? { copy == nil ? source : copy?.app }

    var recentCopy: UsageEvent? { events.first { $0.action == .copy } }
    var caption: String {
        if kind != .clipboard {
            return title.isEmpty ? (text.isEmpty ? String(localized: "未命名笔记") : String(text.prefix(75))) : title
        }
        if !filePaths.isEmpty {
            return filePaths.map { URL(fileURLWithPath: $0).lastPathComponent }.joined(separator: "、")
        }
        if imageID != nil { return searchTerms.first ?? String(localized: "图片") }
        return text
    }
    func document(in store: LibraryStore) throws -> CaptureDocument {
        guard let imageID, let composite = try store.image(id: imageID) else {
            throw InputFailure.unavailable
        }
        var original = composite
        if let originalID, originalID != imageID {
            guard let bytes = try store.image(id: originalID) else { throw InputFailure.unavailable }
            original = bytes
        }
        return CaptureDocument(id: id, original: original, composite: composite, markup: markup)
    }
}
extension Data {
    var pixelDescription: String {
        guard let src = CGImageSourceCreateWithData(self as CFData, nil),
            let attrs = CGImageSourceCopyPropertiesAtIndex(src, 0, nil) as? [CFString: Any],
            let w = attrs[kCGImagePropertyPixelWidth], let h = attrs[kCGImagePropertyPixelHeight]
        else { return String(localized: "图片") }
        return "\(w) × \(h) px"
    }
}

@MainActor protocol PasteboardAccess: AnyObject {
    var count: Int { get }
    var denied: Bool { get }
    var isEmpty: Bool { get }
    var sourceMarker: String? { get }
    var sourceMarkers: Set<String> { get }
    func read() throws -> PasteContent
    func write(_ content: PasteContent) throws
}

extension PasteboardAccess {
    var isEmpty: Bool { false }
    var sourceMarkers: Set<String> { sourceMarker.map { [$0] } ?? [] }
}

private extension Set where Element == String {
    // nil means no hint at all; an empty hint or a disagreement is not evidence
    // that the foreground window produced the contents.
    var unambiguousMarker: String? { isEmpty ? nil : count == 1 ? first : "" }
}

@MainActor final class SystemPasteboard: PasteboardAccess {
    private let board: NSPasteboard
    private static let marker = NSPasteboard.PasteboardType("org.nspasteboard.source")
    init(_ board: NSPasteboard = .general) { self.board = board }
    var count: Int { board.changeCount }
    // A provider can publish the source hint before filling this generation.
    var isEmpty: Bool { board.types?.contains(where: { $0 != Self.marker }) != true }
    // This optional convention is a hint, not an authenticated sender. An
    // explicit empty value means the provider does not know the origin.
    var sourceMarker: String? { sourceMarkers.unambiguousMarker }
    var sourceMarkers: Set<String> {
        let marker = Self.marker
        guard board.types?.contains(marker) == true else { return [] }
        guard let items = board.pasteboardItems, !items.isEmpty else { return [""] }
        return Set(items.map { item in
            guard item.types.contains(marker), let id = item.string(forType: marker), id.utf8.count <= 255,
                id.utf8.allSatisfy({
                    (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0)
                        || $0 == 45 || $0 == 46
                })
            else { return "" }
            return id
        })
    }
    var denied: Bool { board.accessBehavior == .alwaysDeny }
    private static let rich: [NSPasteboard.PasteboardType] = [.rtf, .html]
    func read() throws -> PasteContent {
        let types = Set(board.types ?? [])
        if types.contains(where: { t in
            [
                "org.nspasteboard.ConcealedType", "org.nspasteboard.TransientType",
                "org.nspasteboard.AutoGeneratedType", "com.agilebits.onepassword",
                "com.apple.is-remote-clipboard-sensitive",
            ].contains(t.rawValue)
        }) {
            throw InputFailure.sensitive
        }
        let items = board.pasteboardItems ?? []
        if types.contains(.fileURL) {
            // Read paths in the original item order. Do not resolve aliases, consume
            // file promises or fall back to text when a reference is malformed.
            let paths = try items.map { item -> String in
                guard let raw = item.string(forType: .fileURL),
                    let url = URL(string: raw, encodingInvalidCharacters: false),
                    url.isFileURL, url.path.hasPrefix("/"),
                    url.host?.isEmpty != false || url.host?.lowercased() == "localhost",
                    url.user == nil, url.password == nil, url.port == nil,
                    url.query == nil, url.fragment == nil,
                    !url.path(percentEncoded: false).utf8.contains(0),
                    url.path(percentEncoded: true).range(of: "%2F", options: .caseInsensitive) == nil
                else { throw InputFailure.unsupported }
                return url.path
            }
            guard !paths.isEmpty else { throw InputFailure.unsupported }
            return PasteContent(text: paths.joined(separator: "\n"), files: paths)
        }
        // public.utf8-plain-text can start with a literal U+FEFF, which
        // AppKit's string accessor strips. Preserve the actual UTF-8 bytes.
        if items.count > 1 {
            guard types.contains(.string) || types.contains(.rtf) else { throw InputFailure.unsupported }
            let parts = try items.map { item in
                if let data = item.data(forType: .string), let part = String(validating: data, as: UTF8.self) {
                    return part
                }
                // Some sources provide only RTF for a subset of the selection.
                // Never treat the board's first RTF as the complete multi-item copy.
                if let data = item.data(forType: .rtf), let part = PasteContent.parseRTF(data) {
                    return part.string
                }
                throw InputFailure.unsupported
            }
            // AppKit combines strings across items, but data(forType:) returns
            // one item's payload. A rich paste of that payload would drop text.
            return PasteContent(text: parts.joined(separator: "\n"))
        }
        guard let item = items.first else { throw InputFailure.unsupported }
        func singleText(_ text: String, rtf: Data? = nil) -> PasteContent {
            var formats = rtf.map { [NSPasteboard.PasteboardType.rtf.rawValue: $0] } ?? [:]
            for type in Self.rich where types.contains(type) && formats[type.rawValue] == nil {
                formats[type.rawValue] = item.data(forType: type)
            }
            return PasteContent(text: text, formats: formats)
        }
        if let data = item.data(forType: .string), let text = String(validating: data, as: UTF8.self), !text.isEmpty {
            return singleText(text)
        }
        // A second representation of one image is a fallback. A second item
        // is a separate selection and must not silently disappear.
        for type in [NSPasteboard.PasteboardType.png, .tiff, .init("public.jpeg"), .init("public.heic")]
        where types.contains(type) {
            if let bytes = item.data(forType: type), CaptureBitmap.readableType(of: bytes) != nil {
                return PasteContent(image: bytes)
            }
        }
        if let bytes = item.data(forType: .rtf), let string = PasteContent.parseRTF(bytes)?.string {
            return singleText(string, rtf: bytes)
        }
        throw InputFailure.unsupported
    }
    func write(_ content: PasteContent) throws {
        let objects: [NSPasteboardWriting]
        if !content.files.isEmpty {
            guard content.referencesAvailable else { throw InputFailure.unavailable }
            objects = content.files.map { NSURL(fileURLWithPath: $0) }
        } else {
            let item = NSPasteboardItem()
            if let bytes = content.image {
                guard let type = CaptureBitmap.readableType(of: bytes) else { throw InputFailure.unavailable }
                let encoded =
                    type == .png
                    ? bytes : try CaptureBitmap.png(CaptureBitmap.image(bytes))
                guard item.setData(encoded, forType: .png) else { throw InputFailure.clipboard }
            } else {
                guard !content.text.isEmpty, item.setString(content.text, forType: .string) else {
                    throw InputFailure.unsupported
                }
                let formats = try content.formatsForWriting()
                for t in Self.rich {
                    if let data = formats[t.rawValue], !item.setData(data, forType: t) {
                        throw InputFailure.clipboard
                    }
                }
            }
            objects = [item]
        }
        board.clearContents()
        guard board.writeObjects(objects) else { throw InputFailure.clipboard }
    }
}

@MainActor final class ClipboardEngine {
    let store: LibraryStore
    private let board: any PasteboardAccess
    private let queue = DispatchQueue(label: "app.andthen.clipboard.store", qos: .userInitiated)
    private var timer: Timer?
    private var deactivationObserver: NSObjectProtocol?
    private var observed: Int {
        didSet { if oldValue != observed { dismissHint?() } }
    }
    private var hintBoundary: Int?
    private var recordingEpoch: UInt64 = 0
    private enum CopyState { case idle, waiting, lostFocus }
    private var copyState = CopyState.idle
    private var ownWrite: Int?
    private var pendingRead: (count: Int, bundle: String?)?
    private var lastSource: (count: Int, name: String?, url: String?)?
    // Never write recovery data or editable objects to the pasteboard. Keep
    // just the sealed rectangles for our own write, even with history off.
    private var lastMasks: (count: Int, data: Data)?
    var allowed: (String?) -> Bool = { _ in false }
    var onMessage: (String) -> Void = { _ in }
    var onImage: (LibraryItem) -> Void = { _ in }
    var onDenied: () -> Void = {}
    var didCopy: (() -> Void)?
    private var hintsEnabled = false
    var onHint: ((ClipboardHint, Int) -> Void)?
    var dismissHint: (() -> Void)?

    func configureHints(enabled: Bool) {
        hintsEnabled = enabled
        hintBoundary = board.count
        dismissHint?()
    }

    func canOpenHint(_ generation: Int) -> Bool {
        hintsEnabled && generation == observed && generation != hintBoundary && generation == board.count && !board.denied
    }

    init(store: LibraryStore, board: any PasteboardAccess) {
        self.store = store
        self.board = board
        observed = board.count
    }
    var readDenied: Bool { board.denied }
    func start() {
        guard timer == nil else { return }
        deactivationObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didDeactivateApplicationNotification, object: nil, queue: .main
        ) { [weak self] note in
            let app = note.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
            MainActor.assumeIsolated { self?.leavingApplication(app?.bundleIdentifier) }
        }
        let source = Timer(timeInterval: 0.35, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.poll() }
        }
        source.tolerance = 0.08
        RunLoop.main.add(source, forMode: .common)
        timer = source
    }
    func stop() {
        if let deactivationObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(deactivationObserver)
            self.deactivationObserver = nil
        }
        timer?.invalidate()
        timer = nil
        queue.sync {}
    }
    /// Wait behind the dedicated copy without blocking the panel or guessing a timeout.
    func afterPendingWrites(_ completion: @escaping @MainActor @Sendable () -> Void) {
        queue.async { DispatchQueue.main.async(execute: completion) }
    }

    // Copy and app switching can both happen between two timer ticks.
    func leavingApplication(_ bundle: String?) {
        // A → B → A can happen between two ticks. Equal bundle IDs on
        // those ticks alone do not establish continuous ownership.
        pendingRead = nil
        if copyState != .idle {
            copyState = .lostFocus
            return
        }
        let count = board.count
        guard count != observed, let bundle, !allowed(bundle) else { return }
        observed = count
        lastSource = (count, bundle, nil)
        didCopy?()
    }
    /// Start a new observation boundary. A copy that happened while recording was
    /// paused must not be collected on the first timer tick after resuming.
    func resumeRecording() {
        recordingEpoch &+= 1
        pendingRead = nil
        observed = board.count
        if lastSource?.count != observed { lastSource = nil }
    }

    func poll() {
        poll {
            let app = NSWorkspace.shared.frontmostApplication
            return (
                app?.bundleIdentifier, app?.localizedName, IsSecureEventInputEnabled(),
                { text in
                    guard let target = InputTarget.current(trackPosition: true),
                        target.app.processIdentifier == app?.processIdentifier,
                        let selection = target.selectedText, selection.utf8.elementsEqual(text.utf8)
                    else { return (false, nil) }
                    let url = target.documentURL
                    guard target.isCurrent else { return (false, nil) }
                    return (true, url)
                }
            )
        }
    }

    /// A background writer can change the pasteboard without ever taking focus.
    /// Only attach a window URL to text matching the selection in that window.
    func poll(
        source: () -> (
            bundle: String?, name: String?, secure: Bool,
            match: @MainActor (String) -> (matches: Bool, url: String?)
        )
    ) {
        let count = board.count
        let pending = pendingRead
        let retry = pending?.count == count
        guard copyState == .idle, count != observed || retry else { return }
        pendingRead = nil
        observed = count
        let epoch = recordingEpoch
        lastSource = nil
        let app = source()
        if !retry { didCopy?() }
        guard epoch == recordingEpoch, count == board.count, !retry || pending?.bundle == app.bundle else { return }
        guard !app.secure else { return }
        guard allowed(app.bundle) else {
            // Retain only the observed source for an explicit {{clipboard}} read.
            lastSource = (count, app.bundle, nil)
            return
        }
        do {
            try requireReadAccess()
            // clearContents advances changeCount. AppKit can then supply the
            // data without advancing it again. Allow one extra polling tick
            // only for a still-empty board and the same foreground application.
            if board.isEmpty {
                try requireReadAccess()
                if !retry && epoch == recordingEpoch { pendingRead = (count, app.bundle) }
                return
            }
            let markers = board.sourceMarkers
            let marker = markers.unambiguousMarker
            try requireReadAccess()
            guard count == board.count, epoch == recordingEpoch else { return }
            if markers.contains(where: { !$0.isEmpty && !allowed($0) }) {
                if let marker, !marker.isEmpty { lastSource = (count, marker, nil) }
                return
            }
            let payload = try current()
            guard count == board.count, epoch == recordingEpoch, allowed(app.bundle) else { return }
            var name: String?
            var url: String?
            if let marker, !marker.isEmpty {
                name =
                    marker == app.bundle
                    ? app.name
                    : NSRunningApplication.runningApplications(withBundleIdentifier: marker).first?.localizedName
            }
            if payload.isText, marker == nil || (marker != "" && marker == app.bundle) {
                let selection = app.match(payload.text)
                if selection.matches, let confirmed = app.name {
                    name = confirmed
                    url = selection.url
                }
            }
            try requireReadAccess()
            guard count == board.count, epoch == recordingEpoch, allowed(app.bundle),
                markers.allSatisfy({ $0.isEmpty || allowed($0) })
            else { return }
            lastSource = (count, name, url)
            save(payload, app: name, url: url)
            // Only passive history observation offers a hint. Explicit copies
            // and paste delivery share save/write, but already own their UI.
            let fromSelf = Bundle.main.bundleIdentifier.map { app.bundle == $0 || markers.contains($0) } ?? false
            if !fromSelf, canOpenHint(count) { onHint?(ClipboardHint(payload), count) }
        } catch is CancellationError {} catch InputFailure.sensitive {} catch InputFailure.unsupported {
        } catch InputFailure.noCopy {} catch {
            onMessage(error.localizedDescription)
        }
    }

    private func requireReadAccess() throws {
        guard !board.denied else {
            resumeRecording()
            onDenied()
            // The access guide owns the explanation. Do not replace it with a
            // second notice such as “no supported content” from a denied read.
            throw CancellationError()
        }
    }

    func current() throws -> PasteContent {
        try requireReadAccess()
        let count = board.count
        // An interactive system prompt can change access during read(), even
        // when the board returns a value or throws a different error.
        let result = Result { try board.read() }
        try requireReadAccess()
        guard count == board.count else { throw InputFailure.noCopy }
        var value = try result.get()
        if let lastMasks, lastMasks.count == count, value.image != nil {
            value.masks = lastMasks.data
        }
        return value
    }

    /// Use the snapshot taken at the gesture. Queue behind pending copies so a
    /// second identical image cannot bypass the union of both sets of masks.
    /// Passive observation already merges these on write and needs no lookup.
    func resolvingMasks(_ value: PasteContent) async throws -> PasteContent {
        guard value.image != nil else { return value }
        return try await matchingHistory(value).value
    }

    func peekSource(near anchor: CGRect) throws -> ContentSource {
        let value = try current()
        let source = lastSource?.count == board.count ? lastSource : nil
        return ContentSource(value: value, app: source?.name, url: source?.url, origin: "剪贴板", anchor: anchor)
    }

    func matchingHistory(_ value: PasteContent) async throws -> (value: PasteContent, id: UUID?) {
        let resolved: (PasteContent, UUID?) = try await withCheckedThrowingContinuation { continuation in
            queue.async { [store] in
                continuation.resume(with: Result {
                    let match = try store.clipboardMatch(text: value.text, files: value.files, image: value.image)
                    var result = value
                    if value.image != nil, let stored = match?.markup {
                        result.masks = try ImageProtection.merge(stored, value.masks)
                    }
                    return (result, match?.id)
                })
            }
        }
        try Task.checkCancellation()
        return resolved
    }

    func promptClipboard() -> (text: String?, app: String?) {
        let count = board.count
        guard let value = try? current(), value.isText, board.count == count else { return (nil, nil) }
        return (value.text, lastSource?.count == count ? lastSource?.name : nil)
    }
    func special(from target: any PasteDestination) async throws -> ContentSource {
        guard copyState == .idle else { throw InputFailure.noCopy }
        try requireReadAccess()
        let epoch = recordingEpoch
        let mayRecord = allowed(target.bundle)
        let name = target.name
        let url = target.documentURL
        try requireReadAccess()
        copyState = .waiting
        let start = board.count
        defer {
            copyState = .idle
            // Lost focus, cancellation or a failed read must not make polling
            // attribute a pending special copy to the newly focused application.
            if board.count != start { observed = board.count }
        }
        // AX validation can block. A write that completed before dispatch
        // cannot be this command's result.
        do {
            try target.copy { !board.denied && board.count == start && copyState == .waiting }
        } catch InputFailure.clipboardChanged {
            try requireReadAccess()
            throw InputFailure.noCopy
        }
        // A provider may first clear the board and fill that same generation
        // later. Once it changes owners again, the pending result is ambiguous.
        let immediate = board.count
        var candidate = immediate == start ? nil : immediate
        for _ in 0..<30 {
            try await Task.sleep(for: .milliseconds(25))
            try requireReadAccess()
            guard target.isCurrent, copyState == .waiting else { throw InputFailure.noTarget }
            let generation = board.count
            guard generation != start else { continue }
            if let candidate, generation != candidate { throw InputFailure.noCopy }
            candidate = generation
            guard generation != ownWrite else { throw InputFailure.noCopy }
            if board.isEmpty { continue }
            let markers = board.sourceMarkers
            try requireReadAccess()
            guard generation == board.count else { throw InputFailure.noCopy }
            guard markers.allSatisfy({ !$0.isEmpty && $0 == target.bundle }) else { throw InputFailure.noCopy }
            // The source app can transform a copy. Use its pasteboard payload as delivered.
            let value = try await resolvingMasks(current())
            guard generation == board.count else { throw InputFailure.noCopy }
            guard target.isCurrent, copyState == .waiting else { throw InputFailure.noTarget }
            // Checking AX focus can block while a different copy finishes.
            try requireReadAccess()
            guard generation == board.count else { throw InputFailure.noCopy }
            lastSource = (generation, name, nil)
            var copyID: UUID?
            if mayRecord, epoch == recordingEpoch, allowed(target.bundle) {
                lastSource?.url = url
                copyID = save(value, app: name, url: url)
            }
            return ContentSource(value: value, app: name, url: url, origin: "专用复制", copyEventID: copyID)
        }
        throw candidate == nil ? InputFailure.copyTimeout : InputFailure.copyIncomplete
    }
    func copy(_ content: PasteContent) throws {
        try write(content)
        if allowed(Bundle.main.bundleIdentifier) { save(content, app: "AndThen", url: nil) }
    }
    func copyText(_ text: String) throws { try copy(PasteContent(text: text)) }
    func copyImage(_ doc: CaptureDocument) throws {
        try copy(PasteContent(image: doc.composite, masks: doc.flattenedMarkup()))
    }
    private func write(_ content: PasteContent) throws {
        let before = board.count
        do {
            try board.write(content)
        } catch {
            // A write may have cleared the previous owner and published only
            // part of the request. Do not re-import that as an external copy.
            let after = board.count
            if after != before {
                observed = after
                ownWrite = after
                lastSource = nil
                lastMasks = nil
            }
            throw error
        }
        observed = board.count
        ownWrite = observed
        lastMasks = content.masks.map { (observed, $0) }
        lastSource = (observed, "AndThen", nil)
    }
    func send(_ value: PasteContent, from item: LibraryItem, to target: (any PasteDestination)?) throws {
        func validateClipboardRecord() throws {
            guard item.kind == .clipboard else { return }
            guard try store.isCurrentClipboardItem(id: item.id, version: item.version) else {
                throw InputFailure.deleted
            }
        }
        if item.kind != .clipboard,
           try store.item(id: item.id, withEvents: false)?.version != item.version {
            throw InputFailure.deleted
        }
        try target?.validate()
        try validateClipboardRecord()
        try write(value)
        let generation = observed
        var failure: InputFailure?
        if let target {
            var recordError: Error?
            var unavailable = false
            do {
                try target.paste(value) {
                    // Focus checks can wait on another application. A deletion or
                    // mask revision during that wait must invalidate this send.
                    guard value.referencesAvailable else { unavailable = true; return false }
                    do { try validateClipboardRecord() }
                    catch { recordError = error; return false }
                    return board.count == generation
                }
            } catch {
                if let recordError { throw recordError }
                if board.count != generation { failure = .clipboardChanged }
                else { failure = unavailable ? .unavailable : .copiedOnly }
            }
        }
        let sent = target != nil && failure == nil
        if allowed(target?.bundle ?? Bundle.main.bundleIdentifier) {
            let event = UsageEvent(
                action: sent ? .paste : .copy, app: sent ? target?.name : "AndThen", format: value.format,
                payload: sent ? nil : value.serialized)
            do { try store.appendUsage(id: item.id, event: event) } catch {
                onMessage(String(localized: "操作已发出，无法保存使用时间。") + error.localizedDescription)
            }
        }
        if let failure { throw failure }
    }
    @discardableResult
    private func save(_ value: PasteContent, app: String?, url: String?) -> UUID {
        // The record ID is determined later by deduplication. The event ID
        // identifies this specific copy immediately, even when the queue is busy.
        let eventID = UUID()
        let observedAt = Date()
        queue.async { [weak self, store] in
            do {
                let event = UsageEvent(
                    id: eventID, action: .copy, date: observedAt, app: app, url: url, format: value.format,
                    payload: value.serialized)
                var item = LibraryItem(
                    kind: .clipboard, text: value.text, created: event.date, lastUsed: event.date,
                    source: app,
                    url: url, markup: value.masks, filePaths: value.files)
                if !value.files.isEmpty {
                    item.metadata = try JSONEncoder().encode(value.files.map { FileSummary(path: $0) })
                }
                if let image = value.image {
                    item.thumbnail = image.thumbnail()
                    item.searchTerms = [image.pixelDescription]
                    let saved = try store.saveWithImages(item, image: image, event: event)
                    DispatchQueue.main.async { [weak self] in self?.onImage(saved) }
                } else {
                    try store.appendClipboard(item, event: event)
                }
            } catch {
                DispatchQueue.main.async { [weak self] in
                    self?.onMessage(String(localized: "剪贴板记录未保存。") + error.localizedDescription)
                }
            }
        }
        return eventID
    }
}

extension ClipboardEngine {
    func copySelection(_ source: ContentSource, from target: any PasteDestination) throws {
        guard target.isCurrent else { throw InputFailure.noTarget }
        try write(source.value)
        lastSource = (observed, source.app, nil)
        if allowed(target.bundle) {
            lastSource?.url = source.url
            save(source.value, app: source.app, url: source.url)
        }
    }
}

struct FileSummary: Codable {
    let name: String
    let type: String?
    let size: Int?
    init(path: String) {
        let url = URL(fileURLWithPath: path)
        name = url.lastPathComponent
        let resource = try? url.resourceValues(forKeys: [.contentTypeKey, .fileSizeKey, .isDirectoryKey])
        type = resource?.contentType?.localizedDescription
        size = resource?.isDirectory == true ? nil : resource?.fileSize
    }
    var description: String {
        [type, size.map { ByteCountFormatter.string(fromByteCount: Int64($0), countStyle: .file) }].compactMap {
            $0
        }.joined(separator: " · ")
    }
}
