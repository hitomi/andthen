import SwiftUI

/// A transient notice may be truncated or missed, especially for a long path
/// on a disconnected drive. Keep the details available without taking focus.
struct RecordingWarningBar: View {
    @ObservedObject var recorder: RecordingController

    var body: some View {
        if let issue = recorder.warning {
            RecordingWarningView(issue: issue, dismiss: recorder.dismissWarning)
        }
    }
}

struct RecordingWarningView: View {
    let issue: RecordingWarning
    let dismiss: () -> Void
    @State var expanded = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                Image(systemName: "exclamationmark.triangle.fill")
                    .foregroundStyle(.orange).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(issue.title).font(.callout.weight(.medium))
                    Text(verbatim: issue.file.lastPathComponent)
                        .font(.caption).foregroundStyle(.secondary)
                        .lineLimit(1).truncationMode(.middle)
                }
                Spacer(minLength: 0)
                Button(expanded ? "收起" : "详情") { expanded.toggle() }
                    .controlSize(.small)
                Button("关闭录屏提示", systemImage: "xmark", action: dismiss)
                    .labelStyle(.iconOnly).buttonStyle(.borderless)
                    .foregroundStyle(.secondary).help("关闭录屏提示")
            }
            if expanded {
                ScrollView {
                    Text(verbatim: issue.fullMessage)
                        .font(.callout).textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .scrollBounceBehavior(.basedOnSize)
                .frame(maxHeight: 126)
                .padding(.leading, 24)
            }
        }
        .padding(.vertical, 10).padding(.horizontal, 16)
        .background(.background)
        .overlay(alignment: .bottom) { Divider() }
    }
}
