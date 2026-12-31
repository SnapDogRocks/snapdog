import Foundation
import Testing

@MainActor
@Suite struct ServerStartTests {
    private struct Fixture {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        var binary: URL { directory.appendingPathComponent("snapdog") }
        var config: URL { directory.appendingPathComponent("snapdog.toml") }
        var check: URL { directory.appendingPathComponent("checked") }
        var launch: URL { directory.appendingPathComponent("launched") }
        var crash: URL { directory.appendingPathComponent("crash-requested") }
        static let valid = "[[zone]]\nname = \"Living Room\""

        @MainActor func manager() throws -> ServerManager {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
            let script = """
            #!/bin/sh
            case "$*" in
              *--check-config*)
                test "$SECRET_OVERRIDE" = 'test-secret' || exit 3
                printf 'check\\n' >> "$CHECK"
                if /usr/bin/grep -Fq 'Reject this setup' "$2"; then
                  printf '%s\\n' 'Error: Synthetic validator rejection' >&2
                  exit 1
                fi
                if /usr/bin/grep -Fq '[[zone]]' "$2"; then exit 0; fi
                printf '%s\\n' 'Error: Failed to load config' '' 'Caused by:' '    At least one [[zone]] must be configured' >&2
                exit 1 ;;
              *)
                test "$SECRET_OVERRIDE" = 'test-secret' || exit 3
                printf 'started\\n' >> "$LAUNCH"
                trap 'exit 0' INT TERM
                while :; do
                  test ! -f "$CRASH" || exit 1
                  /bin/sleep 0.1
                done ;;
            esac
            """
            try script.write(to: binary, atomically: true, encoding: .utf8)
            try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: binary.path)
            return ServerManager(config: config, binary: binary, environment: [
                "CHECK": check.path, "LAUNCH": launch.path, "CRASH": crash.path, "SECRET_OVERRIDE": "test-secret",
            ])
        }

        func remove() { try? FileManager.default.removeItem(at: directory) }
    }

    private func eventually(_ condition: () -> Bool) async -> Bool {
        for _ in 0..<100 {
            if condition() { return true }
            try? await Task.sleep(for: .milliseconds(20))
        }
        return condition()
    }

    @Test func missingConfigDoesNotCreateFileOrRunBinary() async throws {
        let f = Fixture()
        defer { f.remove() }
        let manager = try f.manager()
        manager.start()
        let checked = await eventually { manager.configurationIssue == .missing }
        #expect(checked)
        #expect(!manager.isRunning)
        #expect(!FileManager.default.fileExists(atPath: f.config.path))
        #expect(!FileManager.default.fileExists(atPath: f.check.path))
        #expect(!FileManager.default.fileExists(atPath: f.launch.path))
    }

    @Test func invalidConfigIsCheckedOnceAndReturnsTheReasonWithoutStarting() async throws {
        let f = Fixture()
        defer { f.remove() }
        let manager = try f.manager()
        try "[http]\nport = 5555".write(to: f.config, atomically: true, encoding: .utf8)
        manager.start()
        let checked = await eventually { !manager.isCheckingConfiguration }
        #expect(checked)
        #expect(manager.configurationIssue == .noZones)
        // The supervisor's first crash retry would be queued after one second.
        try await Task.sleep(for: .milliseconds(1100))
        #expect(!manager.isRunning)
        #expect(!FileManager.default.fileExists(atPath: f.launch.path))
        #expect(try String(contentsOf: f.check, encoding: .utf8) == "check\n")
    }

    @Test func anInvalidRestartKeepsTheWorkingServer() async throws {
        let f = Fixture()
        defer { f.remove() }
        let manager = try f.manager()
        defer { manager.stop() }
        try Fixture.valid.write(to: f.config, atomically: true, encoding: .utf8)
        manager.start()
        let started = await eventually {
            manager.isRunning && FileManager.default.fileExists(atPath: f.launch.path)
        }
        try #require(started)
        try "[http]\nport = 5555".write(to: f.config, atomically: true, encoding: .utf8)
        manager.restart()
        let checked = await eventually { !manager.isCheckingConfiguration }
        #expect(checked)
        #expect(manager.configurationIssue != nil)
        #expect(manager.isRunning)
        #expect(try String(contentsOf: f.launch, encoding: .utf8) == "started\n")
        manager.stop()
        let stopped = await eventually { !manager.isRunning }
        #expect(stopped)
    }

    @Test func aCrashRetryChecksTheFileAgainBeforeRelaunching() async throws {
        let f = Fixture()
        defer { f.remove() }
        let manager = try f.manager()
        defer { manager.stop() }
        try Fixture.valid.write(to: f.config, atomically: true, encoding: .utf8)
        manager.start()
        let started = await eventually { FileManager.default.fileExists(atPath: f.launch.path) }
        try #require(started)
        try "[http]\nport = 5555".write(to: f.config, atomically: true, encoding: .utf8)
        try Data().write(to: f.crash)
        let blocked = await eventually { manager.configurationIssue == .noZones }
        #expect(blocked)
        #expect(!manager.isRunning)
        #expect(try String(contentsOf: f.launch, encoding: .utf8) == "started\n")
        #expect(try String(contentsOf: f.check, encoding: .utf8) == "check\ncheck\n")
    }

    @Test func setupValidatesTheDraftAndDoesNotStartTheServer() async throws {
        let f = Fixture()
        defer { f.remove() }
        let manager = try f.manager()
        defer { manager.stop() }
        let baseline = try ConfigurationSetup.begin(at: f.config)
        let savedURL = try await manager.saveSetup(.init(zoneName: "Living"), from: baseline)
        #expect(savedURL == f.config)
        #expect(try String(contentsOf: f.config, encoding: .utf8).contains("Living"))
        #expect(!manager.isRunning)
        #expect(!FileManager.default.fileExists(atPath: f.launch.path))
    }

    @Test func setupDoesNotInstallARejectedDraft() async throws {
        let f = Fixture()
        defer { f.remove() }
        let manager = try f.manager()
        let baseline = try ConfigurationSetup.begin(at: f.config)
        do {
            try await manager.saveSetup(.init(zoneName: "Reject this setup"), from: baseline)
            Issue.record("A rejected setup was installed")
        } catch let error as ServerManager.SetupBlocked {
            #expect(error.issue.detail.contains("Synthetic validator rejection"))
        }
        #expect(!FileManager.default.fileExists(atPath: f.config.path))
        #expect(!FileManager.default.fileExists(atPath: f.launch.path))
    }

    @Test func parserDiagnosticsDoNotShowTomlSourceExcerpts() {
        let reason = ConfigurationCheck.diagnostic("""
        Error: Failed to parse file

        Caused by:
            TOML parse error at line 2, column 1
              |
            2 | password = "not-for-the-error-banner"
              |   ^
            invalid value
        """)
        #expect(reason.contains("line 2, column 1"))
        #expect(reason.contains("invalid value"))
        #expect(!reason.contains("not-for-the-error-banner"))
    }
}
