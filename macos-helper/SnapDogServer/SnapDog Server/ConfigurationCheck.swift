import Foundation

/// Only concrete, editable settings are routed. A syntactic, ambiguous or unknown
/// diagnostic still opens the TOML file instead of focusing an unrelated field.
enum ConfigurationLocation: Equatable, Sendable {
    case setup, zones, clients, clientMAC(String), clientZone(String)
    case sampleRate, bitDepth, ports, streamingBind, codec, subsonicURL, mqttBroker, apiKeys
    case knxGateway, knxAddress, knxInterface, knxMode, knxGroup, zoneKNX, clientKNX, toml

    static func locate(_ diagnostic: String) -> Self {
        let lines = DiagnosticLines(diagnostic)
        if let location = lines.location(in: [
            (.toml, ["Failed to parse ", "TOML parse error", "Failed to read "]),
            (.zones, ["Duplicate zone name:"]),
            (.clients, ["At least one [[client]]", "Duplicate client name:", "Duplicate client MAC address:"]),
        ]) { return location }
        if let mac = lines.quoted(after: "Invalid MAC address format: '", before: "'") { return .clientMAC(mac) }
        if let client = lines.quoted(after: "Client '", before: "' references unknown zone '") { return .clientZone(client) }
        if let location = lines.location(in: [
            (.sampleRate, ["Unsupported sample rate:"]),
            (.bitDepth, ["Unsupported bit depth:"]),
            (.streamingBind, ["[snapcast].streaming_bind = "]),
            (.codec, ["codec f32lz4e is configured with an empty encryption key"]),
            (.apiKeys, ["[http].api_keys contains an empty key."]),
            (.subsonicURL, ["Invalid Subsonic URL", "Subsonic URL must use"]),
        ]) { return location }
        if lines.values.contains(where: { $0.contains("[mqtt] broker") ||
            ($0.hasPrefix("Invalid [mqtt] section") && $0.contains("key `broker` (line")) }) { return .mqttBroker }
        if let location = locateKNX(lines) { return location }
        if lines.values.contains(where: { $0.contains("[http].port") && $0.contains("[snapcast].streaming_port") }) { return .ports }
        return .toml
    }

    private static func locateKNX(_ lines: DiagnosticLines) -> Self? {
        if let location = lines.location(in: [
            (.knxGateway, ["Invalid [knx] url", "KNX client mode requires 'url'"]),
            (.knxAddress, ["Invalid KNX individual address", "KNX device mode requires 'individual_address'"]),
            (.knxInterface, ["[knx].bind must be an IPv4"]),
            (.knxMode, ["KNX device mode uses ETS group addresses", "KNX device mode cannot use a gateway URL",
                        "KNX device mode requires ETS persistence"]),
        ]) { return location }
        if lines.values.contains(where: { $0.hasPrefix("Invalid Group Address '") && $0.contains(" for [knx] ") }) { return .knxGroup }
        if lines.values.contains(where: { $0.hasPrefix("Zone '") && $0.hasSuffix("' KNX error") }) { return .zoneKNX }
        if lines.values.contains(where: { $0.hasPrefix("Client '") && $0.hasSuffix("' KNX error") }) { return .clientKNX }
        return nil
    }

    private struct DiagnosticLines {
        let values: [String]

        init(_ diagnostic: String) {
            values = diagnostic.split(whereSeparator: \.isNewline).map(String.init)
        }

        func location(in routes: [(ConfigurationLocation, [String])]) -> ConfigurationLocation? {
            routes.first { _, prefixes in
                prefixes.contains { prefix in values.contains { $0.hasPrefix(prefix) } }
            }?.0
        }

        func quoted(after prefix: String, before ending: String) -> String? {
            guard let line = values.first(where: { $0.hasPrefix(prefix) }),
                  let range = line.range(of: ending, options: .backwards) else { return nil }
            let start = line.index(line.startIndex, offsetBy: prefix.count)
            guard start <= range.lowerBound else { return nil }
            return String(line[start..<range.lowerBound])
        }
    }

    var guidance: String? {
        switch self {
        case .setup, .toml: nil
        case .zones: String(localized: "Give each zone a different name.")
        case .clients: String(localized: "Check the client names, addresses and client policy.")
        case .clientMAC: String(localized: "Check the MAC address of this client.")
        case .clientZone: String(localized: "Choose an existing zone for this client.")
        case .sampleRate: String(localized: "Choose a supported sample rate.")
        case .bitDepth: String(localized: "Choose 16-, 24- or 32-bit audio.")
        case .ports: String(localized: "Choose different ports for HTTP and Snapcast.")
        case .streamingBind: String(localized: "Choose a network address assigned to this Mac.")
        case .codec: String(localized: "Check the streaming codec and its encryption settings.")
        case .subsonicURL: String(localized: "Enter a valid http(s) URL")
        case .mqttBroker: String(localized: "Check the MQTT broker address.")
        case .apiKeys: String(localized: "Remove empty API keys or enter a value.")
        case .knxGateway: String(localized: "Check the KNX gateway address and port.")
        case .knxAddress: String(localized: "Check the KNX individual address.")
        case .knxInterface: String(localized: "Use an IPv4 address or an interface with one IPv4 address.")
        case .knxMode: String(localized: "Choose either gateway settings in TOML or commissioning with ETS.")
        case .knxGroup, .zoneKNX, .clientKNX: String(localized: "Check the KNX group addresses in this section.")
        }
    }
}

