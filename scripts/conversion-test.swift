import Foundation

@main
struct ConversionTest {
    static func main() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        let destination = root.appendingPathComponent("a copy.png")
        let winner = ConversionOutput(destination)!
        let late = ConversionOutput(destination)!
        let failed = ConversionOutput(destination)!
        for stage in [winner, late, failed] {
            try Data(stage.file.path.utf8).write(to: stage.file)
        }
        precondition(winner.finish(error: nil) == nil)
        precondition(late.finish(error: nil) != nil)
        precondition(failed.finish(error: "failed") == "failed")
        let bytes = try Data(contentsOf: destination)
        precondition(bytes == Data(winner.file.path.utf8))
        let remaining = try FileManager.default.contentsOfDirectory(atPath: root.path)
        precondition(remaining == [destination.lastPathComponent])
        try FileManager.default.removeItem(at: destination)
        try FileManager.default.removeItem(at: root)
    }
}
