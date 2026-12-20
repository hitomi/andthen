import SwiftUI

/// The collapsed hint never holds text, file paths or rich representations.
enum ClipboardHint {
    case text, image(Data), files

    init(_ value: PasteContent) {
        if let data = value.image { self = .image(data) }
        else { self = value.files.isEmpty ? .text : .files }
    }

    var label: String {
        switch self {
        case .text: String(localized: "文本")
        case .image: String(localized: "图片")
        case .files: String(localized: "文件")
        }
    }
}

struct ClipboardHintButton: View {
    let hint: ClipboardHint
    let expand: () -> Void

    var body: some View {
        Button(action: expand) {
            Group {
                switch hint {
                case .text: Image(systemName: "text.alignleft")
                case .files: Image(systemName: "doc.on.doc")
                case .image(let bytes):
                    LibraryThumbnail(bytes: bytes, maxPixels: 108)
                        .clipShape(RoundedRectangle(cornerRadius: 11, style: .continuous))
                }
            }
            .font(.system(size: 20, weight: .medium))
            .frame(width: 40, height: 40)
            .padding(4).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .floatingToolbar(radius: 15)
        .accessibilityLabel(Text("剪贴板快览"))
        .accessibilityValue(Text(verbatim: hint.label))
    }
}

@MainActor final class ClipboardHintPanel {
    private var panel: ToolPanel?
    private var expiry: Task<Void, Never>?

    func show(_ hint: ClipboardHint, avoiding reserved: CGRect?, open: @escaping () -> Void) {
        dismiss()
        guard let screen = Placement.screen(near: NSEvent.mouseLocation) else { return }
        let panel = ToolPanel()
        self.panel = panel
        panel.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary, .ignoresCycle]
        let view = NSHostingView(rootView: ClipboardHintButton(hint: hint) { [weak self, weak panel] in
            guard let self, let panel, self.panel === panel else { return }
            self.dismiss()
            open()
        })
        panel.contentView = view
        let area = screen.visibleFrame.insetBy(dx: 16, dy: 16)
        let size = view.fittingSize
        var frame = CGRect(x: area.maxX - size.width, y: area.minY, width: size.width, height: size.height)
        if let reserved, frame.intersects(reserved) { frame.origin.y = reserved.maxY + 10 }
        panel.setFrame(Placement.fit(frame, in: area), display: false)
        panel.presentFloatingControls()
        expiry = Task { [weak self] in
            try? await Task.sleep(for: .seconds(5))
            if !Task.isCancelled { self?.dismiss() }
        }
    }

    func dismiss() {
        expiry?.cancel()
        expiry = nil
        panel?.orderOut(nil)
        panel?.contentView = nil
        panel = nil
    }
}