enum ConfigurationIssue: Equatable, Sendable {
    case missing
    case noZones
    case invalid(String)
    case unavailable(String)
    case changed

    var needsSetup: Bool {
        switch self {
        case .missing, .noZones: true
        default: false
        }
    }

    var location: ConfigurationLocation? {
        switch self {
        case .missing, .noZones: .setup
        case .invalid(let diagnostic): ConfigurationLocation.locate(diagnostic)
        case .unavailable, .changed: nil
        }
    }

    var title: String {
        switch self {
        case .missing, .noZones: String(localized: "Server setup required")
        case .invalid: String(localized: "Invalid server configuration")
        case .unavailable: String(localized: "Cannot check server configuration")
        case .changed: String(localized: "Configuration changed during the check")
        }
    }

    var detail: String {
        switch self {
        case .missing, .noZones: String(localized: "Add at least one zone in Settings before starting the server.")
        case .invalid(let message), .unavailable(let message): message
        case .changed: String(localized: "Check the current file and try again.")
        }
    }
}

enum ConfigurationCheck {
    struct Checked: Sendable {
        let contents: Data
        let binary: URL
        let config: URL
        let environment: [String: String]

        func stillMatches() -> Bool { (try? Data(contentsOf: config)) == contents }
    }

    enum Result: Sendable {
        case valid(Checked)
        case blocked(ConfigurationIssue)
    }

    static func run(binary: URL, config: URL, environment: [String: String],
                    timeout: TimeInterval = 10) async -> Result {
        await withCheckedContinuation { continuation in
            // Process launch and waiting are off the UI actor. Configuration validation never
            // starts the server or binds sockets.
            DispatchQueue.global(qos: .userInitiated).async {
                continuation.resume(returning: runBlocking(
                    binary: binary, config: config, environment: environment, timeout: timeout))
            }
        }
    }

    private static func runBlocking(binary: URL, config: URL, environment: [String: String],
                                    timeout: TimeInterval) -> Result {
        let contents: Data
        do {
            contents = try Data(contentsOf: config)
        } catch let error as NSError where error.domain == NSCocoaErrorDomain
                && [NSFileNoSuchFileError, NSFileReadNoSuchFileError].contains(error.code) {
            return .blocked(.missing)
        } catch {
            return .blocked(.unavailable(error.localizedDescription))
        }
        guard FileManager.default.isExecutableFile(atPath: binary.path) else {
            return .blocked(.unavailable(String(localized: "The server binary is missing from this app.")))
        }
        let scratch = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        do {
            // A parser diagnostic can contain text from the TOML. Keep it private and do not
            // copy it to the app log. A file also avoids filling a pipe before the child exits.
            try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: false,
                                                    attributes: [.posixPermissions: 0o700])
            defer { try? FileManager.default.removeItem(at: scratch) }
            let output = scratch.appendingPathComponent("diagnostic")
            try Data().write(to: output)
            let writer = try FileHandle(forWritingTo: output)
            defer { try? writer.close() }
            let proc = Process()
            proc.executableURL = binary
            proc.arguments = ["--config", config.path, "--log-level", "info", "--check-config", "--check-local-binds"]
            proc.environment = environment
            proc.standardOutput = FileHandle.nullDevice
            proc.standardError = writer
            let stopped = DispatchSemaphore(value: 0)
            proc.terminationHandler = { _ in stopped.signal() }
            try proc.run()
            if stopped.wait(timeout: .now() + timeout) == .timedOut {
                if proc.isRunning { proc.terminate() }
                return .blocked(.unavailable(String(localized: "Configuration validation timed out.")))
            }
            let checked = Checked(contents: contents, binary: binary, config: config, environment: environment)
            return try checkResult(process: proc, checked: checked, output: output)
        } catch {
            return .blocked(.unavailable(error.localizedDescription))
        }
    }

    private static func checkResult(process: Process, checked: Checked, output: URL) throws -> Result {
        guard checked.stillMatches() else { return .blocked(.changed) }
        guard process.terminationReason == .exit else {
            return .blocked(.unavailable(String(localized: "The configuration checker stopped unexpectedly.")))
        }
        if process.terminationStatus == 0 { return .valid(checked) }
        if process.terminationStatus == 2 {
            return .blocked(.unavailable(String(localized: "The bundled server does not support this configuration check.")))
        }
        let reader = try FileHandle(forReadingFrom: output)
        defer { try? reader.close() }
        let data = try reader.read(upToCount: 8192) ?? Data()
        let reason = diagnostic(String(bytes: data, encoding: .utf8) ?? "")
        if reason.split(separator: "\n").contains("At least one [[zone]] must be configured") {
            return .blocked(.noZones)
        }
        return .blocked(.invalid(reason))
    }

    static func diagnostic(_ stderr: String) -> String {
        let lines = stderr.split(whereSeparator: \.isNewline).map {
            $0.trimmingCharacters(in: .whitespaces)
        }.filter { line in
            // Exclude TOML source excerpts (they can contain passwords) while keeping
            // the parser's location, field validation and actionable error text.
            !line.isEmpty && !line.hasPrefix("|") && !line.hasPrefix("warning:") &&
            !line.hasPrefix("note:") && !line.hasPrefix("Caused by:") &&
            line.range(of: #"^\d+\s*\|"#, options: .regularExpression) == nil
        }.map { $0.hasPrefix("Error: ") ? String($0.dropFirst(7)) : $0 }
        return lines.isEmpty ? String(localized: "Check the TOML file and try again.")
            : String(lines.joined(separator: "\n").prefix(1500))
    }
}
