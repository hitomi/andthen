import Foundation

/// Both a keyboard binding and a visible button carry the definition that was
/// selected. Resolve it again after reading the input, before any side effects.
@MainActor struct FollowUpRunner {
    let catalog: FollowUpCatalog
    let ai: AIController
    let scripts: ScriptController
    let store: LibraryStore
    let reader: any CaptureImageReading

    func run(_ action: FollowUpAction, source: ContentSource, arguments: [String: String]? = nil) throws {
        guard action.enabled, catalog.list.all.contains(action) else {
            throw AIError(String(localized: "后续操作已更改，请重新选择。"))
        }
        guard source.value.files.isEmpty else { throw InputFailure.noSelection }
        if let arguments {
            _ = try ActionParameter.values(action.parameters(language: ai.settings.language), overrides: arguments)
        }
        switch action {
        case .ai(let template):
            try runAI(template.id, source: source, arguments: arguments)
        case .script(let script):
            guard source.value.isText, source.item?.imageID == nil, !source.value.text.isEmpty else {
                throw AIError(String(localized: "请先选择要处理的文字。"))
            }
            scripts.open(source.value.text, script: script.id, near: source.anchor, arguments: arguments)
        }
    }

    func chooseAI(_ source: ContentSource) throws {
        try runAI(nil, source: source)
    }

    private func runAI(_ id: UUID?, source: ContentSource, arguments: [String: String]? = nil) throws {
        scripts.dismissTip()
        let material = try aiMaterial(source)
        if let doc = source.value.imageDocument {
            startImageAI(material, doc: doc, templateID: id, arguments: arguments)
        } else {
            ai.start(material, templateID: id, near: source.anchor, offerActions: source.entry == .content, arguments: arguments)
        }
    }

    // Keep the image reference separate from OCR. An OCR-only template can
    // run with the media volume disconnected and must never send its thumbnail.
    func aiMaterial(_ source: ContentSource) throws -> AIInput {
        var material = AIInput(origin: source.origin, app: source.app, url: source.url, sourceApps: source.sourceApps)
        if let item = source.item, item.imageID != nil {
            guard let latest = try store.item(id: item.id, withEvents: false), latest.version == item.version,
                let id = latest.imageID, id == item.imageID, latest.markup == item.markup
            else { throw InputFailure.deleted }
            material.images = [AIImage(id: id, title: latest.caption, sourceRecordID: latest.id,
                                       sourceVersion: latest.version, sourceMarkup: latest.markup)]
            material.ocr = latest.ocr
            material.sourceRecordID = latest.id
            material.sourceVersion = latest.version
        } else if let data = source.value.image {
            material.images = [AIImage(data: data)]
        } else {
            material.text = source.entry == .shortcut && source.value.text.isEmpty ? nil : source.value.text
        }
        return material
    }

    func startImageAI(_ input: AIInput, doc: CaptureDocument, templateID: UUID? = nil,
                      arguments: [String: String]? = nil) {
        let session = ai.start(input, templateID: templateID, arguments: arguments)
        guard input.ocr == nil, ai.templates.contains(where: { $0.fields.contains(.ocr) }) else { return }
        Task { [weak session, reader] in
            guard let text = try? await reader.recognizeText(doc), !text.isEmpty,
                let session, session.input.images == input.images, session.conversation == nil,
                !session.busy, session.review == nil
            else { return }
            var updated = session.input
            updated.ocr = text
            updated.temporaryOCR = true
            session.input = updated
        }
    }
}
