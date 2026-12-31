import SwiftUI
import ServiceManagement

// MARK: - Config View

struct ConfigView: View {
    @Bindable var serverManager: ServerManager
    @State private var config = ConfigModel()
    @State private var saveTask: Task<Void, Never>?
    @State private var saveState: SaveState = .idle
    @State private var tab: SettingsTab = .general
    @State private var unreadableConfig = false
    @State private var confirmKnxCleanup = false
    @State private var damagedConfiguration: TOMLConfigParser.DamagedConfiguration?
    @State private var confirmReplacement = false
    @State private var backupURL: URL?
    @State private var apiKeySettings: TOMLConfigParser.APIKeySettings?
    @State private var apiKeyLoadError: String?
    @State private var confirmAPIKeyRemoval = false
    @State private var setupBaseline: ConfigurationSetup.Baseline?
    @State private var offeredSetup = false
    @State private var showTechnicalDetails = false
    @State private var navigation: FieldNavigation?
    @FocusState private var focusedField: Field?

    private struct FieldNavigation: Equatable {
        let id = UUID()
        let field: Field
    }

    private enum Field: Hashable {
        case zones, clients, clientMAC(UUID), clientZone(UUID), sampleRate, bitDepth, ports, streamingBind, codec
        case subsonicURL, mqttBroker, apiKeys, knxGateway, knxAddress, knxInterface, knxMode, knxGroup

        var tab: SettingsTab {
            switch self {
            case .zones: .zones
            case .clients, .clientMAC, .clientZone: .clients
            case .sampleRate, .bitDepth, .ports, .streamingBind, .codec: .audio
            case .subsonicURL: .sources
            case .mqttBroker, .apiKeys, .knxGateway, .knxAddress, .knxInterface, .knxMode, .knxGroup: .integration
            }
        }
    }

    private enum SettingsTab { case general, sources, audio, zones, clients, integration }

    enum SaveState: Equatable {
        case idle, saving, saved
        case apiKeysApplied
        case failed(String)
    }

    @AppStorage("startServerOnLaunch") private var startServerOnLaunch = false
    @AppStorage("receiveBetaUpdates") private var receiveBetaUpdates = false
    @State private var launchAtLogin = false
    @State private var pendingSave = false
    @State private var isLoading = false
    @Environment(\.controlActiveState) private var controlActiveState

    var body: some View {
        TabView(selection: $tab) {
            Tab("General", systemImage: "gearshape", value: .general) {
                settingsForm(.general) { generalForm }
            }
            Tab("Sources", systemImage: "music.note.house", value: .sources) {
                settingsForm(.sources) { sourcesForm }
            }
            Tab("Audio", systemImage: "waveform", value: .audio) {
                settingsForm(.audio) { audioForm }
            }
            Tab("Zones", systemImage: "rectangle.split.3x1", value: .zones) {
                settingsForm(.zones) { zonesForm }
            }
            Tab("Clients", systemImage: "speaker.wave.2", value: .clients) {
                settingsForm(.clients) { clientsForm }
            }
            Tab("Integration", systemImage: "antenna.radiowaves.left.and.right", value: .integration) {
                settingsForm(.integration) { integrationForm }
            }
        }
        .disabled(unreadableConfig)
        .tabViewStyle(.automatic)
        .frame(width: 510, height: 410)
        .safeAreaInset(edge: .top) { configurationBanner }
        .safeAreaInset(edge: .bottom) { statusBar }
        .onAppear {
            load()
            offerSetupIfNeeded(serverManager.configurationIssue)
            launchAtLogin = (SMAppService.mainApp.status == .enabled)
        }
        .onChange(of: serverManager.configurationIssue) { _, issue in
            showTechnicalDetails = false
            offerSetupIfNeeded(issue)
        }
        .onDisappear {
            if pendingSave {
                saveTask?.cancel()
                save()
            }
        }
        .onChange(of: controlActiveState) { _, state in
            // Pick up edits made to the TOML outside the app when the window regains focus —
            // but never clobber edits the user hasn't saved yet.
            if state == .key && !pendingSave && saveState != .saving
                && !hasPendingAPIKeyChanges && !confirmReplacement && !confirmAPIKeyRemoval && setupBaseline == nil {
                load()
            }
        }
        .modifier(AutoSaveObserver(config: config, save: debounceSave))
        .sheet(item: $setupBaseline) { baseline in
            ConfigurationSetupView(baseline: baseline, serverManager: serverManager) { mode in
                load(refreshValidation: false)
                saveState = .saved
                tab = mode == .local ? .zones : .integration
            }
        }
        .confirmationDialog("Remove incompatible KNX settings?", isPresented: $confirmKnxCleanup) {
            Button("Remove TOML group addresses", role: .destructive) {
                config.removeIncompatibleKnxDeviceSettings()
            }
        } message: {
            Text("This removes the gateway URL and TOML group addresses from the server, zones and clients. Program the addresses in ETS instead. ETS persistence stays enabled.")
        }
        .alert("Replace the damaged TOML file?", isPresented: $confirmReplacement, presenting: damagedConfiguration) { original in
            Button("Back Up and Replace", role: .destructive) { recoverConfiguration(original) }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            let path = ConfigurationFilePath.displayPath(for: serverManager.configPath)
            Text("SnapDog will replace the file at \(path). The original will be saved in a private backup folder. The replacement is local-only and contains no zones.")
        }
    }

