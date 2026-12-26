import Foundation
import AppKit
import os
import Security
import TOMLKit

/// Keychain-backed store for server secrets so they stay out of the plaintext `snapdog.toml`.
/// The values are injected as environment variables at spawn — the snapdog server reads
/// `SNAPDOG_SUBSONIC_PASSWORD` / `SNAPDOG_MQTT_PASSWORD` / `SNAPDOG_SNAPCAST_ENCRYPTION_PSK`
/// / `SNAPDOG_HTTP_API_KEYS`. Accounts: "subsonic.password", "mqtt.password",
/// "snapcast.encryption_psk", "http.api_keys". (AirPlay has no env override, so its password
/// still lives in the TOML.)
enum Secrets {
    static let subsonicPassword = "subsonic.password"
    static let mqttPassword = "mqtt.password"
    static let encryptionPsk = "snapcast.encryption_psk"
    static let apiKeys = "http.api_keys"

    private static let service = "com.metaneutrons.snapdog.helper"

    static func get(_ account: String) -> String? {
        try? read(account)
    }

    static func read(_ account: String) throws -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        if status == errSecItemNotFound { return nil }
        try requireSuccess(status)
        guard let data = item as? Data, let value = String(data: data, encoding: .utf8) else {
            throw KeychainFailure(status: errSecDecode)
        }
        return value
    }

    static func set(_ value: String, _ account: String) {
        try? write(value.isEmpty ? nil : value, account)
    }

    /// An empty value is an explicit override. Nil removes the item.
    static func write(_ value: String?, _ account: String) throws {
        let base: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        guard let value else {
            let status = SecItemDelete(base as CFDictionary)
            if status != errSecItemNotFound { try requireSuccess(status) }
            return
        }
        let data = Data(value.utf8)
        let status = SecItemUpdate(base as CFDictionary, [kSecValueData as String: data] as CFDictionary)
        if status == errSecItemNotFound {
            var add = base
            add[kSecValueData as String] = data
            try requireSuccess(SecItemAdd(add as CFDictionary, nil))
        } else {
            try requireSuccess(status)
        }
    }

    private static func requireSuccess(_ status: OSStatus) throws {
        if status != errSecSuccess { throw KeychainFailure(status: status) }
    }

    private struct KeychainFailure: LocalizedError {
        let status: OSStatus
        var errorDescription: String? {
            (SecCopyErrorMessageString(status, nil) as String?)
                ?? String(localized: "The macOS Keychain could not be accessed.")
        }
    }
}

@Observable
@MainActor
final class ServerManager {
    /// App-wide instance shared between the SwiftUI scenes and the AppDelegate
    /// (which needs it for start-on-launch and clean-quit coordination).
    static let shared = ServerManager()

    private let configOverride: URL?
    private let binaryOverride: URL?
    private let environmentOverride: [String: String]?

    init(config: URL? = nil, binary: URL? = nil, environment: [String: String]? = nil) {
        configOverride = config
        binaryOverride = binary
        environmentOverride = environment
    }

    private(set) var isRunning = false
    private(set) var isCheckingConfiguration = false
    private(set) var configurationIsReady = false
    private(set) var configurationIssue: ConfigurationIssue?
    private(set) var logs: [String] = []
    var lastError: String?
    /// Set when the config is saved while the server is running: the on-disk change
    /// is not live until the next (re)start. Drives the "Restart to apply" banner.
    var configDirty = false

    private var process: Process?
    private var intentionalStop = false
    private var pendingRestart: ConfigurationCheck.Checked?
    private var checkTask: Task<Void, Never>?
    private var retryTask: Task<Void, Never>?
    private var launchRequested = false
    private var crashCount = 0
    private var lastCrash: Date?
    private let logger = Logger(subsystem: "com.metaneutrons.snapdog.helper", category: "server")

    /// Reset crash count after this interval of stable running.
    private static let crashCountResetInterval: TimeInterval = 60
    /// Maximum consecutive restarts before giving up.
    private static let maxCrashRestarts = 5

    var configPath: URL {
        if let configOverride { return configOverride }
        let appSupport = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
        return appSupport.appendingPathComponent("SnapDog", isDirectory: true)
            .appendingPathComponent("snapdog.toml")
    }

    private var binaryPath: URL {
        binaryOverride ?? Bundle.main.bundleURL
            .appendingPathComponent("Contents/Helpers/snapdog")
    }

    func start(onBlocked: (@MainActor () -> Void)? = nil) {
        guard !isRunning else { return }
        checkThenStart(onBlocked: onBlocked)
    }

    func restart() {
        // Keep the current server running until its replacement has passed validation.
        checkThenStart()
    }

    /// Also used by the Settings status after saving. Never starts or stops services.
    func checkConfiguration() {
        checkThenStart(launch: false)
    }

    struct SetupBlocked: LocalizedError {
        let issue: ConfigurationIssue
        var errorDescription: String? { issue.detail }
    }

