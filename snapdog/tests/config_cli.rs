// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 Fabian Schmieder

use std::process::Command;

#[test]
fn knx_os_contract_can_be_checked_without_starting_services() {
    let output = Command::new(env!("CARGO_BIN_EXE_snapdog"))
        .args(["--verify-knx-os-contract", "4"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"SNAPDOG_KNX_OS_CONTRACT_4\n");
    assert_eq!(output.stderr, [] as [u8; 0]);
    let old = Command::new(env!("CARGO_BIN_EXE_snapdog"))
        .args(["--verify-knx-os-contract", "3"])
        .output()
        .unwrap();
    assert!(!old.status.success());
}

#[test]
fn check_config_accepts_valid_configuration_without_starting_services() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("snapdog.toml");
    std::fs::write(
        &path,
        r#"
            [[zone]]
            name = "Living"
        "#,
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_snapdog"))
        .args(["--config", path.to_str().unwrap(), "--check-config"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim().lines().last(), Some("Configuration is valid"));
    assert!(stdout.contains("Interfaces of this host:"), "{stdout}");
    assert!(stdout.contains("Listeners:"), "{stdout}");
}

#[test]
fn check_config_rejects_invalid_configuration() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("snapdog.toml");
    std::fs::write(
        &path,
        r#"
            [audio]
            sample_rate = 12345

            [[zone]]
            name = "Living"
        "#,
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_snapdog"))
        .args(["--config", path.to_str().unwrap(), "--check-config"])
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Unsupported sample rate"));
}

fn run_check(config: &str, extra_args: &[&str]) -> std::process::Output {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("snapdog.toml");
    std::fs::write(&path, config).unwrap();
    Command::new(env!("CARGO_BIN_EXE_snapdog"))
        .args(["--config", path.to_str().unwrap(), "--check-config"])
        .args(extra_args)
        .output()
        .unwrap()
}

#[test]
fn check_local_binds_rejects_an_unassigned_address_without_changing_portable_checks() {
    let remote = "[http]\nbind = \"192.0.2.240\"\n[[zone]]\nname = \"Living\"";
    let output = run_check(remote, &[]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not an address of this host"));
    let output = run_check(remote, &["--check-local-binds"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not an address of this host"));
    let output = run_check(
        "[http]\nbind = \"127.0.0.1\"\n[[zone]]\nname = \"Living\"",
        &["--check-local-binds"],
    );
    assert!(output.status.success());
}

#[test]
fn check_config_prints_warnings_on_stderr_and_keeps_stdout_clean() {
    let output = run_check(
        r#"
            [snapcast]
            codec = "f32lz4e"
            streaming_prot = 1704

            [spotify]
            name = "Old"

            [[zone]]
            name = "Living"
        "#,
        &[],
    );

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim().lines().last(), Some("Configuration is valid"));
    assert!(!stdout.contains("warning"), "{stdout}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("warning: Unknown configuration key `snapcast.streaming_prot`"));
    assert!(stderr.contains("built-in default key"), "{stderr}");
    // [spotify].name used to be reported as ignored; it names the Spotify device now.
    assert!(!stderr.contains("[spotify].name is ignored"), "{stderr}");
}

#[test]
fn check_config_is_silent_for_a_clean_file() {
    let output = run_check("[[zone]]\nname = \"Living\"\n", &[]);
    assert!(output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("warning:"));
}

#[test]
fn knx_device_flag_warns_when_it_replaces_the_configured_address() {
    let config = r#"
        [knx]
        role = "device"
        individual_address = "1.1.100"

        [[zone]]
        name = "Living"
    "#;

    let replaced = run_check(config, &["--knx-device"]);
    assert!(replaced.status.success());
    let stderr = String::from_utf8_lossy(&replaced.stderr);
    assert!(
        stderr.contains("replaces [knx].individual_address = 1.1.100")
            && stderr.contains("15.15.255"),
        "{stderr}"
    );

    let explicit_same = run_check(config, &["--knx-device", "--knx-address", "1.1.100"]);
    assert!(!String::from_utf8_lossy(&explicit_same.stderr).contains("replaces"));

    let explicit_other = run_check(config, &["--knx-device", "--knx-address", "1.1.200"]);
    assert!(String::from_utf8_lossy(&explicit_other.stderr).contains("with 1.1.200"));
}

#[test]
fn command_line_overrides_are_validated_like_file_values() {
    let output = run_check("[[zone]]\nname = \"Living\"\n", &["--sample-rate", "12345"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Unsupported sample rate: 12345"));

    let output = run_check(
        "[[zone]]\nname = \"Living\"\n",
        &["--streaming-port", "5555"],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("would listen on the same"));
}

#[test]
fn help_describes_codec_and_bind_as_the_code_behaves() {
    let output = Command::new(env!("CARGO_BIN_EXE_snapdog"))
        .arg("--help")
        .output()
        .unwrap();
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(help.contains("default: ::"), "{help}");
    assert!(!help.contains("default: 0.0.0.0"), "{help}");
    assert!(help.contains("Snapcast stream codec"), "{help}");
    assert!(help.contains("--check-config"));
    assert!(help.contains("--knx-sync-system-clock"));
}

#[test]
fn codec_override_gets_the_same_key_warnings_as_the_file() {
    let zone = "[[zone]]\nname = \"Living\"\n";

    // f32lz4e only on the command line: the default key is public.
    let output = run_check(zone, &["--codec", "f32lz4e"]);
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("built-in default key"), "{stderr}");

    // The file asks for f32lz4e without a key, the command line switches it off:
    // the warning about the file's codec no longer applies.
    let file = format!("[snapcast]\ncodec = \"f32lz4e\"\n{zone}");
    let stderr = String::from_utf8_lossy(&run_check(&file, &[]).stderr).into_owned();
    assert!(stderr.contains("built-in default key"), "{stderr}");
    let stderr =
        String::from_utf8_lossy(&run_check(&file, &["--codec", "pcm"]).stderr).into_owned();
    assert!(!stderr.contains("built-in default key"), "{stderr}");

    // A key in the file with a codec that does not encrypt, chosen on the command line.
    let keyed = format!("[snapcast]\ncodec = \"f32lz4e\"\nencryption_psk = \"s3cret\"\n{zone}");
    let stderr = String::from_utf8_lossy(&run_check(&keyed, &[]).stderr).into_owned();
    assert!(!stderr.contains("does not encrypt"), "{stderr}");
    let stderr =
        String::from_utf8_lossy(&run_check(&keyed, &["--codec", "flac"]).stderr).into_owned();
    assert!(stderr.contains("does not encrypt"), "{stderr}");
}

#[test]
fn check_config_notes_the_open_streaming_port_and_stops_when_it_is_bound() {
    let zone = "[[zone]]\nname = \"Living\"\n";

    let output = run_check(zone, &[]);
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("note: Snapcast streaming port 1704 listens on all interfaces"),
        "{stderr}"
    );
    assert!(stderr.contains("no authentication"), "{stderr}");

    let bound = format!("[snapcast]\nstreaming_bind = \"127.0.0.1\"\n{zone}");
    let output = run_check(&bound, &[]);
    assert!(output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("streaming port"));
}

#[test]
fn check_config_rejects_a_streaming_bind_that_is_not_an_address() {
    let output = run_check(
        "[snapcast]\nstreaming_bind = \"not-an-address\"\n[[zone]]\nname = \"Living\"\n",
        &[],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("streaming_bind"), "{stderr}");
}

#[test]
fn check_config_drops_the_float_codec_note_when_the_command_line_changes_the_codec() {
    let file =
        "[snapcast]\ncodec = \"f32lz4e\"\nencryption_psk = \"k\"\n[[zone]]\nname = \"Living\"\n";
    let stderr = String::from_utf8_lossy(&run_check(file, &[]).stderr).into_owned();
    assert!(stderr.contains("native 32-bit float"), "{stderr}");
    for codec in ["flac", "pcm"] {
        let stderr =
            String::from_utf8_lossy(&run_check(file, &["--codec", codec]).stderr).into_owned();
        assert!(!stderr.contains("native 32-bit float"), "{codec}: {stderr}");
    }
}

/// Run `--check-config` with `SNAPDOG_SNAPCAST_ENCRYPTION_PSK` set to `value`.
fn run_check_with_psk(config: &str, extra_args: &[&str], value: &str) -> std::process::Output {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("snapdog.toml");
    std::fs::write(&path, config).unwrap();
    Command::new(env!("CARGO_BIN_EXE_snapdog"))
        .args(["--config", path.to_str().unwrap(), "--check-config"])
        .args(extra_args)
        .env("SNAPDOG_SNAPCAST_ENCRYPTION_PSK", value)
        .output()
        .unwrap()
}

#[test]
fn an_empty_key_variable_does_not_downgrade_f32lz4e_to_the_public_key() {
    let zone = "[[zone]]\nname = \"Living\"\n";

    // A compose file with `${PSK:-}` whose secret did not arrive.
    let file = format!("[snapcast]\ncodec = \"f32lz4e\"\n{zone}");
    let output = run_check_with_psk(&file, &[], "");
    assert!(!output.status.success(), "must not start with an empty key");
    assert!(String::from_utf8_lossy(&output.stderr).contains("empty encryption key"));
    // The same through the command line.
    let output = run_check_with_psk(zone, &["--codec", "f32lz4e"], "");
    assert!(!output.status.success());

    // A key in the file wins over the empty variable, with a warning.
    let keyed = format!("[snapcast]\ncodec = \"f32lz4e\"\nencryption_psk = \"k\"\n{zone}");
    let output = run_check_with_psk(&keyed, &[], "");
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("SNAPDOG_SNAPCAST_ENCRYPTION_PSK is set but empty"),
        "{stderr}"
    );
    assert!(!stderr.contains("built-in default key"), "{stderr}");

    // Without encryption an empty variable is only reported.
    let output = run_check_with_psk(zone, &[], "");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("is set but empty"));
}

#[test]
fn check_config_reports_state_left_in_a_literal_tilde_directory() {
    let work = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    // What a pre-expansion version created under its working directory.
    std::fs::create_dir_all(work.path().join("~/state")).unwrap();
    let path = work.path().join("snapdog.toml");
    std::fs::write(
        &path,
        "[system]\nstate_dir = \"~/state\"\n[[zone]]\nname = \"Living\"\n",
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_snapdog"))
        .args(["--config", path.to_str().unwrap(), "--check-config"])
        .current_dir(work.path())
        .env("HOME", home.path())
        .output()
        .unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("[system].state_dir = \"~/state\" now means"),
        "{stderr}"
    );
    assert!(stderr.contains(home.path().to_str().unwrap()), "{stderr}");

    // Without the leftover directory there is nothing to report.
    std::fs::remove_dir_all(work.path().join("~")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_snapdog"))
        .args(["--config", path.to_str().unwrap(), "--check-config"])
        .current_dir(work.path())
        .env("HOME", home.path())
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&output.stderr).contains("now means"));
}

#[test]
fn check_config_warns_about_a_streaming_bind_that_no_interface_has() {
    let config = |bind: &str| {
        format!("[snapcast]\nstreaming_bind = \"{bind}\"\n[[zone]]\nname = \"Living\"\n")
    };
    // Documentation address (TEST-NET-1): valid, but not on this host. A warning, not an
    // error: the file may be checked on another machine than the one that runs it.
    let output = run_check(&config("192.0.2.1"), &[]);
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(
            "warning: [snapcast].streaming_bind = 192.0.2.1 is not an address of this host"
        ),
        "{stderr}"
    );

    let output = run_check(&config("127.0.0.1"), &[]);
    assert!(output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("is not an address of this host"));
}

#[test]
fn check_config_says_what_the_spotify_name_does() {
    let stderr = |toml: &str| String::from_utf8_lossy(&run_check(toml, &[]).stderr).into_owned();

    // One zone: the name is the device name, nothing to report.
    let one = stderr("[spotify]\nname = \"Home\"\n[[zone]]\nname = \"Living\"\n");
    assert!(!one.contains("[spotify].name"), "{one}");

    // Several zones: a prefix, and the resulting device names.
    let several = stderr(
        "[spotify]\nname = \"Home\"\n[[zone]]\nname = \"Living\"\n[[zone]]\nname = \"Kitchen\"\n",
    );
    assert!(
        several.contains("note: [spotify].name = \"Home\" is a prefix"),
        "{several}"
    );
    assert!(several.contains("Home Living, Home Kitchen"), "{several}");

    // Every zone has its own name: the setting does nothing.
    let none = stderr("[spotify]\nname = \"Home\"\n[[zone]]\nname = \"A\"\nspotify_name = \"X\"\n");
    assert!(
        none.contains("note: [spotify].name = \"Home\" has no effect"),
        "{none}"
    );
}

/// A wrong `[mqtt]` section does not stop the server (MQTT is switched off), but it
/// must not pass `--check-config`: the check exists to find exactly this.
#[test]
fn check_config_flags_an_invalid_mqtt_section_and_names_the_key() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("snapdog.toml");
    std::fs::write(
        &path,
        r#"
            [mqtt]
            broker = "192.168.1.10:1883"
            password = "hunter2-secret"

            [[zone]]
            name = "Living"
        "#,
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_snapdog"))
        .args(["--config", path.to_str().unwrap(), "--check-config"])
        .env_remove("SNAPDOG_MQTT_USERNAME")
        .env_remove("SNAPDOG_MQTT_PASSWORD")
        .output()
        .unwrap();

    assert!(
        !output.status.success(),
        "an invalid [mqtt] must be flagged"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("[mqtt]") && stderr.contains("username"),
        "{stderr}"
    );
    assert!(stderr.contains("without MQTT"), "{stderr}");
    assert!(
        !stderr.contains("hunter2"),
        "the password must not appear: {stderr}"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Configuration is valid"));
}

#[test]
fn check_config_accepts_a_valid_mqtt_section() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("snapdog.toml");
    std::fs::write(
        &path,
        r#"
            [mqtt]
            broker = "192.168.1.10:1883"
            username = "snapdog"
            password = "pw"

            [[zone]]
            name = "Living"
        "#,
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_snapdog"))
        .args(["--config", path.to_str().unwrap(), "--check-config"])
        .env_remove("SNAPDOG_MQTT_USERNAME")
        .env_remove("SNAPDOG_MQTT_PASSWORD")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A value of the wrong type in `[mqtt]` is reported like any other wrong `[mqtt]`
/// setting: an error and a non-zero exit from `--check-config` that names the key,
/// not a TOML parse error that also would stop the server.
#[test]
fn check_config_flags_a_wrong_type_in_mqtt_and_names_the_key() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("snapdog.toml");
    std::fs::write(
        &path,
        "[mqtt]\nbroker = \"b:1883\"\n[mqtt.homeassistant]\ndiscovery = \"yes\"\n\n[[zone]]\nname = \"Living\"\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_snapdog"))
        .args(["--config", path.to_str().unwrap(), "--check-config"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Invalid [mqtt] section"), "{stderr}");
    assert!(
        stderr.contains("`discovery`") && stderr.contains("boolean"),
        "{stderr}"
    );
    assert!(stderr.contains("without MQTT"), "{stderr}");
}

#[test]
fn an_unknown_codec_or_log_level_is_rejected_with_the_valid_names() {
    let zone = "[[zone]]\nname = \"Living\"\n";
    let output = run_check(zone, &["--codec", "mp3"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    for name in ["pcm", "flac", "f32lz4", "f32lz4e"] {
        assert!(stderr.contains(name), "{stderr}");
    }
    let output = run_check(zone, &["--log-level", "loud"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    for name in ["trace", "debug", "info", "warn", "error"] {
        assert!(stderr.contains(name), "{stderr}");
    }
    assert!(
        run_check(zone, &["--codec", "f32lz4", "--log-level", "debug"])
            .status
            .success()
    );
}