    private func settingsForm<Content: View>(_ section: SettingsTab, @ViewBuilder content: () -> Content) -> some View {
        let fields = content()
        return ScrollViewReader { reader in
            Form { fields }
                .formStyle(.grouped)
                .task(id: navigation) {
                    guard let field = navigation?.field, field.tab == section, tab == section else { return }
                    reader.scrollTo(field, anchor: .center)
                    await Task.yield()
                    guard !Task.isCancelled else { return }
                    focusedField = field
                }
        }
    }

    private var issueField: Field? {
        switch serverManager.configurationIssue?.location {
        case .zones, .zoneKNX: .zones
        case .clients, .clientKNX: .clients
        case .clientMAC(let value):
            uniqueClient { $0.mac.caseInsensitiveCompare(value) == .orderedSame }.map { .clientMAC($0) } ?? .clients
        case .clientZone(let name):
            uniqueClient { $0.name == name }.map { .clientZone($0) } ?? .clients
        case .sampleRate: .sampleRate
        case .bitDepth: .bitDepth
        case .ports: .ports
        case .streamingBind: .streamingBind
        case .codec: .codec
        case .subsonicURL: .subsonicURL
        case .mqttBroker: .mqttBroker
        case .apiKeys: .apiKeys
        case .knxGateway: .knxGateway
        case .knxAddress: .knxAddress
        case .knxInterface: .knxInterface
        case .knxMode: .knxMode
        case .knxGroup: .knxGroup
        case .setup, .toml, nil: nil
        }
    }

    private func uniqueClient(where matches: (ConfigModel.ClientEntry) -> Bool) -> UUID? {
        let clients = config.clients.filter(matches)
        return clients.count == 1 ? clients.first?.id : nil
    }

    @ViewBuilder
    private func inlineIssue(_ field: Field) -> some View {
        if issueField == field, let hint = serverManager.configurationIssue?.location?.guidance {
            Label(hint, systemImage: "exclamationmark.circle")
                .font(.caption)
                .foregroundStyle(.red)
                .accessibilityIdentifier("configuration-field-error")
        }
    }

    private func offerSetupIfNeeded(_ issue: ConfigurationIssue?) {
        guard issue?.needsSetup == true, !offeredSetup, !unreadableConfig,
              !pendingSave, !hasPendingAPIKeyChanges else { return }
        offeredSetup = true
        beginSetup()
    }

    private func beginSetup() {
        offeredSetup = true
        do {
            setupBaseline = try ConfigurationSetup.begin(at: serverManager.configPath)
        } catch {
            saveState = .failed(error.localizedDescription)
            tab = .zones
        }
    }

