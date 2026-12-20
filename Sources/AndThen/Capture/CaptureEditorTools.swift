import SwiftUI

/// A permanent tool rail leaves the image unobstructed, including during a stroke.
struct CaptureEditorTools: View {
    @ObservedObject var owner: CaptureController
    @ObservedObject var canvas: MarkupCanvas

    @State private var showingTools = false

    private func select(_ tool: CaptureTool) {
        showingTools = false
        if owner.picking { owner.togglePicker() }
        canvas.tool = canvas.tool == tool ? .select : tool
    }

    private func group(_ tools: [CaptureTool]) -> some View {
        ForEach(tools) { tool in
            ToolbarIconButton(owner.preferences.title(for: .tool(tool)), tool.symbol,
                              selected: !owner.picking && canvas.tool == tool) { select(tool) }
        }
    }

    private var divider: some View { Divider().padding(.vertical, 3) }

    private var picker: some View {
        ToolbarIconButton(owner.preferences.title(for: .picker), "eyedropper", selected: owner.picking) {
            owner.togglePicker()
        }
    }

    private var fullRail: some View {
        VStack(spacing: 3) {
            group([.select, .pen, .text, .number])
            divider
            group([.rectangle, .oval, .line, .arrow, .measure])
            divider
            group([.mosaic, .blur, .mask])
            divider
            group([.spotlight, .lens, .watermark])
            divider
            picker
        }
    }

    private var compactRail: some View {
        GeometryReader { geometry in
            let count = max(0, Int((geometry.size.height - 10) / 33) - 2)
            let favorites = Array(owner.preferences.toolbarTools(compact: false).prefix(count))
            let overflow = !owner.picking && !favorites.contains(canvas.tool)
            VStack(spacing: 3) {
                group(favorites)
                ToolbarIconButton(String(localized: "更多标注"), overflow ? canvas.tool.symbol : "square.grid.2x2", selected: overflow) {
                    showingTools.toggle()
                }
                .popover(isPresented: $showingTools, arrowEdge: .trailing) {
                    MarkupToolPicker(canvas: canvas, keys: owner.preferences.keys, activate: select)
                        .background(Color(nsColor: .windowBackgroundColor))
                }
                divider
                picker
            }
        }
    }

    var body: some View {
        ViewThatFits(in: .vertical) {
            fullRail.fixedSize()
            compactRail
        }
        .frame(width: 32).padding(.vertical, 10)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .disabled(owner.busy || owner.editorCrop != nil)
        .overlay(alignment: .trailing) { Color(nsColor: .separatorColor).frame(width: 1) }
    }
}

/// Editing commands stay on the left. Output destinations stay at the trailing edge.
struct CaptureEditorActions: View {
    @ObservedObject var owner: CaptureController
    @ObservedObject var canvas: MarkupCanvas
    let compact: Bool
    let busy: Bool

    var body: some View {
        HStack(spacing: 4) {
            if let crop = owner.editorCrop {
                CaptureCropActions(crop: crop, owner: owner)
            } else if owner.picking {
                ToolbarIconButton(String(localized: "取消取色"), "xmark") { owner.togglePicker() }
                Text("点按复制颜色 · Esc 取消").foregroundStyle(.secondary)
                Spacer()
            } else {
                ToolbarIconButton(String(localized: "撤销"), "arrow.uturn.backward", shortcut: "⌘Z") { canvas.undoStep() }
                    .disabled(!canvas.canUndo)
                ToolbarIconButton(String(localized: "重做"), "arrow.uturn.forward", shortcut: "⇧⌘Z") { canvas.redoStep() }
                    .disabled(!canvas.canRedo)
                ToolbarIconButton(String(localized: "裁剪"), "crop", action: owner.beginCrop)
                ToolbarIconButton(String(localized: "删除标注"), "trash", shortcut: "⌫") { canvas.deleteSelection() }
                    .disabled(canvas.selected == nil)
                ToolbarIconButton(canvas.correction.map { String(localized: "修正为\($0.label)") } ?? String(localized: "修正手绘形状"),
                                  "wand.and.stars") { canvas.acceptCorrection() }
                    .disabled(canvas.correction == nil)
                Spacer(minLength: 0)
                if !compact {
                    Text("\(Int(canvas.outputSize.width)) × \(Int(canvas.outputSize.height)) px")
                        .monospacedDigit().font(.callout).foregroundStyle(.secondary)
                    Spacer(minLength: 0)
                    ToolbarIconButton(String(localized: "复制识别文字"), "text.viewfinder") { owner.recognize(qr: false) }
                    QRButton(detected: !owner.detectedCodes.isEmpty) { owner.recognize(qr: true) }
                    ToolbarIconButton(String(localized: "AI 模板"), "sparkles") { owner.commit(.ai) }
                }
                ToolbarMenu(String(localized: "更多操作")) {
                    if compact {
                        Button("复制识别文字", systemImage: "text.viewfinder") { owner.recognize(qr: false) }
                        Button("识别二维码", systemImage: "qrcode.viewfinder") { owner.recognize(qr: true) }
                        Button("AI 模板…", systemImage: "sparkles") { owner.commit(.ai) }
                    }
                    Divider()
                    CaptureAlternateSaveButton(owner: owner)
                }.qrIndicator(compact && !owner.detectedCodes.isEmpty)
                Divider().frame(height: 20).padding(.horizontal, 4)
                ToolbarIconButton(String(localized: "贴屏"), "pin") { owner.commit(.pin) }
                Button { owner.commit(.export) } label: {
                    CaptureSaveIcon().frame(width: 30, height: 30)
                }.buttonStyle(ToolbarButtonStyle()).toolbarTooltip(String(localized: "保存文件…"))
                Button(action: owner.confirm) {
                    HStack(spacing: 5) {
                        if busy { ProgressView().controlSize(.small) }
                        else { Image(systemName: "checkmark") }
                        Text(owner.confirmTitle)
                    }
                    .frame(width: 96, height: 22)
                }
                .buttonStyle(.borderedProminent)
                .toolbarTooltip(owner.confirmTitle, shortcut: "↵")
                .padding(.leading, 4)
            }
        }
        .padding(.horizontal, 12).frame(maxWidth: .infinity, maxHeight: .infinity)
        .overlay(alignment: .top) { Color(nsColor: .separatorColor).frame(height: 1) }
        .disabled(owner.busy)
    }
}
