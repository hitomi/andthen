import SwiftUI

/// The settings window and manager use the same preferences, including in a trial library.
struct PinMotionSettings: View {
    @ObservedObject var preferences: PinMotionPreferences
    var compact = false

    var body: some View {
        if compact {
            HStack(spacing: 14) {
                pausePicker.fixedSize()
                Divider().frame(height: 16)
                speed
            }.controlSize(.small)
        } else {
            pausePicker
            speed
        }
    }

    private var pausePicker: some View {
        Picker("暂停键", selection: $preferences.pauseKey) {
            ForEach(PinPauseKey.singles, id: \.self) { key in Text(key.title).tag(key) }
            Divider()
            ForEach(PinPauseKey.pairs, id: \.self) { key in Text(key.title).tag(key) }
        }.pickerStyle(.menu).help("按住以暂停所有贴窗移动并临时解除穿透")
    }

    private var speed: some View {
        PinSpeedSlider(title: String(localized: "默认速度"), speed: $preferences.speed, reset: { preferences.speed = 1 },
                       canReset: preferences.speed != 1, resetTitle: String(localized: "恢复 1×"))
    }
}

struct PinMotionControls: View {
    @ObservedObject var session: PinSession
    @ObservedObject var preferences: PinMotionPreferences

    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            Picker("移动方式", selection: Binding(get: { session.motionMode }, set: { mode in
                session.setOptionsOpen(false)
                session.setMotionMode(mode)
            })) {
                ForEach(PinMotionMode.allCases, id: \.self) { mode in
                    Label(L10n.text(mode.rawValue), systemImage: mode.symbol).tag(mode)
                }
            }.pickerStyle(.menu)
            PinSpeedSlider(title: String(localized: "移动速度"), speed: Binding(
                get: { session.motionSpeed },
                set: { session.customMotionSpeed = $0 }),
                reset: { session.customMotionSpeed = nil }, canReset: session.customMotionSpeed != nil,
                resetTitle: String(localized: "使用默认速度 ") + PinSpeedSlider.label(preferences.speed))
            Text("按住 \(preferences.pauseKey.title) 暂停移动并临时解除穿透。")
                .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        }
    }
}

struct PinSpeedSlider: View {
    let title: String
    @Binding var speed: Double
    let reset: () -> Void
    let canReset: Bool
    let resetTitle: String

    static func label(_ value: Double) -> String {
        value.formatted(.number.precision(.fractionLength(0...2))) + "×"
    }

    var body: some View {
        HStack(spacing: 7) {
            Text(title).fixedSize()
            Slider(value: $speed, in: PinMotionPreferences.speedRange, step: 0.25)
                .accessibilityLabel(title).accessibilityValue(Self.label(speed))
            Text(Self.label(speed)).monospacedDigit().frame(width: 44, alignment: .trailing)
            Button(action: reset) {
                Image(systemName: "arrow.counterclockwise").frame(width: 19, height: 19)
            }.buttonStyle(.borderless).disabled(!canReset).help(resetTitle).accessibilityLabel(resetTitle)
        }
    }
}
