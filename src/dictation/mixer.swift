// Volume mixer: per-app levels through Core Audio process taps. Below 100% an app's audio is tapped
// (which mutes it), scaled, and played on the default output. The taps end with the helper, so a
// quit or a crash can only ever bring an app back to full volume, never leave it silent.
import AppKit
import CoreAudio
import Synchronization

final class Mixer {
    struct Source {
        let app: String
        let name: String
        let processes: [AudioObjectID]
    }

    // Levels below 100%, for this session only.
    private var levels: [String: Float] = [:]
    private var taps: [String: AppTap] = [:]
    private var listening = false

    func list() {
        let sources = Self.sources()
        refresh(sources)
        let rows = sources.map { ["app": $0.app, "name": $0.name, "level": Double(levels[$0.app] ?? 1)] as [String: Any] }
        guard let data = try? JSONSerialization.data(withJSONObject: rows),
              let json = String(data: data, encoding: .utf8) else { return }
        emit("mixer", ["text": json])
    }

    func set(app: String, level: Float) {
        let level = min(max(level, 0), 1)
        guard level < 0.995 else {
            levels[app] = nil
            taps.removeValue(forKey: app)?.stop()
            return
        }
        levels[app] = level
        if let tap = taps[app] {
            tap.gain = level
            return
        }
        guard let source = Self.sources().first(where: { $0.app == app }) else { return }
        AudioPermission.whenAllowed { [weak self] allowed in
            // The slider may have moved on while macOS asked; the latest level wins.
            guard let self, let latest = self.levels[app], self.taps[app] == nil else { return }
            guard allowed else {
                self.levels[app] = nil
                emit("mixer-error", ["message": "Allow Bitties under Screen & System Audio Recording to change app volumes."])
                self.list()
                return
            }
            self.start(source, level: latest)
        }
    }

    func stopAll() {
        for tap in taps.values { tap.stop() }
        taps.removeAll()
        levels.removeAll()
    }

    private func start(_ source: Source, level: Float) {
        listenForOutputChanges()
        do {
            taps[source.app] = try AppTap(processes: source.processes, gain: level)
        } catch {
            levels[source.app] = nil
            emit("mixer-error", ["message": "Couldn't change \(source.name)'s volume (\(error.localizedDescription))."])
        }
    }

    // An app that starts another audio process (a new browser tab) gets a tap that covers it too.
    private func refresh(_ sources: [Source]) {
        for source in sources {
            guard let tap = taps[source.app], let level = levels[source.app],
                  Set(tap.processes) != Set(source.processes) else { continue }
            tap.stop()
            taps[source.app] = nil
            start(source, level: level)
        }
    }

    // New headphones or speakers: every tap is rebuilt to play there.
    private func listenForOutputChanges() {
        guard !listening else { return }
        listening = true
        var address = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDefaultOutputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        AudioObjectAddPropertyListenerBlock(AudioObjectID(kAudioObjectSystemObject), &address, .main) { [weak self] _, _ in
            guard let self else { return }
            let sources = Self.sources()
            for (app, tap) in self.taps {
                tap.stop()
                self.taps[app] = nil
                if let source = sources.first(where: { $0.app == app }), let level = self.levels[app] {
                    self.start(source, level: level)
                }
            }
        }
    }

    // Processes playing sound right now, grouped by the app responsible for them (Safari for its web pages).
    static func sources() -> [Source] {
        var groups: [String: (name: String, processes: [AudioObjectID])] = [:]
        var order: [String] = []
        let own = getpid()
        for process in CoreAudioProperty.objects(AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyProcessObjectList) {
            guard CoreAudioProperty.uint32(process, kAudioProcessPropertyIsRunningOutput) == 1,
                  let pid = CoreAudioProperty.pid(process), pid != own else { continue }
            let owner = responsiblePID(pid)
            let app = NSRunningApplication(processIdentifier: owner) ?? NSRunningApplication(processIdentifier: pid)
            let bundle = CoreAudioProperty.string(process, kAudioProcessPropertyBundleID)
            let id = app?.bundleIdentifier ?? bundle.flatMap { $0.isEmpty ? nil : $0 } ?? "pid:\(owner)"
            let name = app?.localizedName ?? processName(owner) ?? bundle?.split(separator: ".").last.map(String.init) ?? "Process \(owner)"
            if groups[id] == nil {
                groups[id] = (name, [])
                order.append(id)
            }
            groups[id]?.processes.append(process)
        }
        return order.compactMap { id in groups[id].map { Source(app: id, name: $0.name, processes: $0.processes) } }
    }

