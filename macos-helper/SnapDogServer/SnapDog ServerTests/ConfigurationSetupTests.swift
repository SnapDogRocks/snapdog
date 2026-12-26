import Foundation
import Testing
import TOMLKit

@Suite struct ConfigurationSetupTests {
    private struct Fixture {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        var config: URL { directory.appendingPathComponent("snapdog.toml") }
        func remove() { try? FileManager.default.removeItem(at: directory) }
        func write(_ source: String) throws {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            try source.write(to: config, atomically: true, encoding: .utf8)
        }
    }

    private func parse(_ candidate: ConfigurationSetup.Candidate) throws -> TOMLTable {
        let source = try #require(String(bytes: candidate.bytes, encoding: .utf8))
        return try TOMLTable(string: source)
    }

    @Test(arguments: ConfigurationSetupDraft.Mode.allCases)
    func aNewSetupUsesOnlyItsSelectedModeAndWritesNothingUntilCommit(mode: ConfigurationSetupDraft.Mode) throws {
        let f = Fixture()
        defer { f.remove() }
        let baseline = try ConfigurationSetup.begin(at: f.config)
        #expect(baseline.offersModeChoice)
        let draft = ConfigurationSetupDraft(mode: mode, zoneName: "  Living  ",
                                           gateway: "udp://gateway.local:3671", individualAddress: "1.1.100")
        let candidate = try ConfigurationSetup.prepare(draft, from: baseline)
        #expect(!FileManager.default.fileExists(atPath: f.directory.path))
        let table = try parse(candidate)
        #expect(table["http"]?.table?["bind"]?.string == "127.0.0.1")
        #expect(table["snapcast"]?.table?["streaming_bind"]?.string == "127.0.0.1")
        switch mode {
        case .local:
            #expect(table["knx"] == nil)
            #expect(table["zone"]?.array?.first?.table?["name"]?.string == "Living")
        case .gateway:
            #expect(table["knx"]?.table?["role"]?.string == "client")
            #expect(table["knx"]?.table?["url"]?.string == "udp://gateway.local:3671")
            #expect(table["knx"]?.table?["individual_address"] == nil)
            #expect(table["zone"]?.array?.first?.table?["name"]?.string == "Living")
        case .ets:
            #expect(table["knx"]?.table?["role"]?.string == "device")
            #expect(table["knx"]?.table?["individual_address"]?.string == "1.1.100")
            #expect(table["knx"]?.table?["url"] == nil)
            #expect(table["knx"]?.table?["start_prog_mode"]?.bool == false)
            #expect(table["zone"] == nil)
        }
        try ConfigurationSetup.commit(candidate, validated: candidate.bytes)
        #expect(try Data(contentsOf: f.config) == candidate.bytes)
    }

    @Test func networkSpeakersAreAnExplicitChoiceAndDoNotExposeHTTP() throws {
        let f = Fixture()
        defer { f.remove() }
        let baseline = try ConfigurationSetup.begin(at: f.config)
        let candidate = try ConfigurationSetup.prepare(.init(zoneName: "Living", enableNetworkSpeakers: true), from: baseline)
        let table = try parse(candidate)
        #expect(table["snapcast"]?.table?["streaming_bind"] == nil)
        #expect(table["http"]?.table?["bind"]?.string == "127.0.0.1")
    }

