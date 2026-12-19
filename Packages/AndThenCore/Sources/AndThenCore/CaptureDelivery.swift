/// Default confirmation respects an explicit text copy for the rest of the
/// edit. Explicit image copy and export remain separate commands.
public enum CaptureDelivery: String, Sendable, Decodable {
    case copyImage, saveOnly

    public mutating func copyText(_ text: String, using copy: (String) throws -> Void) throws {
        try copy(text)
        self = .saveOnly
    }
}