    // A command-line player like afplay has no app, only its executable's name.
    private static func processName(_ pid: pid_t) -> String? {
        var buffer = [CChar](repeating: 0, count: 256)
        guard proc_name(pid, &buffer, UInt32(buffer.count)) > 0 else { return nil }
        let name = String(decoding: buffer.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }, as: UTF8.self)
        return name.isEmpty ? nil : name
    }

    private typealias ResponsibleFunction = @convention(c) (pid_t) -> pid_t
    // Not public API, so looked up at run time; without it each process stands alone.
    private static let responsible: ResponsibleFunction? = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "responsibility_get_pid_responsible_for_pid")
        .map { unsafeBitCast($0, to: ResponsibleFunction.self) }

    private static func responsiblePID(_ pid: pid_t) -> pid_t {
        guard let responsible else { return pid }
        let owner = responsible(pid)
        return owner > 0 ? owner : pid
    }
}

// One app's tap: a private aggregate device with the default output and the tap, and an IO proc
// that copies the tapped audio to the output at `gain`.
final class AppTap {
    // Shared with the real-time IO thread, which only reads it.
    private final class Level: Sendable {
        let bits = Atomic<UInt32>(0)
    }

    let processes: [AudioObjectID]
    private let level = Level()
    private var tapID = AudioObjectID(kAudioObjectUnknown)
    private var aggregateID = AudioObjectID(kAudioObjectUnknown)
    private var procID: AudioDeviceIOProcID?

    var gain: Float {
        get { Float(bitPattern: level.bits.load(ordering: .relaxed)) }
        set { level.bits.store(newValue.bitPattern, ordering: .relaxed) }
    }

    init(processes: [AudioObjectID], gain: Float) throws {
        self.processes = processes
        self.gain = gain
        do {
            try build()
        } catch {
            stop()
            throw error
        }
    }

    private func build() throws {
        let description = CATapDescription(stereoMixdownOfProcesses: processes)
        description.uuid = UUID()
        description.muteBehavior = .mutedWhenTapped
        description.isPrivate = true
        try check(AudioHardwareCreateProcessTap(description, &tapID))
        guard let output = CoreAudioProperty.defaultOutputUID() else { throw MixerError.noOutput }
        let settings: [String: Any] = [
            kAudioAggregateDeviceNameKey: "Bitties Mixer",
            kAudioAggregateDeviceUIDKey: UUID().uuidString,
            kAudioAggregateDeviceMainSubDeviceKey: output,
            kAudioAggregateDeviceIsPrivateKey: true,
            kAudioAggregateDeviceIsStackedKey: false,
            kAudioAggregateDeviceTapAutoStartKey: true,
            kAudioAggregateDeviceSubDeviceListKey: [[kAudioSubDeviceUIDKey: output]],
            kAudioAggregateDeviceTapListKey: [[
                kAudioSubTapDriftCompensationKey: true,
                kAudioSubTapUIDKey: description.uuid.uuidString,
            ]],
        ]
        try check(AudioHardwareCreateAggregateDevice(settings as CFDictionary, &aggregateID))
        let level = self.level
        try check(AudioDeviceCreateIOProcIDWithBlock(&procID, aggregateID, nil) { _, input, _, output, _ in
            AppTap.play(input, into: output, gain: Float(bitPattern: level.bits.load(ordering: .relaxed)))
        })
        try check(AudioDeviceStart(aggregateID, procID))
    }