    @ViewBuilder
    private var configurationBanner: some View {
        if let issue = serverManager.configurationIssue {
            VStack(alignment: .leading, spacing: 6) {
                Label(issue.title, systemImage: "exclamationmark.triangle.fill")
                    .font(.headline)
                    .foregroundStyle(.orange)
                Text(issue.location?.guidance ?? (issue.location == .toml ? String(localized: "Open the TOML file to fix this configuration error.") : issue.detail))
                    .font(.callout)
                    .lineLimit(5)
                    .textSelection(.enabled)
                HStack {
                    if issue.needsSetup {
                        Button("Set Up Server…", action: beginSetup)
                            .buttonStyle(.borderedProminent)
                            .disabled(pendingSave || hasPendingAPIKeyChanges)
                    } else if let field = issueField, !unreadableConfig {
                        Button("Show Affected Setting") {
                            tab = field.tab
                            navigation = FieldNavigation(field: field)
                        }
                        .buttonStyle(.borderedProminent)
                    }
                    if issue != .missing && FileManager.default.fileExists(atPath: serverManager.configPath.path) {
                        Button("Open TOML File…") { serverManager.openConfigInEditor() }
                    }
                    if damagedConfiguration != nil {
                        Button("Replace Damaged File…") { confirmReplacement = true }
                    }
                    Button("Check Configuration") { load() }
                        .disabled(pendingSave || saveState == .saving || serverManager.isCheckingConfiguration || hasPendingAPIKeyChanges)
                }
                if case .invalid = issue {
                    DisclosureGroup("Technical Details", isExpanded: $showTechnicalDetails) {
                        ScrollView {
                            Text(issue.detail)
                                .font(.caption.monospaced())
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .frame(maxHeight: 115)
                    }
                }
                if let backupURL {
                    Button("Reveal Original Backup in Finder") { NSWorkspace.shared.activateFileViewerSelecting([backupURL]) }
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(.bar)
        } else if serverManager.configurationIsReady && !serverManager.isRunning {
            Label("Configuration ready", systemImage: "checkmark.circle.fill")
                .foregroundStyle(.secondary)
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(.bar)
        }
    }

    // MARK: - General Tab

    @ViewBuilder
    private var generalForm: some View {
        SwiftUI.Section("Startup") {
            Toggle("Launch SnapDog at login", isOn: $launchAtLogin)
                .onChange(of: launchAtLogin) { _, enabled in setLaunchAtLogin(enabled) }
            Toggle("Start server automatically on launch", isOn: $startServerOnLaunch)
        }
        SwiftUI.Section {
            ConfigurationFilePath(url: serverManager.configPath)
            Button("Open TOML File…") { serverManager.openConfigInEditor() }
                .disabled(pendingSave || !FileManager.default.fileExists(atPath: serverManager.configPath.path))
            Button("Show in Finder") { serverManager.showConfigurationInFinder() }
                .disabled(!FileManager.default.fileExists(atPath: serverManager.configPath.path))
            if let backupURL {
                Button("Reveal Original Backup in Finder") {
                    NSWorkspace.shared.activateFileViewerSelecting([backupURL])
                }
            }
        } header: {
            Text("Configuration File")
        } footer: {
            Text("Advanced options not shown here can be edited in the TOML file.")
        }
        SwiftUI.Section {
            Toggle("Receive beta updates", isOn: $receiveBetaUpdates)
        } header: {
            Text("Updates")
        } footer: {
            Text("Beta builds may be unstable. Takes effect on the next update check.")
        }
    }

    private func setLaunchAtLogin(_ enabled: Bool) {
        do {
            if enabled {
                try SMAppService.mainApp.register()
            } else {
                try SMAppService.mainApp.unregister()
            }
        } catch {
            // Revert the toggle to the real service state on failure.
            launchAtLogin = (SMAppService.mainApp.status == .enabled)
        }
    }

    // MARK: - Sources Tab

    @ViewBuilder
    private var sourcesForm: some View {
        SwiftUI.Section("Subsonic") {
            Toggle("Enable", isOn: $config.subsonic.enabled)
            if config.subsonic.enabled {
                TextField("Server URL", text: $config.subsonic.url, prompt: Text("http://navidrome:4533"))
                    .focused($focusedField, equals: .subsonicURL)
                    .id(Field.subsonicURL)
                inlineIssue(.subsonicURL)
                TextField("Username", text: $config.subsonic.username)
                SecureField("Password", text: $config.subsonic.password)
                Picker("Stream format", selection: $config.subsonic.format) {
                    Text("Original file").tag("raw")
                    Text("FLAC").tag("flac")
                    Text("MP3").tag("mp3")
                    Text("Opus").tag("opus")
                }
                Toggle("Skip TLS verification", isOn: $config.subsonic.tlsSkipVerify)
            }
        }

        SwiftUI.Section("AirPlay") {
            SecureField("Password", text: $config.airplayPassword, prompt: Text("No password"))
                .help("Optional password for AirPlay connections")
            Picker("Protocol", selection: $config.airplayMode) {
                Text("AirPlay 2").tag("airplay2")
                Text("AirPlay 1").tag("airplay1")
            }
        }

        SwiftUI.Section("Spotify") {
            Toggle("Enable Spotify Connect", isOn: $config.spotify.enabled)
            if config.spotify.enabled {
                TextField("Device name", text: $config.spotify.name, prompt: Text("Uses zone names"))
                    .help("Name of the Spotify Connect device. With one zone the device is called exactly this; with several zones each is called \"<name> <zone name>\". Leave empty to use the zone names. A zone with its own Spotify name (Zones tab) keeps that name.")
                let names = config.spotifyDeviceNames
                if !names.isEmpty {
                    LabeledContent("Spotify devices") {
                        Text(names.joined(separator: ", "))
                            .foregroundStyle(.secondary)
                            .multilineTextAlignment(.trailing)
                            .textSelection(.enabled)
                    }
                }
                Picker("Bitrate", selection: $config.spotify.bitrate) {
                    Text("96 kbps").tag(96)
                    Text("160 kbps").tag(160)
                    Text("320 kbps").tag(320)
                }
            }
        }

        SwiftUI.Section {
            ForEach($config.radios) { $radio in
                VStack(alignment: .leading, spacing: 4) {
                    TextField("Station Name", text: $radio.name, prompt: Text("Station Name"))
                    TextField("Stream URL", text: $radio.url, prompt: Text("https://..."))
                    TextField("Cover Image URL", text: $radio.cover, prompt: Text("Optional"))
                }
                .padding(.vertical, 2)
            }
            .onDelete { config.radios.remove(atOffsets: $0) }
            .onMove { config.radios.move(fromOffsets: $0, toOffset: $1) }
        } header: {
            Text("Radio Stations")
        } footer: {
            HStack {
                Button("Add radio station", systemImage: "plus") {
                    config.radios.append(.init())
                }
                Button("Remove last radio station", systemImage: "minus") {
                    if !config.radios.isEmpty { config.radios.removeLast() }
                }
                .disabled(config.radios.isEmpty)
                Spacer()
            }
            .buttonStyle(.borderless)
            .labelStyle(.iconOnly)
        }
    }

    // MARK: - Audio Tab

    @ViewBuilder
    private var audioForm: some View {
        SwiftUI.Section("Output Format") {
            Picker("Sample Rate", selection: $config.sampleRate) {
                Text("44.1 kHz").tag(44100)
                Text("48 kHz").tag(48000)
                Text("88.2 kHz").tag(88200)
                Text("96 kHz").tag(96000)
                Text("176.4 kHz").tag(176400)
                Text("192 kHz").tag(192000)
            }
            .pickerStyle(.menu)
            .focused($focusedField, equals: .sampleRate)
            .id(Field.sampleRate)
            inlineIssue(.sampleRate)
            Picker("Bit Depth", selection: $config.bitDepth) {
                Text("16-bit").tag(16)
                Text("24-bit").tag(24)
                Text("32-bit").tag(32)
            }
            .pickerStyle(.menu)
            .focused($focusedField, equals: .bitDepth)
            .id(Field.bitDepth)
            inlineIssue(.bitDepth)
        }
        SwiftUI.Section("Mixing") {
            Picker("Source conflict", selection: $config.sourceConflict) {
                Text("Last wins").tag("last_wins")
                Text("Receiver wins").tag("receiver_wins")
            }
            Stepper("Zone switch fade: \(config.zoneSwitchFadeMs) ms",
                    value: $config.zoneSwitchFadeMs, in: 0...1000, step: 50)
            Stepper("Source switch fade: \(config.sourceSwitchFadeMs) ms",
                    value: $config.sourceSwitchFadeMs, in: 0...1000, step: 50)
        }
        SwiftUI.Section("Streaming") {
            Picker("Codec", selection: $config.codec) {
                Text("FLAC (lossless)").tag("flac")
                Text("PCM (uncompressed)").tag("pcm")
                Text("F32+LZ4 (low latency)").tag("f32lz4")
                Text("F32+LZ4 encrypted").tag("f32lz4e")
            }
            .pickerStyle(.menu)
            .id(Field.codec)
            inlineIssue(.codec)
            if config.codec == "f32lz4e" {
                SecureField("Encryption Key", text: $config.encryptionPsk, prompt: Text("Pre-shared key"))
                    .focused($focusedField, equals: .codec)
            }
            TextField("Streaming port", value: $config.streamingPort, format: .number.grouping(.never))
            TextField("Streaming bind address", text: $config.streamingBind, prompt: Text("Use network default"))
                .focused($focusedField, equals: .streamingBind)
                .id(Field.streamingBind)
                .help("Use 127.0.0.1 to restrict Snapcast audio to this Mac.")
            inlineIssue(.streamingBind)
            Picker("Group volume mode", selection: $config.groupVolumeMode) {
                Text("Absolute").tag("absolute")
                Text("Relative").tag("relative")
                Text("Compressed").tag("compressed")
            }
        }
        SwiftUI.Section("Server") {
            TextField("HTTP port", value: $config.httpPort, format: .number.grouping(.never))
                .focused($focusedField, equals: .ports)
                .id(Field.ports)
            inlineIssue(.ports)
            Picker("Unknown clients", selection: $config.unknownClients) {
                Text("Accept").tag("accept")
                Text("Ignore").tag("ignore")
                Text("Reject").tag("reject")
            }
            Picker("Default zone", selection: $config.defaultZone) {
                Text("First zone").tag("")
                ForEach(config.zones) { zone in
                    if !zone.name.isEmpty { Text(zone.name).tag(zone.name) }
                }
                if !config.defaultZone.isEmpty
                    && !config.zones.contains(where: { $0.name == config.defaultZone }) {
                    Text("\(config.defaultZone) (unknown)").tag(config.defaultZone)
                }
            }
        }
    }

    // MARK: - Zones & Clients Tab

    @ViewBuilder
    private var zonesForm: some View {
        SwiftUI.Section {
            inlineIssue(.zones)
            ForEach($config.zones) { $zone in
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        TextField("", text: $zone.icon)
                            .frame(width: 36)
                            .multilineTextAlignment(.center)
                            .accessibilityLabel("Zone icon")
                            .onTapGesture {
                                NSApp.orderFrontCharacterPalette(nil)
                            }
                        TextField("Zone Name", text: $zone.name)
                    }
                    if config.spotify.enabled {
                        TextField("Spotify name", text: $zone.spotifyName,
                                  prompt: Text("Optional, replaces the Spotify device name of this zone"))
                            .font(.callout)
                    }
                    if config.knx.enabled && config.knx.role == "client" {
                        DisclosureGroup("KNX group addresses") {
                            ForEach(ConfigModel.zoneKnxFields, id: \.self) { field in
                                TextField(field, text: gaBinding($zone.knx, field), prompt: Text("1/2/3"))
                                    .font(.callout)
                            }
                        }
                    }
                }
                .padding(.vertical, 2)
            }
            .onDelete { config.zones.remove(atOffsets: $0) }
            .onMove { config.zones.move(fromOffsets: $0, toOffset: $1) }
        } footer: {
            HStack {
                Button("Add zone", systemImage: "plus") {
                    config.zones.append(.init(name: "New Zone"))
                }
                Button("Remove last zone", systemImage: "minus") {
                    if !config.zones.isEmpty { config.zones.removeLast() }
                }
                .disabled(config.zones.isEmpty)
                Spacer()
            }
            .buttonStyle(.borderless)
            .labelStyle(.iconOnly)
        }
        .id(Field.zones)
    }

    private var clientsForm: some View {
        SwiftUI.Section {
            inlineIssue(.clients)
            ForEach($config.clients) { $client in
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        TextField("", text: $client.icon)
                            .frame(width: 36)
                            .multilineTextAlignment(.center)
                            .accessibilityLabel("Client icon")
                            .onTapGesture {
                                NSApp.orderFrontCharacterPalette(nil)
                            }
                        TextField("Name", text: $client.name)
                    }
                    TextField("MAC", text: $client.mac, prompt: Text("aa:bb:cc:dd:ee:ff"))
                        .font(.callout)
                        .focused($focusedField, equals: .clientMAC(client.id))
                        .id(Field.clientMAC(client.id))
                    inlineIssue(.clientMAC(client.id))
                    Picker("Zone", selection: $client.zone) {
                        if client.zone.isEmpty { Text("Choose a zone").tag("") }
                        ForEach(config.zones) { zone in
                            if !zone.name.isEmpty { Text(zone.name).tag(zone.name) }
                        }
                        // Keep a zone that isn't in the current list so editing doesn't drop it.
                        if !client.zone.isEmpty && !config.zones.contains(where: { $0.name == client.zone }) {
                            Text("\(client.zone) (unknown)").tag(client.zone)
                        }
                    }
                    .pickerStyle(.menu)
                    .focused($focusedField, equals: .clientZone(client.id))
                    .id(Field.clientZone(client.id))
                    inlineIssue(.clientZone(client.id))
                    if config.knx.enabled && config.knx.role == "client" {
                        DisclosureGroup("KNX group addresses") {
                            ForEach(ConfigModel.clientKnxFields, id: \.self) { field in
                                TextField(field, text: gaBinding($client.knx, field), prompt: Text("1/2/3"))
                                    .font(.callout)
                            }
                        }
                    }
                }
                .padding(.vertical, 2)
            }
            .onDelete { config.clients.remove(atOffsets: $0) }
            .onMove { config.clients.move(fromOffsets: $0, toOffset: $1) }
        } footer: {
            HStack {
                Button("Add client", systemImage: "plus") {
                    var client = ConfigModel.ClientEntry()
                    client.zone = config.zones.first?.name ?? ""
                    config.clients.append(client)
                }
                Button("Remove last client", systemImage: "minus") {
                    if !config.clients.isEmpty { config.clients.removeLast() }
                }
                .disabled(config.clients.isEmpty)
                Spacer()
            }
            .buttonStyle(.borderless)
            .labelStyle(.iconOnly)
        }
        .id(Field.clients)
    }

    // MARK: - Integration Tab

    @ViewBuilder
    private var integrationForm: some View {
        SwiftUI.Section {
            Toggle("Enable MQTT", isOn: $config.mqtt.enabled)
            Group {
                TextField("Broker", text: $config.mqtt.broker, prompt: Text("host:port"))
                    .focused($focusedField, equals: .mqttBroker)
                    .id(Field.mqttBroker)
                inlineIssue(.mqttBroker)
                TextField("Client ID", text: $config.mqtt.clientId)
                TextField("Username", text: $config.mqtt.username)
                SecureField("Password", text: $config.mqtt.password)
                TextField("Base Topic", text: $config.mqtt.baseTopic)
            }
            .disabled(!config.mqtt.enabled)
        } header: {
            Text("MQTT")
        } footer: {
            if config.mqtt.enabled {
                Text("Use a broker hostname, host:port, or mqtts://host:port for TLS.")
            }
        }

        SwiftUI.Section {
            Toggle("Enable KNX", isOn: $config.knx.enabled)
            if config.knx.enabled {
                Picker("Role", selection: $config.knx.role) {
                    Text("Client (connect to gateway)").tag("client")
                    Text("Device (ETS-programmable)").tag("device")
                }
                .focused($focusedField, equals: .knxMode)
                .id(Field.knxMode)
                inlineIssue(.knxMode)
                if config.knx.role == "device" {
                    TextField("Individual address", text: $config.knx.individualAddress,
                              prompt: Text("1.1.100"))
                        .focused($focusedField, equals: .knxAddress)
                        .id(Field.knxAddress)
                    inlineIssue(.knxAddress)
                    TextField("KNX network interface", text: $config.knx.bind,
                              prompt: Text(verbatim: "en0 / 192.168.1.10"))
                        .focused($focusedField, equals: .knxInterface)
                        .id(Field.knxInterface)
                    inlineIssue(.knxInterface)
                    Toggle("Start in KNX programming mode", isOn: $config.knx.startProgrammingMode)
                    Toggle("Restart after ETS programming", isOn: $config.knx.restartAfterEts)
                    if config.hasIncompatibleKnxDeviceSettings {
                        Button("Remove incompatible KNX settings…") { confirmKnxCleanup = true }
                    }
                } else {
                    TextField("Gateway URL", text: $config.knx.url,
                              prompt: Text("udp://192.168.1.50:3671"))
                        .focused($focusedField, equals: .knxGateway)
                        .id(Field.knxGateway)
                    inlineIssue(.knxGateway)
                    DisclosureGroup("KNX group addresses") {
                        ForEach(ConfigModel.globalKnxFields, id: \.self) { field in
                            TextField(field, text: gaBinding($config.knx.addresses, field), prompt: Text("1/2/3"))
                                .font(.callout)
                        }
                    }
                    .id(Field.knxGroup)
                    inlineIssue(.knxGroup)
                }
                TextField("KNX heartbeat (minutes)", value: $config.knx.heartbeatMinutes, format: .number.grouping(.never))
                Toggle("Set system clock from KNX", isOn: $config.knx.syncSystemClock)
            }
        } header: {
            Text("KNX")
        } footer: {
            if config.knx.enabled {
                if config.knx.role == "device" {
                    Text("ETS programs the group addresses. ETS persistence is required.")
                    Text("After commissioning, ETS supplies the application settings, including zones, clients and sources.")
                } else {
                    Text("Configure group addresses here and in the Zones and Clients tabs.")
                }
            }
        }

        apiKeysForm
    }

    @ViewBuilder
    private var apiKeysForm: some View {
        SwiftUI.Section {
            inlineIssue(.apiKeys)
            if let apiKeyLoadError {
                Text(apiKeyLoadError).font(.caption).foregroundStyle(.red)
            }
            ForEach($config.apiKeys) { $key in
                SecureField("API key", text: $key.value, prompt: Text("Bearer token"))
            }
            .onDelete { config.apiKeys.remove(atOffsets: $0) }
        } header: {
            Text("API Keys")
        } footer: {
            HStack {
                Button("Add API key", systemImage: "plus") { config.apiKeys.append(.init()) }
                Button("Remove last API key", systemImage: "minus") {
                    if !config.apiKeys.isEmpty { config.apiKeys.removeLast() }
                }
                .disabled(config.apiKeys.isEmpty)
                Spacer()
                if hasPendingAPIKeyChanges {
                    Text("API key changes not applied")
                        .font(.caption).foregroundStyle(.secondary)
                } else if let apiKeySettings {
                    Text(apiKeySettings.values.isEmpty ? "No keys in Settings" : "Bearer token required")
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
            .buttonStyle(.borderless)
            .labelStyle(.iconOnly)
            HStack {
                Button("Apply API Key Changes") {
                    if proposedAPIKeys.isEmpty {
                        confirmAPIKeyRemoval = true
                    } else {
                        applyAPIKeys()
                    }
                }
                .disabled(apiKeySettings == nil || (!hasPendingAPIKeyChanges && apiKeySettings?.hasLegacyKeys != true))
                if hasPendingAPIKeyChanges || apiKeyLoadError != nil {
                    Button("Reload API Keys") { loadAPIKeys() }
                }
            }
            if apiKeySettings?.hasLegacyKeys == true {
                Text("Applying these keys removes the old API key values from the TOML file.")
            }
            Text("API key changes are saved to the macOS Keychain only when you click Apply API Key Changes.")
        }
        .id(Field.apiKeys)
        .alert("Remove all API keys?", isPresented: $confirmAPIKeyRemoval) {
            Button("Remove API Keys", role: .destructive) { applyAPIKeys() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("The server will no longer require a bearer token after restart. Legacy API keys in the TOML file will be removed too.")
        }
    }

    // MARK: - Auto-save

    private var proposedAPIKeys: [String] {
        TOMLConfigParser.normalizedAPIKeys(config.apiKeys.map(\.value))
    }

    private var hasPendingAPIKeyChanges: Bool {
        guard let apiKeySettings else { return false }
        return proposedAPIKeys != TOMLConfigParser.normalizedAPIKeys(apiKeySettings.values)
    }

    private func loadAPIKeys() {
        do {
            let settings = try TOMLConfigParser.apiKeySettings(at: serverManager.configPath) {
                try Secrets.read(Secrets.apiKeys)
            }
            apiKeySettings = settings
            apiKeyLoadError = nil
            config.apiKeys = settings.values.map { .init(value: $0) }
        } catch {
            apiKeySettings = nil
            apiKeyLoadError = error.localizedDescription
        }
    }

    private func applyAPIKeys() {
        guard !unreadableConfig, let apiKeySettings else { return }
        do {
            self.apiKeySettings = try TOMLConfigParser.applyAPIKeys(
                proposedAPIKeys, to: serverManager.configPath, replacing: apiKeySettings,
                readKeychain: { try Secrets.read(Secrets.apiKeys) },
                writeKeychain: { try Secrets.write($0, Secrets.apiKeys) })
            serverManager.configurationDidChange()
            saveState = .apiKeysApplied
        } catch {
            saveState = .failed(error.localizedDescription)
            serverManager.configurationDidChange()
        }
    }

    private func recoverConfiguration(_ original: TOMLConfigParser.DamagedConfiguration) {
        do {
            backupURL = try TOMLConfigParser.replaceDamagedConfiguration(original)
            serverManager.configurationDidChange()
            load(refreshValidation: false)
            saveState = .saved
            beginSetup()
        } catch {
            load()
            saveState = .failed(error.localizedDescription)
        }
    }

    private func debounceSave() {
        // Ignore the model changes that a `load()` itself produces — only real user edits
        // should schedule a write (otherwise loading would spuriously re-save and flag
        // "Restart to apply").
        guard !isLoading, !unreadableConfig else { return }
        pendingSave = true
        saveState = .saving
        saveTask?.cancel()
        saveTask = Task {
            try? await Task.sleep(for: .milliseconds(500))
            guard !Task.isCancelled else { return }
            save()
        }
    }

    private func load(refreshValidation: Bool = true) {
        isLoading = true
        saveTask?.cancel()
        pendingSave = false
        saveState = .idle
        damagedConfiguration = nil
        do {
            config = try TOMLConfigParser.load(from: serverManager.configPath)
            unreadableConfig = false
        } catch let error as NSError where error.domain == NSCocoaErrorDomain
                && [NSFileNoSuchFileError, NSFileReadNoSuchFileError].contains(error.code) {
            config = ConfigModel()
            unreadableConfig = false
        } catch {
            unreadableConfig = true
            apiKeySettings = nil
            config.apiKeys = []
            damagedConfiguration = try? TOMLConfigParser.damagedConfiguration(at: serverManager.configPath)
        }
        // API keys have their own explicit apply action, independent of the other secret fields.
        if let v = Secrets.get(Secrets.subsonicPassword), !v.isEmpty { config.subsonic.password = v }
        if let v = Secrets.get(Secrets.mqttPassword), !v.isEmpty { config.mqtt.password = v }
        if let v = Secrets.get(Secrets.encryptionPsk), !v.isEmpty { config.encryptionPsk = v }
        if !unreadableConfig { loadAPIKeys() }
        // Re-enable saving on the next runloop turn, after the config-replacement onChange
        // handlers have fired and been ignored.
        DispatchQueue.main.async { isLoading = false }
        if refreshValidation { serverManager.checkConfiguration() }
    }

    private func save() {
        guard !unreadableConfig else { return }
        pendingSave = false
        saveState = .saving
        do {
            // Never replace a file that cannot be read or parsed. Do not update the
            // Keychain for an edit that failed to save to disk.
            try TOMLConfigParser.save(config, to: serverManager.configPath)
            // Secrets go to the Keychain; the parser writes only placeholders/omits them.
            Secrets.set(config.subsonic.password, Secrets.subsonicPassword)
            Secrets.set(config.mqtt.password, Secrets.mqttPassword)
            Secrets.set(config.encryptionPsk, Secrets.encryptionPsk)
            serverManager.configurationDidChange()
            saveState = .saved
        } catch {
            saveState = .failed(error.localizedDescription)
        }
    }

    // MARK: - Status / restart bar

    @ViewBuilder
    private var statusBar: some View {
        VStack(alignment: .leading, spacing: 5) {
            saveAndServerStatus
            if !unreadableConfig {
                Text("Server settings save automatically. A running server uses the saved changes after restart.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(.bar)
    }

    @ViewBuilder
    private var saveAndServerStatus: some View {
        HStack(spacing: 8) {
            switch saveState {
            case .idle:
                EmptyView()
            case .saving:
                ProgressView().controlSize(.small)
                Text("Saving…").font(.caption).foregroundStyle(.secondary)
            case .saved:
                Label("Configuration Saved", systemImage: "checkmark.circle.fill")
                    .font(.caption).foregroundStyle(.secondary)
            case .apiKeysApplied:
                Label("API key changes applied", systemImage: "checkmark.circle.fill")
                    .font(.caption).foregroundStyle(.secondary)
            case .failed(let message):
                Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.red)
                Text(message).font(.caption).foregroundStyle(.red).lineLimit(2).help(message)
            }
            Spacer()
            if serverManager.isCheckingConfiguration {
                Text("Checking configuration…").font(.caption).foregroundStyle(.secondary)
            } else if serverManager.isRunning && serverManager.configDirty {
                Button("Restart to apply") { serverManager.restart() }
                    .controlSize(.small)
                    .disabled(pendingSave || hasPendingAPIKeyChanges || unreadableConfig || serverManager.configurationIssue != nil)
            } else if !serverManager.isRunning {
                Button("Start Server") { serverManager.start() }
                    .controlSize(.small)
                    .disabled(pendingSave || hasPendingAPIKeyChanges || unreadableConfig || serverManager.configurationIssue != nil)
            }
        }
        .frame(minHeight: 20)
    }

    // MARK: - Validation

    /// A `Binding<String>` onto one entry of a `[field: group-address]` dictionary.
    private func gaBinding(_ knx: Binding<[String: String]>, _ key: String) -> Binding<String> {
        Binding(
            get: { knx.wrappedValue[key] ?? "" },
            set: { knx.wrappedValue[key] = $0.isEmpty ? nil : $0 }
        )
    }
}

/// Installs the config auto-save observers in a separate type-check context (and split into
/// two chains) so the ConfigView body expression stays small enough for the Swift compiler.
private struct AutoSaveObserver: ViewModifier {
    let config: ConfigModel
    let save: () -> Void

    func body(content: Content) -> some View {
        let a = content
            .onChange(of: config.subsonic) { _, _ in save() }
            .onChange(of: config.spotify) { _, _ in save() }
            .onChange(of: config.mqtt) { _, _ in save() }
            .onChange(of: config.knx) { _, _ in save() }
            .onChange(of: config.zones) { _, _ in save() }
            .onChange(of: config.clients) { _, _ in save() }
            .onChange(of: config.radios) { _, _ in save() }
            .onChange(of: config.airplayPassword) { _, _ in save() }
            .onChange(of: config.airplayMode) { _, _ in save() }
            .onChange(of: config.codec) { _, _ in save() }
            .onChange(of: config.encryptionPsk) { _, _ in save() }
        return a
            .onChange(of: config.sampleRate) { _, _ in save() }
            .onChange(of: config.bitDepth) { _, _ in save() }
            .onChange(of: config.sourceConflict) { _, _ in save() }
            .onChange(of: config.zoneSwitchFadeMs) { _, _ in save() }
            .onChange(of: config.sourceSwitchFadeMs) { _, _ in save() }
            .onChange(of: config.streamingPort) { _, _ in save() }
            .onChange(of: config.streamingBind) { _, _ in save() }
            .onChange(of: config.unknownClients) { _, _ in save() }
            .onChange(of: config.groupVolumeMode) { _, _ in save() }
            .onChange(of: config.defaultZone) { _, _ in save() }
            .onChange(of: config.httpPort) { _, _ in save() }
    }
}
