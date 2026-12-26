import Darwin
import Foundation
import TOMLKit

/// A setup draft is separate from the auto-saved Settings model.
struct ConfigurationSetupDraft: Sendable {
    enum Mode: String, CaseIterable, Identifiable, Sendable {
        case local, gateway, ets

        var id: Self { self }
        var title: String {
            switch self {
            case .local: String(localized: "Standard setup")
            case .gateway: String(localized: "KNX gateway")
            case .ets: String(localized: "KNX device (ETS)")
            }
        }
        var summary: String {
            switch self {
            case .local: String(localized: "Create a playback zone and configure integrations later.")
            case .gateway: String(localized: "Connect to a KNX/IP gateway. Group addresses are configured in SnapDog.")
            case .ets: String(localized: "Commission SnapDog in ETS. ETS supplies zones and group addresses.")
            }
        }
        var symbol: String {
            switch self {
            case .local: "speaker.wave.2"
            case .gateway: "network"
            case .ets: "switch.2"
            }
        }
    }

    var mode: Mode = .local
    var zoneName = ""
    var gateway = ""
    var individualAddress = ""
    var startProgrammingMode = false
    var enableNetworkSpeakers = false

    var trimmedZone: String { zoneName.trimmingCharacters(in: .whitespacesAndNewlines) }
    var trimmedGateway: String { gateway.trimmingCharacters(in: .whitespacesAndNewlines) }
    var trimmedAddress: String { individualAddress.trimmingCharacters(in: .whitespacesAndNewlines) }
}

enum ConfigurationSetup {
    // Recorded verbatim by the destructive recovery flow. Only this known, local-only
    // template and a missing file can start a wizard that offers mode selection.
    static let emptyTemplate = """
    [http]
    bind = "127.0.0.1"
    port = 5555

    [snapcast]
    streaming_bind = "127.0.0.1"

    """

    struct Baseline: Identifiable {
        let id = UUID()
        fileprivate let url: URL
        fileprivate let bytes: Data?
        let offersModeChoice: Bool

        var destination: URL { url }
    }

    struct Candidate {
        fileprivate let baseline: Baseline
        let bytes: Data
    }

    enum SetupError: LocalizedError {
        case changed, unsupportedFile, zoneRequired, gatewayRequired, addressRequired

        var errorDescription: String? {
            switch self {
            case .changed: String(localized: "The configuration changed on disk. Reload it before applying this change.")
            case .unsupportedFile: String(localized: "This configuration must be edited in Settings or in the TOML file.")
            case .zoneRequired: String(localized: "Enter a name for the first zone.")
            case .gatewayRequired: String(localized: "Enter the address of the KNX/IP gateway.")
            case .addressRequired: String(localized: "Enter the KNX individual address assigned to SnapDog.")
            }
        }
    }

    static func begin(at url: URL) throws -> Baseline {
        let bytes = try readExisting(at: url)
        if let bytes {
            let root = try readTable(bytes)
            // Treat a file with unmodeled, existing settings as a zone-only repair. Do
            // not change its active integrations or reinterpret ETS as TOML mode.
            if let zones = root["zone"], zones.array?.isEmpty != true { throw SetupError.unsupportedFile }
            if let value = root["knx"] {
                guard let knx = value.table else { throw SetupError.unsupportedFile }
                if (knx["role"]?.string ?? knx["mode"]?.string) == "device" { throw SetupError.unsupportedFile }
            }
        }
        return Baseline(url: url, bytes: bytes, offersModeChoice: bytes == nil || bytes == Data(emptyTemplate.utf8))
    }

    static func prepare(_ draft: ConfigurationSetupDraft, from baseline: Baseline) throws -> Candidate {
        let root = try readTable(baseline.bytes ?? Data(emptyTemplate.utf8))
        let mode = baseline.offersModeChoice ? draft.mode : .local
        if baseline.offersModeChoice && mode != .ets && draft.enableNetworkSpeakers,
           let snapcast = root["snapcast"]?.table {
            snapcast.remove(at: "streaming_bind")
            root["snapcast"] = snapcast
        }
        if mode != .ets {
            guard !draft.trimmedZone.isEmpty else { throw SetupError.zoneRequired }
            let zone = TOMLTable()
            zone["name"] = draft.trimmedZone
            let zones = TOMLArray()
            zones.append(zone)
            root["zone"] = zones
        }
        if mode == .gateway {
            guard !draft.trimmedGateway.isEmpty else { throw SetupError.gatewayRequired }
            let knx = TOMLTable()
            knx["role"] = "client"
            knx["url"] = draft.trimmedGateway
            root["knx"] = knx
        } else if mode == .ets {
            guard !draft.trimmedAddress.isEmpty else { throw SetupError.addressRequired }
            let knx = TOMLTable()
            knx["role"] = "device"
            knx["individual_address"] = draft.trimmedAddress
            knx["start_prog_mode"] = draft.startProgrammingMode
            knx["persist_ets_config"] = true
            root["knx"] = knx
        }
        return Candidate(baseline: baseline, bytes: Data(root.convert().utf8))
    }

    /// Validate the candidate in a private scratch directory. Keep an existing config
    /// outside this folder intact, even if the user cancels or validation rejects the draft.
    static func stage(_ candidate: Candidate, in directory: URL) throws -> URL {
        let url = directory.appendingPathComponent("snapdog.toml")
        try candidate.bytes.write(to: url, options: .withoutOverwriting)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
        return url
    }

    /// Install only the exact bytes that passed validation and only over the original
    /// baseline. For a new file, link(2) commits atomically without replacing a file
    /// another editor created while the wizard was open.
    static func commit(_ candidate: Candidate, validated: Data) throws {
        let url = candidate.baseline.url
        guard validated == candidate.bytes, try readExisting(at: url) == candidate.baseline.bytes else {
            throw SetupError.changed
        }
        if candidate.baseline.bytes != nil {
            try candidate.bytes.write(to: url, options: .atomic)
        } else {
            let parent = url.deletingLastPathComponent()
            try FileManager.default.createDirectory(at: parent, withIntermediateDirectories: true)
            let directory = parent.appendingPathComponent(".setup-\(UUID().uuidString)")
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false,
                                                    attributes: [.posixPermissions: 0o700])
            defer { try? FileManager.default.removeItem(at: directory) }
            let staged = try stage(candidate, in: directory)
            if link(staged.path, url.path) == -1 {
                if errno == EEXIST { throw SetupError.changed }
                throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
            }
        }
    }

    private static func readTable(_ bytes: Data) throws -> TOMLTable {
        guard let source = String(data: bytes, encoding: .utf8) else { throw SetupError.unsupportedFile }
        return try TOMLTable(string: source)
    }

    private static func readExisting(at url: URL) throws -> Data? {
        do {
            let info = try url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])
            guard info.isRegularFile == true, info.isSymbolicLink != true else { throw SetupError.unsupportedFile }
            return try Data(contentsOf: url)
        } catch let error as NSError where error.domain == NSCocoaErrorDomain
                && [NSFileNoSuchFileError, NSFileReadNoSuchFileError].contains(error.code) {
            return nil
        }
    }
}
