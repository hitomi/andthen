import AndThenVision
import AppKit
import CAndThenDesktop

enum NativeMedia {
    private static func text(_ field: AndThenMediaBytes) -> String {
        String(decoding: UnsafeBufferPointer(start: field.bytes, count: field.length), as: UTF8.self)
    }

    static let ports = AndThenMediaPorts(
        vision: VisionDevice.ports,
        video: AVDevice.ports,
        probe: { path, cover, owner, complete in
            guard let owner, let complete else { return nil }
            let task = NativeMovieProbe(NativeMedia.text(path), cover: cover, owner: owner, complete: complete)
            return Unmanaged.passRetained(task).toOpaque()
        },
        release_probe: { task in
            if let task { Unmanaged<NativeMovieProbe>.fromOpaque(task).release() }
        }
    )
}
