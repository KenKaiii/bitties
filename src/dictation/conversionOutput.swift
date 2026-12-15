import Darwin
import Foundation

struct ConversionOutput {
    let destination: URL
    let file: URL
    private let directory: URL

    init?(_ destination: URL) {
        self.destination = destination
        directory = destination.deletingLastPathComponent().appendingPathComponent(".bitties-\(UUID())")
        guard mkdir(directory.path, 0o700) == 0 else { return nil }
        file = directory.appendingPathComponent(destination.lastPathComponent)
    }

    func finish(error: String?) -> String? {
        defer {
            unlink(file.path)
            rmdir(directory.path)
        }
        if let error { return error }
        // A different writer may have claimed the name during export.
        if renamex_np(file.path, destination.path, UInt32(RENAME_EXCL)) == 0 { return nil }
        return errno == EEXIST ? "\(destination.lastPathComponent) already exists." : "Couldn't save \(destination.lastPathComponent)."
    }
}
