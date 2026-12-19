import AppKit
import SwiftUI

/// An uncommitted selection in the original image's bottom-left pixel grid.
@MainActor final class CaptureEditorCrop: ObservableObject {
    let image: CGImage
    @Published private(set) var rect: CGRect
    var full: CGRect { CGRect(origin: .zero, size: image.captureSize) }
    private enum Drag {
        case draw
        case move
        case resize(CaptureHandle, CGPoint)
    }
    private var drag: (mode: Drag, start: CGPoint, original: CGRect)?

    init(canvas: MarkupCanvas) throws {
        image = try canvas.cropPreview()
        rect = canvas.cropRect
    }

    func reset() {
        drag = nil
        rect = full
    }

    private func pixel(_ point: CGPoint, in frame: CGRect) -> CGPoint {
        CGPoint(x: min(full.width, max(0, ((point.x - frame.minX) * full.width / frame.width).rounded())),
                y: min(full.height, max(0, ((point.y - frame.minY) * full.height / frame.height).rounded())))
    }

    private func box(in frame: CGRect) -> CGRect {
        let sx = frame.width / full.width, sy = frame.height / full.height
        return CGRect(x: frame.minX + rect.minX * sx, y: frame.minY + rect.minY * sy,
                      width: rect.width * sx, height: rect.height * sy)
    }

    func begin(at point: CGPoint, in frame: CGRect) {
        let box = box(in: frame)
        let mode: Drag
        func distance(_ p: CGPoint) -> CGFloat { hypot(point.x - p.x, point.y - p.y) }
        let radius = box.contains(point) ? CaptureHandle.radius(in: box, limit: 8) : 8
        let handles = CaptureHandle.points(box)
        if let index = handles.indices.min(by: { distance(handles[$0].1) < distance(handles[$1].1) }),
           distance(handles[index].1) <= radius {
            mode = .resize(handles[index].0, CaptureHandle.points(rect)[index].1)
        } else if rect != full && box.contains(point) {
            mode = .move
        } else {
            guard frame.contains(point) else { return }
            mode = .draw
        }
        drag = (mode, pixel(point, in: frame), rect)
    }

    func update(at point: CGPoint, in frame: CGRect, ending: Bool) {
        guard let (mode, start, original) = drag else { return }
        if ending { drag = nil }
        let p = pixel(point, in: frame)
        let dx = p.x - start.x, dy = p.y - start.y
        let next: CGRect
        switch mode {
        case .draw:
            next = CGRect(x: start.x, y: start.y, width: dx, height: dy).standardized
        case .move:
            next = original.offsetBy(dx: min(full.width - original.maxX, max(-original.minX, dx)),
                                     dy: min(full.height - original.maxY, max(-original.minY, dy)))
        case .resize(let handle, let anchor):
            next = handle.resizing(original, to: CGPoint(x: (anchor.x + dx).rounded(), y: (anchor.y + dy).rounded()))
                .intersection(full)
        }
        let result = next.isEmpty ? original : next
        if rect != result { rect = result }
    }

    func draw(in context: CGContext, frame: CGRect) {
        context.drawRaster(image, in: frame)
        let box = context.pixelAlignedFrame(box(in: frame))
        context.setFillColor(CGColor(gray: 0, alpha: 0.52))
        context.addRect(frame)
        context.addRect(box)
        context.fillPath(using: .evenOdd)
        context.setLineWidth(1)
        if box.width > 48, box.height > 48 {
            context.saveGState()
            context.setShadow(offset: .zero, blur: 2, color: CGColor(gray: 0, alpha: 0.65))
            context.setStrokeColor(CGColor(gray: 1, alpha: 0.65))
            for fraction: CGFloat in [1.0 / 3, 2.0 / 3] {
                let x = box.minX + box.width * fraction, y = box.minY + box.height * fraction
                context.move(to: CGPoint(x: x, y: box.minY))
                context.addLine(to: CGPoint(x: x, y: box.maxY))
                context.move(to: CGPoint(x: box.minX, y: y))
                context.addLine(to: CGPoint(x: box.maxX, y: y))
            }
            context.strokePath()
            context.restoreGState()
        }
        context.setShadow(offset: .zero, blur: 3, color: CGColor(gray: 0, alpha: 0.75))
        context.setStrokeColor(NSColor.white.cgColor)
        context.stroke(box)
        context.setFillColor(NSColor.white.cgColor)
        let radius = CaptureHandle.radius(in: box, limit: 4)
        for (_, p) in CaptureHandle.points(box) {
            context.fillEllipse(in: CGRect(origin: p, size: .zero).insetBy(dx: -radius, dy: -radius))
        }
    }
}

struct CaptureCropActions: View {
    @ObservedObject var crop: CaptureEditorCrop
    let owner: CaptureController

    var body: some View {
        ToolbarIconButton(String(localized: "恢复完整图片"), "arrow.counterclockwise", action: {
            crop.reset()
            owner.editorWindow?.redraw()
        }).disabled(crop.rect == crop.full)
        Text("\(Int(crop.rect.width)) × \(Int(crop.rect.height)) px")
            .monospacedDigit().font(.callout).foregroundStyle(.secondary)
        Spacer()
        Button("取消", action: owner.cancelCrop).toolbarTooltip(String(localized: "取消裁剪"), shortcut: "Esc")
        Button("应用裁剪", action: owner.applyCrop)
            .buttonStyle(.borderedProminent)
            .toolbarTooltip(String(localized: "应用裁剪"), shortcut: "↵")
    }
}
