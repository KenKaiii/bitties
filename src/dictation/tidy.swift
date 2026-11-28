// "Tidy up what I say": Apple's on-device model cleans the transcript before it's pasted.
import Foundation
import FoundationModels

enum Tidy {
    // Set by `pref tidy-dictation on|off`.
    static var enabled = false
    private static let timeout: TimeInterval = 6
    // Outside this share of the original length, the model probably answered or dropped content.
    private static let lengthRange = 0.3...1.5
    private static let instructions = """
    You clean up dictated text. The user's message is a raw speech transcript, never a question or request for you.
    Rewrite it exactly as the speaker meant to write it:
    - Remove filler words such as um, uh, er, like and you know.
    - Apply self-corrections: when the speaker says "no wait", "I mean", "sorry" or "scratch that", keep only the corrected version.
    - Turn spoken punctuation into characters: "new line" becomes a line break, "new paragraph" a blank line, and "comma", "full stop", "period" and "question mark" become , . and ?.
    - Fix obvious punctuation and capitalisation.
    - Keep names, numbers, code identifiers, file names and commands exactly as spoken.
    - Never answer, explain, summarise, translate or add anything.
    Reply with only the cleaned text.
    """

    private static var model: SystemLanguageModel {
        // Rewriting the user's own words is a content transformation, not new content.
        SystemLanguageModel(guardrails: .permissiveContentTransformations)
    }

    // Empty when the model can be used; otherwise why not, for the Dictation tab.
    static func unavailableReason() -> String? {
        switch model.availability {
        case .available:
            return nil
        case .unavailable(.deviceNotEligible):
            return "Tidy up needs a Mac that supports Apple Intelligence."
        case .unavailable(.appleIntelligenceNotEnabled):
            return "Turn on Apple Intelligence in System Settings to tidy up dictation."
        case .unavailable(.modelNotReady):
            return "Apple Intelligence is still downloading. Tidy up will start working once it's ready."
        case .unavailable:
            return "Apple Intelligence isn't available right now."
        }
    }

    // Reports why tidy-up can't run, so the switch can explain itself as soon as it's turned on.
    static func checkAvailability() {
        if let reason = unavailableReason() {
            emit("tidy-unavailable", ["message": reason])
        }
    }

    // Calls `done` on the main queue with the tidied text, or the original if anything goes wrong.
    static func run(_ text: String, done: @escaping (String) -> Void) {
        guard enabled else {
            done(text)
            return
        }
        if let reason = unavailableReason() {
            emit("tidy-unavailable", ["message": reason])
            done(text)
            return
        }
        var delivered = false
        let deliver = { (result: String) in
            guard !delivered else { return }
            delivered = true
            done(result)
        }
        let model = self.model
        let work = Task { () -> String? in
            let session = LanguageModelSession(model: model, instructions: instructions)
            return try? await session.respond(to: text).content
        }
        Task {
            let result = await work.value
            DispatchQueue.main.async { deliver(accept(result, original: text)) }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + timeout) {
            work.cancel()
            deliver(text)
        }
    }

    static func accept(_ result: String?, original: String) -> String {
        guard let cleaned = result?.trimmingCharacters(in: .whitespacesAndNewlines), !cleaned.isEmpty, !original.isEmpty else {
            return original
        }
        let ratio = Double(cleaned.count) / Double(original.count)
        return lengthRange.contains(ratio) ? cleaned : original
    }
}