    @discardableResult
    func saveSetup(_ draft: ConfigurationSetupDraft, from baseline: ConfigurationSetup.Baseline) async throws -> URL {
        let candidate = try ConfigurationSetup.prepare(draft, from: baseline)
        let scratch = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: false,
                                                attributes: [.posixPermissions: 0o700])
        defer { try? FileManager.default.removeItem(at: scratch) }
        let staged = try ConfigurationSetup.stage(candidate, in: scratch)
        let result = await ConfigurationCheck.run(binary: binaryPath, config: staged,
                                                  environment: try serverEnvironment())
        try Task.checkCancellation()
        switch result {
        case .blocked(let issue): throw SetupBlocked(issue: issue)
        case .valid(let checked):
            try ConfigurationSetup.commit(candidate, validated: checked.contents)
            configurationDidChange()
            return baseline.destination
        }
    }

    func configurationDidChange() {
        // A checked launch also captures the Keychain. Invalidate it even when an
        // API-key edit did not change the bytes of the TOML file.
        cancelPendingOperations()
        if isRunning { configDirty = true }
        checkConfiguration()
    }

    private func checkThenStart(launch: Bool = true, onBlocked: (@MainActor () -> Void)? = nil) {
        guard !launchRequested, pendingRestart == nil else { return }
        checkTask?.cancel()
        if launch {
            retryTask?.cancel()
            retryTask = nil
        }
        isCheckingConfiguration = true
        configurationIsReady = false
        launchRequested = launch
        if launch { lastError = nil }
        checkTask = Task { @MainActor [weak self] in
            guard let self else { return }
            let result: ConfigurationCheck.Result
            do {
                let environment = try self.serverEnvironment()
                result = await ConfigurationCheck.run(
                    binary: self.binaryPath, config: self.configPath, environment: environment)
            } catch {
                result = .blocked(.unavailable(error.localizedDescription))
            }
            guard !Task.isCancelled else { return }
            self.finishConfigurationCheck(result, launch: launch, onBlocked: onBlocked)
        }
    }

    private func finishConfigurationCheck(_ result: ConfigurationCheck.Result, launch shouldLaunch: Bool,
                                          onBlocked: (@MainActor () -> Void)?) {
        checkTask = nil
        isCheckingConfiguration = false
        launchRequested = false
        switch result {
        case .blocked(let issue):
            configurationIssue = issue
            if shouldLaunch {
                retryTask?.cancel()
                retryTask = nil
                appendLog("[SERVER] Start blocked by configuration check.")
                onBlocked?()
            }
        case .valid(let checked):
            configurationIssue = nil
            configurationIsReady = true
            guard shouldLaunch else { return }
            if let proc = process, proc.isRunning {
                pendingRestart = checked
                requestStop(proc)
            } else {
                launch(checked)
            }
        }
    }

    private func serverEnvironment() throws -> [String: String] {
        if let environmentOverride { return environmentOverride }
        // Use the exact same overrides for the validation and the subsequent launch.
        var env = ProcessInfo.processInfo.environment
        if let v = Secrets.get(Secrets.subsonicPassword), !v.isEmpty {
            env["SNAPDOG_SUBSONIC_PASSWORD"] = v
        }
        if let v = Secrets.get(Secrets.mqttPassword), !v.isEmpty {
            env["SNAPDOG_MQTT_PASSWORD"] = v
        }
        if let v = Secrets.get(Secrets.encryptionPsk), !v.isEmpty {
            env["SNAPDOG_SNAPCAST_ENCRYPTION_PSK"] = v
        }
        // Keychain unavailability is not permission to fall back to stale or absent credentials.
        if let v = try Secrets.read(Secrets.apiKeys) {
            env["SNAPDOG_HTTP_API_KEYS"] = v
        }
        return env
    }

    private func launch(_ checked: ConfigurationCheck.Checked) {
        guard checked.stillMatches() else {
            configurationIssue = .changed
            configurationIsReady = false
            return
        }
        let proc = Process()
        proc.executableURL = checked.binary
        proc.arguments = ["--config", checked.config.path, "--log-level", "info"]
        proc.environment = checked.environment
        intentionalStop = false

        let pipe = Pipe()
        proc.standardOutput = pipe
        proc.standardError = pipe

        pipe.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            guard !data.isEmpty, let line = String(data: data, encoding: .utf8) else { return }
            Task { @MainActor [weak self] in
                self?.appendLog(line.trimmingCharacters(in: .newlines))
            }
        }

        proc.terminationHandler = { [weak self] proc in
            Task { @MainActor [weak self] in
                pipe.fileHandleForReading.readabilityHandler = nil
                self?.serverDidTerminate(proc)
            }
        }

        do {
            try proc.run()
            process = proc
            isRunning = true
            configDirty = false
            appendLog("[SERVER] Started (PID \(proc.processIdentifier))")
            logger.info("Server started, PID \(proc.processIdentifier)")
        } catch {
            appendLog("[ERROR] Failed to start: \(error.localizedDescription)")
            lastError = "Failed to start server: \(error.localizedDescription)"
            logger.error("Failed to start server: \(error.localizedDescription)")
            pipe.fileHandleForReading.readabilityHandler = nil
        }
    }

    private func serverDidTerminate(_ proc: Process) {
        guard process === proc else { return }
        isRunning = false
        process = nil
        let code = proc.terminationStatus
        if code == 0 || intentionalStop {
            appendLog("[SERVER] Stopped")
            crashCount = 0
        } else {
            appendLog("[SERVER] Crashed (exit code \(code))")
            lastError = "Server exited with code \(code). Check logs for details."
            scheduleRestart()
        }
        // A restart() requested a clean stop-then-start: relaunch now that the
        // previous process has actually terminated.
        if let restart = pendingRestart {
            pendingRestart = nil
            launch(restart)
        }
    }

    func stop() {
        cancelPendingOperations()
        guard let proc = process, proc.isRunning else { return }
        requestStop(proc)
    }

    private func cancelPendingOperations() {
        checkTask?.cancel()
        checkTask = nil
        retryTask?.cancel()
        retryTask = nil
        isCheckingConfiguration = false
        launchRequested = false
        pendingRestart = nil
    }

    private func requestStop(_ proc: Process) {
        intentionalStop = true
        proc.interrupt() // SIGINT — graceful shutdown
        appendLog("[SERVER] Stopping...")
        logger.info("Sending SIGINT to server")
    }

    /// Graceful stop for app quit: SIGINT, then wait up to `timeout` for the process to
    /// actually exit, escalating to SIGTERM if it doesn't. Calls `completion` on the main
    /// actor once the process is gone, so the app can terminate without orphaning the server.
    func shutdownForQuit(timeout: TimeInterval = 5, completion: @escaping @MainActor () -> Void) {
        cancelPendingOperations()
        guard let proc = process, proc.isRunning else { completion(); return }
        intentionalStop = true
        proc.interrupt()
        appendLog("[SERVER] Stopping for quit…")
        Task { @MainActor in
            let deadline = Date().addingTimeInterval(timeout)
            while proc.isRunning && Date() < deadline {
                try? await Task.sleep(for: .milliseconds(100))
            }
            if proc.isRunning {
                appendLog("[SERVER] Force-terminating (did not exit in \(Int(timeout))s)")
                proc.terminate()
            }
            completion()
        }
    }

    func openWebUI() {
        NSWorkspace.shared.open(configuredWebUIURL())
    }

    func openConfigInEditor() {
        if FileManager.default.fileExists(atPath: configPath.path) {
            NSWorkspace.shared.open(configPath)
        }
    }

    func showConfigurationInFinder(_ url: URL? = nil) {
        let file = url ?? configPath
        guard FileManager.default.fileExists(atPath: file.path) else { return }
        NSWorkspace.shared.activateFileViewerSelecting([file])
    }

    private func configuredWebUIURL() -> URL {
        guard let content = try? String(contentsOf: configPath, encoding: .utf8),
              let table = try? TOMLTable(string: content),
              let http = table["http"]?.table else {
            return URL(string: "http://localhost:5555")!
        }

        if let baseURL = http["base_url"]?.string,
           let url = URL(string: baseURL),
           let scheme = url.scheme,
           ["http", "https"].contains(scheme) {
            return url
        }

        let port = ProcessInfo.processInfo.environment["SNAPDOG_HTTP_PORT"].flatMap(UInt16.init)
            .map(Int.init) ?? http["port"]?.int ?? 5555
        let scheme = http["tls_cert"]?.string != nil && http["tls_key"]?.string != nil ? "https" : "http"
        var url = URLComponents()
        url.scheme = scheme
        url.host = "localhost"
        url.port = (1...65535).contains(port) ? port : 5555
        return url.url!
    }

    private func scheduleRestart() {
        // Reset crash count if last crash was long ago (server was stable)
        if let last = lastCrash, Date().timeIntervalSince(last) > Self.crashCountResetInterval {
            crashCount = 0
        }
        crashCount += 1
        lastCrash = Date()

        guard crashCount <= Self.maxCrashRestarts else {
            appendLog("[SERVER] Too many crashes (\(crashCount)), not restarting")
            logger.error("Giving up after \(self.crashCount) consecutive crashes")
            return
        }

        let delay = min(pow(2.0, Double(crashCount - 1)), 30.0) // 1s, 2s, 4s, 8s, 16s, 30s
        appendLog("[SERVER] Restarting in \(Int(delay))s (attempt \(crashCount)/\(Self.maxCrashRestarts))...")
        logger.info("Auto-restart in \(delay)s (attempt \(self.crashCount))")

        retryTask?.cancel()
        retryTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard !Task.isCancelled, let self, !self.isRunning, !self.intentionalStop else { return }
            self.retryTask = nil
            self.start()
        }
    }

    private func appendLog(_ line: String) {
        logs.append(line)
        if logs.count > 1000 {
            logs.removeFirst(logs.count - 1000)
        }
    }
}
