import AndThenVision
import AppKit
import CAndThenDesktop
import Vision

// Rust starts the process and owns the table. Bind the devices on the main thread.
@_cdecl("andthen_install_macos")
@MainActor public func installMacAdapter(_ table: UnsafeMutablePointer<AndThenHost>) {
    table.initialize(to: AndThenHost(
        vision_languages: { fast, sink, emit in
            let request = VNRecognizeTextRequest()
            request.recognitionLevel = fast ? .fast : .accurate
            request.usesLanguageCorrection = true
            do {
                for var tag in try request.supportedRecognitionLanguages() {
                    tag.withUTF8 { emit?(sink, true, AndThenMediaBytes(bytes: $0.baseAddress, length: $0.count)) }
                }
            } catch {
                var issue = error.localizedDescription
                issue.withUTF8 { emit?(sink, false, AndThenMediaBytes(bytes: $0.baseAddress, length: $0.count)) }
            }
        },
        connect: { mode, tags, count in MainActor.assumeIsolated {
            VisionDevice.languages = nil
            if mode >= 0, let tags, count > 0 {
                let languages = UnsafeBufferPointer(start: tags, count: count).map {
                    String(decoding: UnsafeBufferPointer(start: $0.bytes, count: $0.length), as: UTF8.self)
                }
                VisionDevice.languages = (mode == 1, languages)
            }
            PictureCodec.install()
            NativeRecording.install()
            NativeCamera.install()
            return true
        } },
        media: NativeMedia.ports))
}