    // Runs on Core Audio's real-time thread: no locks, no allocation.
    private static func play(_ input: UnsafePointer<AudioBufferList>, into output: UnsafeMutablePointer<AudioBufferList>, gain: Float) {
        let sources = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: input))
        let targets = UnsafeMutableAudioBufferListPointer(output)
        for (index, target) in targets.enumerated() {
            guard let out = target.mData?.assumingMemoryBound(to: Float.self) else { continue }
            let outChannels = Int(max(target.mNumberChannels, 1))
            let outSamples = Int(target.mDataByteSize) / MemoryLayout<Float>.size
            out.update(repeating: 0, count: outSamples)
            // The stereo tap goes to the first output stream's first two channels.
            guard index == 0, let source = sources.first, let samples = source.mData?.assumingMemoryBound(to: Float.self) else { continue }
            let inChannels = Int(max(source.mNumberChannels, 1))
            let frames = min(outSamples / outChannels, Int(source.mDataByteSize) / MemoryLayout<Float>.size / inChannels)
            for frame in 0..<frames {
                for channel in 0..<min(outChannels, 2) {
                    out[frame * outChannels + channel] = samples[frame * inChannels + min(channel, inChannels - 1)] * gain
                }
            }
        }
    }

    func stop() {
        if aggregateID != kAudioObjectUnknown {
            if let procID {
                AudioDeviceStop(aggregateID, procID)
                AudioDeviceDestroyIOProcID(aggregateID, procID)
            }
            AudioHardwareDestroyAggregateDevice(aggregateID)
        }
        if tapID != kAudioObjectUnknown { AudioHardwareDestroyProcessTap(tapID) }
        procID = nil
        aggregateID = AudioObjectID(kAudioObjectUnknown)
        tapID = AudioObjectID(kAudioObjectUnknown)
    }

    private func check(_ status: OSStatus) throws {
        guard status == noErr else { throw MixerError.status(status) }
    }
}

enum MixerError: LocalizedError {
    case status(OSStatus)
    case noOutput

    var errorDescription: String? {
        switch self {
        case let .status(status): "Core Audio error \(status)"
        case .noOutput: "no sound output"
        }
    }
}

enum CoreAudioProperty {
    private static func address(_ selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    }

    static func objects(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector) -> [AudioObjectID] {
        var address = address(selector)
        var size: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(object, &address, 0, nil, &size) == noErr, size > 0 else { return [] }
        var ids = [AudioObjectID](repeating: 0, count: Int(size) / MemoryLayout<AudioObjectID>.size)
        guard AudioObjectGetPropertyData(object, &address, 0, nil, &size, &ids) == noErr else { return [] }
        return Array(ids.prefix(Int(size) / MemoryLayout<AudioObjectID>.size))
    }

    static func uint32(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector) -> UInt32? {
        var address = address(selector)
        var value: UInt32 = 0
        var size = UInt32(MemoryLayout<UInt32>.size)
        return AudioObjectGetPropertyData(object, &address, 0, nil, &size, &value) == noErr ? value : nil
    }

    static func pid(_ process: AudioObjectID) -> pid_t? {
        var address = address(kAudioProcessPropertyPID)
        var value: pid_t = 0
        var size = UInt32(MemoryLayout<pid_t>.size)
        return AudioObjectGetPropertyData(process, &address, 0, nil, &size, &value) == noErr ? value : nil
    }

    static func string(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector) -> String? {
        var address = address(selector)
        var value: Unmanaged<CFString>?
        var size = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
        guard AudioObjectGetPropertyData(object, &address, 0, nil, &size, &value) == noErr else { return nil }
        return value?.takeRetainedValue() as String?
    }

    static func defaultOutputUID() -> String? {
        guard let device = uint32(AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyDefaultOutputDevice),
              device != kAudioObjectUnknown else { return nil }
        return string(device, kAudioDevicePropertyDeviceUID)
    }
}

// System Audio Recording has no public way to ask; TCC's own calls are looked up at run time,
// and without them the tap is simply tried (macOS asks on its own then).
enum AudioPermission {
    private typealias Preflight = @convention(c) (CFString, CFDictionary?) -> Int
    private typealias Request = @convention(c) (CFString, CFDictionary?, @escaping @convention(block) (Bool) -> Void) -> Void
    private static let service = "kTCCServiceAudioCapture" as CFString
    private static let tcc = dlopen("/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC", RTLD_NOW)

    static func whenAllowed(_ done: @escaping (Bool) -> Void) {
        guard let tcc, let preflightSymbol = dlsym(tcc, "TCCAccessPreflight") else {
            done(true)
            return
        }
        let preflight = unsafeBitCast(preflightSymbol, to: Preflight.self)
        switch preflight(service, nil) {
        case 0: done(true)
        case 1: done(false)
        default:
            guard let requestSymbol = dlsym(tcc, "TCCAccessRequest") else {
                done(true)
                return
            }
            unsafeBitCast(requestSymbol, to: Request.self)(service, nil) { granted in
                DispatchQueue.main.async { done(granted) }
            }
        }
    }
}
