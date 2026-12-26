import Foundation
import Testing
import TOMLKit

@Suite struct ConfigRecoveryAndAPIKeyTests {
    private struct Fixture {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        var file: URL { directory.appendingPathComponent("snapdog.toml") }
        func create(_ bytes: Data) throws {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
            try bytes.write(to: file)
        }
        func remove() { try? FileManager.default.removeItem(at: directory) }
    }

    private let legacy = """
    [http]
    port = 5558
    bind = "127.0.0.1"
    api_keys = ["legacy-test-token"]
    [[zone]]
    name = "Living"
    """

    @Test(arguments: [nil, "keychain-test-token"] as [String?])
    func clearingAllAPIKeysRemovesTheLegacyFallback(initialKeychain: String?) throws {
        let f = Fixture()
        defer { f.remove() }
        try f.create(Data(legacy.utf8))
        var keychain = initialKeychain
        let baseline = try TOMLConfigParser.apiKeySettings(at: f.file) { keychain }
        #expect(baseline.values == [initialKeychain ?? "legacy-test-token"])
        let saved = try TOMLConfigParser.applyAPIKeys([], to: f.file, replacing: baseline,
            readKeychain: { keychain }, writeKeychain: { keychain = $0 })
        #expect(keychain == "")
        #expect(saved.values.isEmpty)
        #expect(!saved.hasLegacyKeys)
        let raw = try String(contentsOf: f.file, encoding: .utf8)
        let table = try TOMLTable(string: raw)
        #expect(table["http"]?.table?["api_keys"] == nil)
        #expect(table["http"]?.table?["port"]?.int == 5558)
        #expect(table["zone"]?.array?.first?.table?["name"]?.string == "Living")
        #expect(!raw.contains("legacy-test-token"))
        #expect(!raw.contains("keychain-test-token"))
    }

    @Test func replacementKeyNeverAppearsInToml() throws {
        let f = Fixture()
        defer { f.remove() }
        try f.create(Data(legacy.utf8))
        var keychain: String? = nil
        let baseline = try TOMLConfigParser.apiKeySettings(at: f.file) { keychain }
        let saved = try TOMLConfigParser.applyAPIKeys([" replacement-test-token "], to: f.file,
            replacing: baseline, readKeychain: { keychain }, writeKeychain: { keychain = $0 })
        let raw = try String(contentsOf: f.file, encoding: .utf8)
        #expect(keychain == "replacement-test-token")
        #expect(saved.values == ["replacement-test-token"])
        #expect(!raw.contains("replacement-test-token"))
        #expect(!raw.contains("legacy-test-token"))
    }

    @Test func aKeychainFailureDoesNotRemoveTheOnlyApiCredential() throws {
        let f = Fixture()
        defer { f.remove() }
        let bytes = Data(legacy.utf8)
        try f.create(bytes)
        let baseline = try TOMLConfigParser.apiKeySettings(at: f.file) { nil }
        #expect(throws: (any Error).self) {
            try TOMLConfigParser.applyAPIKeys(["new-test-token"], to: f.file, replacing: baseline,
                readKeychain: { nil }, writeKeychain: { _ in throw CocoaError(.fileWriteNoPermission) })
        }
        #expect(try Data(contentsOf: f.file) == bytes)
    }

    @Test func anExternalEditDuringApplyIsNotOverwrittenAndTheOldKeychainIsRestored() throws {
        let f = Fixture()
        defer { f.remove() }
        try f.create(Data(legacy.utf8))
        let external = Data(legacy.replacingOccurrences(of: "5558", with: "5559").utf8)
        var keychain: String? = "prior-test-token"
        let baseline = try TOMLConfigParser.apiKeySettings(at: f.file) { keychain }
        #expect(throws: (any Error).self) {
            try TOMLConfigParser.applyAPIKeys([], to: f.file, replacing: baseline,
                readKeychain: { keychain }, writeKeychain: {
                    if $0 == "" { try external.write(to: f.file, options: .atomic) }
                    keychain = $0
                })
        }
        #expect(try Data(contentsOf: f.file) == external)
        #expect(keychain == "prior-test-token")
    }

    @Test func anExplicitEmptyKeychainValueDoesNotFallBackToToml() throws {
        let f = Fixture()
        defer { f.remove() }
        try f.create(Data(legacy.utf8))
        let settings = try TOMLConfigParser.apiKeySettings(at: f.file) { "" }
        #expect(settings.values.isEmpty)
        #expect(settings.hasLegacyKeys)
    }

    @Test func damagedTomlIsBackedUpByteForByteBeforeReplacement() throws {
        let f = Fixture()
        defer { f.remove() }
        let damaged = Data("[broken\nsecret = \"test-secret\"".utf8)
        try f.create(damaged)
        let candidate = try TOMLConfigParser.damagedConfiguration(at: f.file)
        let original = try #require(candidate)
        #expect(try Data(contentsOf: f.file) == damaged)
        let backup = try TOMLConfigParser.replaceDamagedConfiguration(original)
        #expect(try Data(contentsOf: backup) == damaged)
        let attributes = try FileManager.default.attributesOfItem(atPath: backup.path)
        #expect((attributes[.posixPermissions] as? NSNumber)?.intValue == 0o600)
        let table = try TOMLTable(string: String(contentsOf: f.file, encoding: .utf8))
        #expect(table["http"]?.table?["bind"]?.string == "127.0.0.1")
        #expect(table["zone"] == nil)
    }

    @Test func staleRecoveryDoesNotReplaceAFileTheUserHasRepaired() throws {
        let f = Fixture()
        defer { f.remove() }
        try f.create(Data("[broken\n".utf8))
        let candidate = try TOMLConfigParser.damagedConfiguration(at: f.file)
        let original = try #require(candidate)
        let repaired = Data(legacy.utf8)
        try repaired.write(to: f.file, options: .atomic)
        #expect(throws: (any Error).self) { try TOMLConfigParser.replaceDamagedConfiguration(original) }
        #expect(try Data(contentsOf: f.file) == repaired)
        #expect(try FileManager.default.contentsOfDirectory(atPath: f.directory.path) == ["snapdog.toml"])
    }

    @Test func aSyntacticallyValidButInvalidConfigIsNotEligibleForReplacement() throws {
        let f = Fixture()
        defer { f.remove() }
        try f.create(Data("http = \"not a table\"".utf8))
        #expect(try TOMLConfigParser.damagedConfiguration(at: f.file) == nil)
    }
}
