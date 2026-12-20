import AppKit

/// Build a fresh native menu from the current pin, including when the
/// toolbar is absent and the whole window is only an icon.
@MainActor
extension PinSession {
    func contextMenu() -> NSMenu {
        let menu = NSMenu()
        menu.autoenablesItems = false
        let folded = state.folded
        menu.addItem(PinCommand(folded ? "展开" : "折叠为图标", folded ? "plus" : "minus", action: fold))
        menu.addItem(.separator())

        if let playback {
            let play = PinCommand(playback.playing ? "暂停" : "播放", playback.playing ? "pause" : "play") {
                if self.state.folded { self.fold() }
                playback.toggle()
            }
            play.isEnabled = playback.duration > 0
            menu.addItem(play)
            menu.addItem(PinCommand("静音", "speaker.slash", checked: playback.muted, action: playback.toggleMute))
            menu.addItem(PinCommand("循环播放", "repeat", checked: playback.looping) { playback.looping.toggle() })
        } else if document != nil {
            menu.addItem(PinCommand("复制图片", "doc.on.doc", action: copyContent))
            menu.addItem(PinCommand("编辑标注", "pencil.tip", action: edit))
            menu.addItem(PinCommand("灰度预览", "circle.lefthalf.filled", checked: state.sampling.effect == .gray,
                                    action: toggleGrayscale))
            menu.addItem(PinCommand("识别文字", "text.viewfinder", action: recognizeText))
            menu.addItem(PinCommand("导出 PNG…", "square.and.arrow.up") { self.exportPNG() })
        } else {
            menu.addItem(PinCommand("复制文字", "doc.on.doc", action: copyContent))
            if noteID != nil {
                menu.addItem(PinCommand(editingNote ? "完成编辑" : "编辑笔记", "square.and.pencil") {
                    if self.state.folded { self.fold() }
                    self.toggleNoteEditor()
                })
            } else if owner?.notes != nil {
                menu.addItem(PinCommand("转为笔记并编辑", "note.text.badge.plus") {
                    if self.state.folded { self.fold() }
                    self.owner?.convertToNote(self)
                })
            }
        }

        menu.addItem(.separator())
        let motion = NSMenu()
        motion.autoenablesItems = false
        for mode in PinMotionMode.allCases {
            motion.addItem(PinCommand(mode.rawValue, mode.symbol, checked: mode == motionMode) {
                self.setMotionMode(mode)
            })
        }
        let modes = NSMenuItem(title: String(localized: "移动方式"), action: nil, keyEquivalent: "")
        modes.submenu = motion
        menu.addItem(modes)
        menu.addItem(PinCommand(state.pass ? "关闭鼠标穿透" : "开启鼠标穿透", "cursorarrow", action: toggleClickThrough))
        menu.addItem(.separator())
        menu.addItem(PinCommand("隐藏", "eye.slash") { self.hide(true) })
        menu.addItem(PinCommand("关闭贴窗", "xmark") { self.owner?.close(self) })
        return menu
    }

    func copyContent() {
        setOptionsOpen(false)
        if let text = state.text { owner?.copy(text: text) }
        else { useCurrentImage { owner?.copy(document: $0) } }
    }

    func recognizeText() {
        setOptionsOpen(false)
        useCurrentImage { owner?.onRecognizeText?($0, self) }
    }

    func toggleGrayscale() {
        apply(effect: state.sampling.effect == .gray ? .original : .gray)
    }

    func toggleClickThrough() {
        setOptionsOpen(false)
        setPass(!state.pass)
        if state.pass {
            owner?.message(String(localized: "按住 \(motionPreferences.pauseKey.title) 临时解除穿透，或在「管理贴窗」中关闭。"))
        }
    }
}

@MainActor
private final class PinCommand: NSMenuItem {
    private let performAction: () -> Void

    init(_ key: String, _ symbol: String, checked: Bool = false, action: @escaping () -> Void) {
        performAction = action
        super.init(title: L10n.text(key), action: #selector(invoke), keyEquivalent: "")
        target = self
        image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
        state = checked ? .on : .off
    }

    required init(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    @objc private func invoke() { performAction() }
}
