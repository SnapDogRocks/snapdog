import Foundation
import Testing
import TOMLKit

/// Saving keeps the keys of a client the app does not model, also after a rename (#481).
@Suite struct TOMLConfigParserTests {
    private func roundTrip(_ toml: String, edit: (ConfigModel) -> Void) throws -> TOMLTable {
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("snapdog-parser-\(UUID().uuidString).toml")
        defer { try? FileManager.default.removeItem(at: url) }
        try toml.write(to: url, atomically: true, encoding: .utf8)
        let model = try TOMLConfigParser.load(from: url)
        edit(model)
        try TOMLConfigParser.save(model, to: url)
        return try TOMLTable(string: String(contentsOf: url, encoding: .utf8))
    }

    private let file = """
        [[zone]]
        name = "Ground Floor"

        [[client]]
        name = "Kitchen"
        mac = "aa:bb:cc:dd:ee:01"
        zone = "Ground Floor"
        max_volume = 60
        default_volume = 30
        default_latency = 40

        [[client]]
        name = "Bath"
        mac = "aa:bb:cc:dd:ee:02"
        zone = "Ground Floor"
        max_volume = 70
        """

    private func client(_ table: TOMLTable, _ name: String) -> TOMLTable? {
        table["client"]?.array?.compactMap(\.table).first { $0["name"]?.string == name }
    }

    @Test func aRenamedClientKeepsItsOtherKeys() throws {
        let saved = try roundTrip(file) { model in
            model.clients[0].name = "Kitchen Speaker"
        }
        let kitchen = try #require(client(saved, "Kitchen Speaker"))
        #expect(kitchen["max_volume"]?.int == 60)
        #expect(kitchen["default_volume"]?.int == 30)
        #expect(kitchen["default_latency"]?.int == 40)
        #expect(kitchen["mac"]?.string == "aa:bb:cc:dd:ee:01")
        #expect(client(saved, "Kitchen") == nil)
        // The other client is untouched.
        #expect(client(saved, "Bath")?["max_volume"]?.int == 70)
    }

    @Test func anAddedClientMatchingAMacFindsItsTable() throws {
        // A client that was removed and added again with the same MAC finds the old table.
        let saved = try roundTrip(file) { model in
            var replacement = ConfigModel.ClientEntry()
            replacement.name = "Bath Speaker"
            replacement.mac = "AA-BB-CC-DD-EE-02"
            replacement.zone = "Ground Floor"
            model.clients[1] = replacement
        }
        #expect(client(saved, "Bath Speaker")?["max_volume"]?.int == 70)
    }

    @Test func anUnchangedSaveKeepsEveryKey() throws {
        let saved = try roundTrip(file) { _ in }
        let kitchen = try #require(client(saved, "Kitchen"))
        #expect(kitchen["default_latency"]?.int == 40)
    }

    @Test func anUnreadableTomlFileIsNotReplacedBySettings() throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: url) }
        let original = "[broken\nsecret = \"preserve this\""
        try original.write(to: url, atomically: true, encoding: .utf8)
        #expect(throws: (any Error).self) { try TOMLConfigParser.save(ConfigModel(), to: url) }
        #expect(try String(contentsOf: url, encoding: .utf8) == original)
    }

    @Test func aSectionOfTheWrongTypeIsNotReplacedBySettings() throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: url) }
        let original = "http = \"not a table\""
        try original.write(to: url, atomically: true, encoding: .utf8)
        #expect(throws: (any Error).self) { try TOMLConfigParser.save(ConfigModel(), to: url) }
        #expect(try String(contentsOf: url, encoding: .utf8) == original)
    }

    @Test func anUnrelatedEditPreservesAirPlayBindAndExplicitBaseURL() throws {
        let saved = try roundTrip(file + """

        [airplay]
        bind = ["en0"]
        [http]
        base_url = "https://snapdog.example.com"
        """) { $0.httpPort = 5556 }
        #expect(saved["airplay"]?.table?["bind"]?.array?.first?.string == "en0")
        #expect(saved["http"]?.table?["base_url"]?.string == "https://snapdog.example.com")
    }

    @Test func firstSaveUsesLoopbackAndDoesNotPinTheBaseURL() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let url = dir.appendingPathComponent("snapdog.toml")
        let model = ConfigModel()
        model.zones = [.init(name: "Living")]
        try TOMLConfigParser.save(model, to: url)
        model.httpPort = 5556
        try TOMLConfigParser.save(model, to: url)
        let saved = try TOMLTable(string: String(contentsOf: url, encoding: .utf8))
        #expect(saved["http"]?.table?["bind"]?.string == "127.0.0.1")
        #expect(saved["http"]?.table?["port"]?.int == 5556)
        #expect(saved["http"]?.table?["base_url"] == nil)
    }

    @Test func theStreamingBindRemainsEditableAfterSetup() throws {
        let original = """
        [snapcast]
        streaming_bind = "127.0.0.1"
        [[zone]]
        name = "Living"
        """
        let preserved = try roundTrip(original) {
            #expect($0.streamingBind == "127.0.0.1")
            $0.httpPort = 5556
        }
        #expect(preserved["snapcast"]?.table?["streaming_bind"]?.string == "127.0.0.1")
        let reset = try roundTrip(original) { $0.streamingBind = "" }
        #expect(reset["snapcast"]?.table?["streaming_bind"] == nil)
    }

    @Test func knxGatewaySettingsUseCanonicalKeysAndKeepMappings() throws {
        let saved = try roundTrip("""
        [knx]
        mode = "client"
        url = "udp://gateway.local:3671"
        knx_time = "2/1/6"
        [[zone]]
        name = "Living"
        [zone.knx]
        mute = "1/2/3"
        """) {
            #expect($0.knx.addresses["knx_time"] == "2/1/6")
            $0.knx.addresses["all_stop"] = "2/1/2"
            $0.knx.heartbeatMinutes = 11
        }
        let knx = try #require(saved["knx"]?.table)
        #expect(knx["role"]?.string == "client")
        #expect(knx["mode"] == nil)
        #expect(knx["all_stop"]?.string == "2/1/2")
        #expect(knx["heartbeat_minutes"]?.int == 11)
        #expect(knx["restart_after_ets"] == nil)
        #expect(saved["zone"]?.array?.first?.table?["knx"]?.table?["mute"]?.string == "1/2/3")
    }

    @Test func etsCleanupRemovesOnlyConflictingSettingsAfterOptIn() throws {
        let mixed = """
        [knx]
        role = "device"
        url = "udp://gateway.local:3671"
        bind = "en0"
        individual_address = "1.1.100"
        persist_ets_config = false
        start_prog_mode = true
        all_stop = "2/1/2"

        [[zone]]
        name = "Living"
        max_volume = 60
        [zone.knx]
        mute = "1/2/3"
        """
        let unchanged = try roundTrip(mixed) { #expect($0.hasIncompatibleKnxDeviceSettings) }
        #expect(unchanged["knx"]?.table?["url"] != nil)
        let saved = try roundTrip(mixed) { $0.removeIncompatibleKnxDeviceSettings() }
        let knx = try #require(saved["knx"]?.table)
        #expect(knx["role"]?.string == "device")
        #expect(knx["url"] == nil)
        #expect(knx["all_stop"] == nil)
        #expect(knx["persist_ets_config"]?.bool == true)
        #expect(knx["start_prog_mode"]?.bool == true)
        #expect(knx["bind"]?.string == "en0")
        #expect(saved["zone"]?.array?.first?.table?["knx"] == nil)
        #expect(saved["zone"]?.array?.first?.table?["max_volume"]?.int == 60)
    }
}