    @Test func repairingAnExistingFileOnlyAddsTheMissingZone() throws {
        let f = Fixture()
        defer { f.remove() }
        let previous = """
        name = "Music Server"
        [http]
        port = 8080
        api_keys = ["synthetic"]
        [knx]
        role = "client"
        url = "udp://gateway.local:3671"
        [airplay]
        bind = ["en0"]
        """
        try f.write(previous)
        let baseline = try ConfigurationSetup.begin(at: f.config)
        #expect(!baseline.offersModeChoice)
        let draft = ConfigurationSetupDraft(mode: .ets, zoneName: "Living", individualAddress: "1.1.100")
        let candidate = try ConfigurationSetup.prepare(draft, from: baseline)
        #expect(try Data(contentsOf: f.config) == Data(previous.utf8))
        let table = try parse(candidate)
        #expect(table["name"]?.string == "Music Server")
        #expect(table["http"]?.table?["port"]?.int == 8080)
        #expect(table["http"]?.table?["api_keys"]?.array?.first?.string == "synthetic")
        #expect(table["airplay"]?.table?["bind"]?.array?.first?.string == "en0")
        #expect(table["knx"]?.table?["role"]?.string == "client")
        #expect(table["zone"]?.array?.first?.table?["name"]?.string == "Living")
    }

    @Test func anUnvalidatedOrStaleCandidateCannotBeCommitted() throws {
        let f = Fixture()
        defer { f.remove() }
        let baseline = try ConfigurationSetup.begin(at: f.config)
        let candidate = try ConfigurationSetup.prepare(.init(zoneName: "Living"), from: baseline)
        #expect(throws: ConfigurationSetup.SetupError.changed) {
            try ConfigurationSetup.commit(candidate, validated: Data())
        }
        #expect(!FileManager.default.fileExists(atPath: f.config.path))
        let external = "[[zone]]\nname = \"External Edit\""
        try f.write(external)
        #expect(throws: ConfigurationSetup.SetupError.changed) {
            try ConfigurationSetup.commit(candidate, validated: candidate.bytes)
        }
        #expect(try String(contentsOf: f.config, encoding: .utf8) == external)
    }

    @Test func replacingTheRecoveryTemplateOffersAllModesButACorruptFileDoesNot() throws {
        let f = Fixture()
        defer { f.remove() }
        try f.write(ConfigurationSetup.emptyTemplate)
        let baseline = try ConfigurationSetup.begin(at: f.config)
        #expect(baseline.offersModeChoice)
        #expect(throws: ConfigurationSetup.SetupError.addressRequired) {
            _ = try ConfigurationSetup.prepare(.init(mode: .ets), from: baseline)
        }
        try f.write("[broken\n")
        #expect(throws: (any Error).self) { _ = try ConfigurationSetup.begin(at: f.config) }
    }

    @Test func knownDiagnosticsRouteToTheCorrespondingNativeControls() {
        #expect(ConfigurationLocation.locate("Unsupported sample rate: 12345") == .sampleRate)
        #expect(ConfigurationLocation.locate("Client 'Kitchen' references unknown zone 'Dining'. Available: []") == .clientZone("Kitchen"))
        #expect(ConfigurationLocation.locate("Invalid MAC address format: 'broken'") == .clientMAC("broken"))
        #expect(ConfigurationLocation.locate("Invalid [mqtt] section, the server would start without MQTT: [mqtt] broker is empty") == .mqttBroker)
        #expect(ConfigurationLocation.locate("Invalid [knx] url\nInvalid KNX URL: missing scheme") == .knxGateway)
        #expect(ConfigurationLocation.locate("Client 'Kitchen' KNX error\nInvalid Group Address for mute") == .clientKNX)
        #expect(ConfigurationLocation.locate("KNX device mode uses ETS group addresses and cannot be combined with TOML group addresses") == .knxMode)
    }

    @Test func anAmbiguousOrUneditableDiagnosticDoesNotJumpToAnUnrelatedField() {
        #expect(ConfigurationLocation.locate("Failed to parse /some/file\nTOML parse error") == .toml)
        #expect(ConfigurationLocation.locate("Zone 'Kitchen' presence schedule[0] overlaps") == .toml)
        #expect(ConfigurationLocation.locate("Invalid [mqtt] section, the server would start without MQTT: invalid CA file") == .toml)
        #expect(ConfigurationLocation.locate("Unsupported number of channels: 5") == .toml)
        #expect(ConfigurationLocation.locate("Invalid MAC address format: '") == .toml)
    }
}
