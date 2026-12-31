import SwiftUI

struct ConfigurationSetupView: View {
    let baseline: ConfigurationSetup.Baseline
    let serverManager: ServerManager
    let onSaved: (ConfigurationSetupDraft.Mode) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var draft = ConfigurationSetupDraft()
    @State private var step: Step = .mode
    @State private var failure: String?
    @State private var failureDetails: String?
    @State private var saveTask: Task<Void, Never>?
    @State private var savedURL: URL?
    @FocusState private var focus: Input?

    private enum Step { case mode, details, review, complete }
    private enum Input { case zone, gateway, address }

    private var mode: ConfigurationSetupDraft.Mode { baseline.offersModeChoice ? draft.mode : .local }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 4) {
                Label {
                    if step == .complete { Text("Configuration Saved") } else { Text("Set Up SnapDog Server") }
                } icon: {
                    Image(systemName: step == .complete ? "checkmark.circle.fill" : "speaker.wave.2")
                        .foregroundStyle(step == .complete ? Color.green : Color.accentColor)
                }
                    .font(.title2.bold())
                    .accessibilityAddTraits(.isHeader)
                stepTitle.foregroundStyle(.secondary)
            }
            .padding(22)
            Divider()
            Form {
                switch step {
                case .mode: modeForm
                case .details: detailsForm
                case .review: reviewForm
                case .complete: completionForm
                }
                if let failure {
                    Label(failure, systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(.red)
                        .textSelection(.enabled)
                        .accessibilityIdentifier("setup-validation-error")
                    if let failureDetails {
                        DisclosureGroup("Technical Details") {
                            Text(failureDetails)
                                .font(.caption.monospaced())
                                .textSelection(.enabled)
                        }
                    }
                }
            }
            .formStyle(.grouped)
            .scrollBounceBehavior(.basedOnSize)
            Divider()
            if step == .review {
                saveLocation
                Divider()
            }
            footer.padding(16)
        }
        .frame(width: 520, height: 455)
        .interactiveDismissDisabled(saveTask != nil)
        .onAppear {
            if !baseline.offersModeChoice { show(.details) }
        }
        .onDisappear { saveTask?.cancel() }
    }

    private var stepTitle: Text {
        switch step {
        case .mode: Text("Choose how to configure SnapDog.")
        case .details:
            baseline.offersModeChoice ? Text("Enter the details for this setup.") : Text("Add your first playback zone.")
        case .review: Text("Review the configuration before saving.")
        case .complete:
            if serverManager.isRunning && serverManager.configDirty {
                Text("The server is still using its previous configuration. Restart to apply the saved changes.")
            } else if serverManager.isRunning {
                Text("The server is running.")
            } else {
                Text("The server has not been started.")
            }
        }
    }

    private var modeForm: some View {
        SwiftUI.Section {
            Picker("Configuration method", selection: $draft.mode) {
                ForEach(ConfigurationSetupDraft.Mode.allCases) { mode in
                    Label(mode.title, systemImage: mode.symbol).tag(mode)
                }
            }
            .pickerStyle(.radioGroup)
            Text(draft.mode.summary)
                .foregroundStyle(.secondary)
        }
    }

    @ViewBuilder
    private var detailsForm: some View {
        if mode != .ets {
            SwiftUI.Section {
                TextField("Zone Name", text: $draft.zoneName, prompt: Text("Living Room"))
                    .focused($focus, equals: .zone)
            } footer: {
                Text("Use the name of the room or area where you want to play music.")
            }
        }
        if mode == .gateway {
            SwiftUI.Section {
                TextField("Gateway URL", text: $draft.gateway, prompt: Text("udp://192.168.1.50:3671"))
                    .focused($focus, equals: .gateway)
            } footer: {
                Text("Enter the gateway’s address and port. Add group addresses in Settings after setup.")
            }
        }
        if mode == .ets {
            SwiftUI.Section {
                TextField("Individual address", text: $draft.individualAddress, prompt: Text("1.1.100"))
                    .focused($focus, equals: .address)
                Toggle("Start in KNX programming mode", isOn: $draft.startProgrammingMode)
            } footer: {
                Text("Enable programming mode when you are ready to commission the device in ETS.")
            }
        }
        if baseline.offersModeChoice && mode != .ets {
            SwiftUI.Section {
                Toggle("Allow Snapcast speakers over the network", isOn: $draft.enableNetworkSpeakers)
            } footer: {
                Text("The network audio stream is not authenticated. Enable this only on a trusted network.")
            }
        }
    }

    @ViewBuilder
    private var reviewForm: some View {
        SwiftUI.Section {
            if baseline.offersModeChoice {
                LabeledContent("Configuration method", value: mode.title)
            }
            if mode != .ets {
                LabeledContent("Zone Name", value: draft.trimmedZone)
            }
            if mode == .gateway {
                LabeledContent("Gateway URL", value: draft.trimmedGateway)
            } else if mode == .ets {
                LabeledContent("Individual address", value: draft.trimmedAddress)
                if draft.startProgrammingMode {
                    Label("KNX programming mode will be active at startup.", systemImage: "switch.2")
                }
            }
            if baseline.offersModeChoice && mode != .ets {
                LabeledContent("Snapcast audio") {
                    if draft.enableNetworkSpeakers {
                        Text("Network access enabled")
                    } else {
                        Text("This Mac only")
                    }
                }
            }
        } footer: {
            if baseline.offersModeChoice {
                Text("The web interface will initially be available only on this Mac.")
                if mode == .ets {
                    Text("After commissioning, ETS supplies the audio settings. Check the network access of the commissioned server.")
                }
            } else {
                Text("Only the first zone will be added. Your existing settings stay in place.")
            }
            Text("SnapDog checks the configuration before saving. Saving does not start the server.")
        }
    }

    private var saveLocation: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("Save Location")
                .font(.headline)
                .accessibilityAddTraits(.isHeader)
            ConfigurationFilePath(url: baseline.destination)
            Text("SnapDog uses this file automatically. You don’t need to choose a folder.")
                .font(.callout)
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 22)
        .padding(.vertical, 12)
    }

    @ViewBuilder
    private var completionForm: some View {
        SwiftUI.Section("Saved To") {
            if let savedURL {
                ConfigurationFilePath(url: savedURL)
                Button("Show in Finder") { serverManager.showConfigurationInFinder(savedURL) }
            }
        }
        if serverManager.isCheckingConfiguration {
            Label("Checking configuration…", systemImage: "hourglass")
                .foregroundStyle(.secondary)
        } else if let issue = serverManager.configurationIssue {
            Label(issue.detail, systemImage: "exclamationmark.triangle")
                .foregroundStyle(.red)
                .textSelection(.enabled)
        }
    }

    @ViewBuilder
    private var footer: some View {
        if step == .complete {
            HStack {
                Button("Done") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Spacer()
                if serverManager.isRunning && serverManager.configDirty {
                    Button("Restart to apply") {
                        dismiss()
                        serverManager.restart()
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(serverManager.isCheckingConfiguration || serverManager.configurationIssue != nil)
                } else if !serverManager.isRunning {
                    Button("Start Server") {
                        dismiss()
                        serverManager.start()
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(serverManager.isCheckingConfiguration || serverManager.configurationIssue != nil)
                }
            }
        } else {
            draftFooter
        }
    }

    private var draftFooter: some View {
        HStack {
            Button("Cancel") { dismiss() }
                .keyboardShortcut(.cancelAction)
                .disabled(saveTask != nil)
            Spacer()
            if saveTask != nil {
                ProgressView().controlSize(.small)
                Text("Checking configuration…").foregroundStyle(.secondary)
            }
            if step == .review || (step == .details && baseline.offersModeChoice) {
                Button("Back") { show(step == .review ? .details : .mode) }
                    .disabled(saveTask != nil)
            }
            if step == .review {
                Button("Check and Save", action: save)
                    .keyboardShortcut(.defaultAction)
                    .disabled(saveTask != nil)
            } else {
                Button("Continue", action: advance)
                    .keyboardShortcut(.defaultAction)
            }
        }
    }

    private func advance() {
        if step == .mode {
            show(.details)
            return
        }
        do {
            _ = try ConfigurationSetup.prepare(draft, from: baseline)
            show(.review)
        } catch {
            failure = error.localizedDescription
            switch error as? ConfigurationSetup.SetupError {
            case .zoneRequired: focus = .zone
            case .gatewayRequired: focus = .gateway
            case .addressRequired: focus = .address
            default: break
            }
        }
    }

    private func show(_ step: Step) {
        failure = nil
        failureDetails = nil
        self.step = step
        if step == .details { focus = mode == .ets ? .address : .zone }
    }

    private func save() {
        failure = nil
        failureDetails = nil
        saveTask = Task { @MainActor in
            defer { saveTask = nil }
            do {
                savedURL = try await serverManager.saveSetup(draft, from: baseline)
                onSaved(mode)
                show(.complete)
            } catch is CancellationError {
                return
            } catch let error as ServerManager.SetupBlocked {
                if error.issue.location == .knxGateway {
                    show(.details)
                    focus = .gateway
                } else if error.issue.location == .knxAddress {
                    show(.details)
                    focus = .address
                }
                if let hint = error.issue.location?.guidance {
                    failure = hint
                    failureDetails = error.issue.detail
                } else {
                    failure = error.localizedDescription
                }
            } catch {
                failure = error.localizedDescription
            }
        }
    }
}

/// Show the real destination rather than asking users to choose a folder or exposing
/// their full home directory path. The path can also be copied out of the dialog.
struct ConfigurationFilePath: View {
    let url: URL

    static func displayPath(for url: URL) -> String {
        (url.path as NSString).abbreviatingWithTildeInPath
    }

    var body: some View {
        Text(Self.displayPath(for: url))
            .font(.callout.monospaced())
            .fixedSize(horizontal: false, vertical: true)
            .textSelection(.enabled)
            .accessibilityIdentifier("configuration-file-path")
    }
}
