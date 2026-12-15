import Foundation

enum MediaRetention {
    private static let key = "com.bitties.app.capture"

    static func isDirectory(_ dir: URL) -> Bool {
        var info = stat()
        return lstat(dir.path, &info) == 0 && info.st_mode & S_IFMT == S_IFDIR && info.st_uid == geteuid()
    }

    // Bind the marker to this file, not just a name that could be reused.
    private static func receipt(_ file: URL, _ info: stat) -> [UInt8] {
        Array("\(file.lastPathComponent):\(info.st_dev):\(info.st_ino):\(info.st_size):\(info.st_mtimespec.tv_sec):\(info.st_mtimespec.tv_nsec)".utf8)
    }

    private static func regular(_ file: URL) -> stat? {
        var info = stat()
        guard lstat(file.path, &info) == 0, info.st_mode & S_IFMT == S_IFREG,
              info.st_uid == geteuid(), info.st_nlink == 1 else { return nil }
        return info
    }

    static func mark(_ file: URL) {
        guard let info = regular(file) else { return }
        let bytes = receipt(file, info)
        _ = setxattr(file.path, key, bytes, bytes.count, 0, XATTR_NOFOLLOW | XATTR_CREATE)
    }

    static func prune(_ dir: URL, clips: Bool, now: Date = Date()) {
        guard isDirectory(dir), let files = try? FileManager.default.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil) else { return }
        let cutoff = now.timeIntervalSince1970 - 86400
        for file in files {
            let name = file.deletingPathExtension().lastPathComponent
            let prefix = clips ? "clip-" : "shot-"
            let id = String(name.dropFirst(prefix.count))
            guard name.hasPrefix(prefix), UUID(uuidString: id)?.uuidString == id,
                  (clips ? ["mp4", "gif"] : ["png"]).contains(file.pathExtension),
                  let info = regular(file), Double(info.st_mtimespec.tv_sec) + 1 < cutoff else { continue }
            let expected = receipt(file, info)
            var bytes = [UInt8](repeating: 0, count: expected.count)
            guard getxattr(file.path, key, &bytes, expected.count, 0, XATTR_NOFOLLOW) == expected.count,
                  bytes == expected, let current = regular(file), receipt(file, current) == expected else { continue }
            // Unlike removeItem, unlink can never recurse into a replacement folder.
            _ = unlink(file.path)
        }
    }
}
