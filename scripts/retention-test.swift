import Foundation

@main
struct RetentionTest {
    static func main() throws {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try fm.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? fm.removeItem(at: root) }
        let dir = root.appendingPathComponent("media")
        try fm.createDirectory(at: dir, withIntermediateDirectories: false)
        let link = root.appendingPathComponent("link")
        try fm.createSymbolicLink(at: link, withDestinationURL: dir)
        for ext in ["png", "gif", "mp4"] {
            let clips = ext != "png"
            func next() -> URL { dir.appendingPathComponent("\(clips ? "clip" : "shot")-\(UUID().uuidString).\(ext)") }
            let owned = next(), foreign = next(), changed = next(), folder = next(), alias = next()
            for file in [owned, foreign, changed] { try Data([1]).write(to: file) }
            MediaRetention.mark(owned)
            MediaRetention.mark(changed)
            try Data([2, 3]).write(to: changed)
            try fm.createDirectory(at: folder, withIntermediateDirectories: false)
            let sentinel = folder.appendingPathComponent("keep")
            try Data([4]).write(to: sentinel)
            try fm.createSymbolicLink(at: alias, withDestinationURL: foreign)
            let later = Date().addingTimeInterval(90000)
            MediaRetention.prune(dir, clips: clips)
            MediaRetention.prune(link, clips: clips, now: later)
            precondition(fm.fileExists(atPath: owned.path))
            MediaRetention.prune(dir, clips: clips, now: later)
            precondition(!fm.fileExists(atPath: owned.path))
            for file in [foreign, changed, sentinel, alias] { precondition(fm.fileExists(atPath: file.path)) }
        }
    }
}
