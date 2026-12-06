// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 Fabian Schmieder

//! Build a `FileConfig` from ETS-programmed parameters (RFC KEA-0004).
//!
//! When snapdog runs as a KNX device that ETS has programmed, the downloaded
//! parameter memory is parsed into an [`EtsParams`]. This module maps those
//! parameters onto a base `FileConfig` — the TOML config or defaults — so the
//! normal [`config::load_raw_no_validate`](crate::config::load_raw_no_validate)
//! pipeline resolves them into an `AppConfig`. ETS-provided values override the
//! base; empty/inactive ETS fields fall back to it.

use std::str::FromStr as _;

use knx_rs_core::address::IndividualAddress;

use super::device::{EtsParams, ets_memory_path, load_persisted_ets_params};
use super::group_objects::mem::MAX_RADIOS;
use super::group_objects::{MAX_CLIENTS, MAX_ZONES};
use crate::config::{
    AudioCodec, FileConfig, LogLevel, MqttConfig, PresenceConfig, PresenceSource, RawClientConfig,
    RawClientKnxConfig, RawRadioConfig, RawZoneConfig, RawZoneKnxConfig, SecretString,
    SourceConflict, SubsonicCacheConfig, SubsonicConfig, SubsonicFormat, normalize_base_topic,
};

/// Icon for ETS-derived zones/clients (ETS programs no icon).
const ETS_ICON: &str = "🎵";
/// Default KNX individual address when none is given (15.15.255).
const DEFAULT_IA: &str = crate::config::DEFAULT_KNX_DEVICE_ADDRESS;

/// Build the effective `FileConfig` for KNX **device mode**, with an optional TOML bootstrap.
///
/// If the device has been programmed by ETS (persisted memory exists and reports
/// configured), its parameters provide the config; otherwise built-in defaults
/// or the bootstrap is used. `addr` is the configured individual address. This is the boot-time
/// half of RFC KEA-0004 — the returned `FileConfig` is resolved by the normal
/// `config::load_raw_no_validate` pipeline.
///
/// # Errors
///
/// Returns an error if the individual address or persisted ETS state is invalid or inaccessible.
pub fn ets_device_config(base: FileConfig, addr: Option<&str>) -> anyhow::Result<FileConfig> {
    ets_device_config_with_source(base, addr).map(|(config, _, _)| config)
}

/// Also report whether a complete ETS configuration replaced the bootstrap settings.
///
/// # Errors
///
/// Returns an error if the individual address or persisted ETS state is invalid or inaccessible.
pub fn ets_device_config_with_source(
    base: FileConfig,
    addr: Option<&str>,
) -> anyhow::Result<(FileConfig, bool, bool)> {
    if base
        .knx
        .as_ref()
        .is_some_and(|k| k.persist_ets_config == Some(false))
    {
        return Ok((base, false, false));
    }
    let ia = IndividualAddress::from_str(addr.unwrap_or(DEFAULT_IA))
        .map_err(|e| anyhow::anyhow!("Invalid KNX individual address: {e}"))?;
    let path = ets_memory_path(&base.system.state_dir)?;
    let Some(ets) = load_persisted_ets_params(ia, &path)? else {
        return Ok((base, false, false));
    };
    let mqtt_password_ignored = !ets.mqtt_broker.trim().is_empty()
        && !ets.mqtt_pass.trim().is_empty()
        && ets.mqtt_username.trim().is_empty()
        && !ets.mqtt_username_supported
        && std::env::var_os("SNAPDOG_MQTT_USERNAME").is_none_or(|v| v.is_empty());
    // Keep host-level bootstrap and HTTP security settings, but never mix the
    // application's zones, clients, sources or audio settings from TOML with ETS.
    let bootstrap = FileConfig {
        name: base.name,
        system: base.system,
        network: base.network,
        http: base.http,
        knx: base.knx,
        ..FileConfig::default()
    };
    let cfg = ets_params_to_file_config(&ets, bootstrap);
    tracing::info!(
        zones = cfg.zone.len(),
        clients = cfg.client.len(),
        radios = cfg.radio.len(),
        "Applied ETS-programmed parameters as configuration"
    );
    Ok((cfg, true, mqtt_password_ignored))
}

/// Map the raw ETS `log_level` byte to a [`LogLevel`]. Must match the xtask
/// `LogLevel` enum ordering exactly (Error=0, Warn=1, Info=2, Debug=3, Trace=4);
/// an inversion here silently flips the runtime verbosity.
const fn log_level_from_u8(b: u8) -> LogLevel {
    match b {
        0 => LogLevel::Error,
        1 => LogLevel::Warn,
        3 => LogLevel::Debug,
        4 => LogLevel::Trace,
        _ => LogLevel::Info,
    }
}

/// A trimmed ETS string, or `fallback()` when it is empty.
fn or_else(s: &str, fallback: impl FnOnce() -> String) -> String {
    let t = s.trim();
    if t.is_empty() {
        fallback()
    } else {
        t.to_string()
    }
}

/// `Some(trimmed)` for a non-empty ETS string, else `None`.
fn opt(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

/// Resolve a client's default zone to a zone **name** that exists in the ETS
/// zone set (falling back to the first active zone), since
/// `RawClientConfig.zone` is a name the convention layer looks up.
///
/// The ETS parameter is 1-based, as in the product database ("Zone 1" is the
/// value 1, which is also the default). A value of 0, a value above the zone
/// count and a value naming an inactive zone all fall back.
fn client_zone_name(ets: &EtsParams, client: usize) -> String {
    let byte = ets.client_default_zone[client] as usize;
    if let Some(idx) = byte.checked_sub(1)
        && idx < MAX_ZONES
        && ets.zone_active[idx]
    {
        return or_else(&ets.zone_names[idx], || format!("Zone {}", idx + 1));
    }
    (0..MAX_ZONES).find(|&z| ets.zone_active[z]).map_or_else(
        || "Zone 1".to_string(),
        |z| or_else(&ets.zone_names[z], || format!("Zone {}", z + 1)),
    )
}

/// The presence source of zone `zone` (0-based). ETS stores 0 for none or the number of a radio
/// slot (1 to `MAX_RADIOS`); the radio list only holds the active slots, so the slot is mapped to
/// its position among them. A slot beyond `MAX_RADIOS` or an inactive one is ignored with a
/// warning instead of pointing at another station or failing the start.
fn presence_source(ets: &EtsParams, zone: usize) -> Option<PresenceSource> {
    let slot = usize::from(ets.zone_presence_source[zone]);
    if slot == 0 {
        return None;
    }
    let position = (slot <= MAX_RADIOS && ets.radio_active[slot - 1])
        .then(|| ets.radio_active[..slot - 1].iter().filter(|a| **a).count());
    if position.is_none() {
        tracing::warn!(
            zone = zone + 1,
            source = slot,
            max = MAX_RADIOS,
            "ETS presence source names no active radio, presence starts nothing by default"
        );
    }
    position.map(PresenceSource::Radio)
}

/// The `[mqtt]` section for the ETS-programmed broker.
///
/// ETS v15 provides a username; TLS files still come from the
/// `SNAPDOG_MQTT_CA_FILE`, `_CLIENT_CERT` and `_CLIENT_KEY` environment variables.
/// A TLS broker is selected by the scheme in the ETS broker
/// field (`mqtts://host:8883` fits its 40 bytes for host names up to 27 characters).
///
/// The legacy v14 product has no username. Preserve its previous behaviour unless
/// a username is provided by the environment; the configuration loader otherwise
/// rejects a password without a username. Environment overrides still win.
fn ets_mqtt_config(ets: &EtsParams, username_in_env: bool) -> MqttConfig {
    let base_topic = normalize_base_topic(&or_else(&ets.mqtt_topic, || "snapdog".to_string()));
    let mut password = ets.mqtt_pass.trim().to_string();
    let username = ets.mqtt_username.trim().to_string();
    if !password.is_empty()
        && username.is_empty()
        && !username_in_env
        && !ets.mqtt_username_supported
    {
        password.clear();
    }
    MqttConfig {
        broker: ets.mqtt_broker.trim().to_string(),
        username,
        password: SecretString::new(password),
        base_topic,
        ..MqttConfig::default()
    }
}

/// Merge ETS-programmed parameters onto `base`.
#[allow(clippy::too_many_lines)]
fn ets_params_to_file_config(ets: &EtsParams, mut base: FileConfig) -> FileConfig {
    base.system.log_level = log_level_from_u8(ets.log_level);
    if ets.http_port != 0 {
        base.http.port = ets.http_port;
    }
    // Global audio format (server-wide Snapcast output). Zero means "not parsed" — leave the
    // base value; a programmed device always yields a valid rate/depth.
    if ets.sample_rate != 0 {
        base.audio.sample_rate = ets.sample_rate;
    }
    if ets.bit_depth != 0 {
        base.audio.bit_depth = ets.bit_depth;
    }
    base.snapcast.codec = match ets.codec {
        0 => AudioCodec::Pcm,
        2 => AudioCodec::F32lz4,
        3 => AudioCodec::F32lz4e,
        _ => AudioCodec::Flac,
    };
    base.audio.source_conflict = if ets.source_conflict == 1 {
        SourceConflict::ReceiverWins
    } else {
        SourceConflict::LastWins
    };
    // Heartbeat of the cyclic "Server Online" object. A table the caller creates for device
    // mode keeps it; zero means the memory carried none.
    if ets.heartbeat_minutes != 0 {
        base.knx.get_or_insert_default().heartbeat_minutes = ets.heartbeat_minutes;
    }
    base.audio.zone_switch_fade_ms = ets.zone_switch_fade.min(1000);
    base.audio.source_switch_fade_ms = ets.source_switch_fade.min(1000);
    // Secrets (plaintext in ETS memory by product decision). Applied only when set.
    if !ets.psk.trim().is_empty() {
        base.snapcast.encryption_psk = Some(SecretString::new(ets.psk.trim().to_string()));
    }
    // A key of blanks is no key: it is dropped, not used as the empty string.
    let api_keys: Vec<SecretString> = ets
        .api_keys
        .iter()
        .map(|k| k.trim())
        .filter(|k| !k.is_empty())
        .map(|k| SecretString::new(k.to_string()))
        .collect();
    if !api_keys.is_empty() {
        base.http.api_keys = api_keys;
    }
    if !ets.airplay_pass.trim().is_empty() {
        base.airplay.password = Some(ets.airplay_pass.trim().into());
    }

    if !ets.subsonic_url.trim().is_empty() {
        base.subsonic = Some(SubsonicConfig {
            url: ets.subsonic_url.trim().to_string(),
            username: ets.subsonic_user.clone(),
            password: SecretString::new(ets.subsonic_pass.clone()),
            format: SubsonicFormat::default(),
            tls_skip_verify: false,
            cache: SubsonicCacheConfig::default(),
            refresh_secs: 60,
            playlist_write: false,
        });
    }

    if !ets.mqtt_broker.trim().is_empty() {
        let username_in_env =
            std::env::var_os("SNAPDOG_MQTT_USERNAME").is_some_and(|v| !v.is_empty());
        base.mqtt = Some(ets_mqtt_config(ets, username_in_env));
    }

    let zones: Vec<RawZoneConfig> = (0..MAX_ZONES)
        .filter(|&i| ets.zone_active[i])
        .map(|i| RawZoneConfig {
            name: or_else(&ets.zone_names[i], || format!("Zone {}", i + 1)),
            icon: ETS_ICON.to_string(),
            sink: None,
            airplay_name: opt(&ets.zone_airplay_names[i]),
            spotify_name: opt(&ets.zone_spotify_names[i]),
            knx: RawZoneKnxConfig::default(),
            group_volume_mode: None,
            // 0 is an unprogrammed byte, the zone then keeps the default interval.
            seek_interval_secs: Some(ets.zone_seek_interval[i]).filter(|&s| s > 0),
            presence: ets.zone_presence_enabled[i].then(|| PresenceConfig {
                auto_off_delay: ets.zone_presence_timeout[i],
                default_source: presence_source(ets, i),
                schedule: Vec::new(),
            }),
            // 0 is "Last value" (also the 0 % of the older plain percent parameter).
            default_volume: (ets.zone_default_volume[i] > 0)
                .then(|| i32::from(ets.zone_default_volume[i].min(100))),
            max_volume: i32::from(ets.zone_max_volume[i]),
            airplay: ets.zone_airplay[i],
            spotify: ets.zone_spotify[i],
        })
        .collect();
    if !zones.is_empty() {
        base.zone = zones;
    }

    let clients: Vec<RawClientConfig> = (0..MAX_CLIENTS)
        .filter(|&i| ets.client_active[i])
        .map(|i| RawClientConfig {
            name: or_else(&ets.client_names[i], || format!("Client {}", i + 1)),
            mac: ets.client_macs[i].clone(),
            zone: client_zone_name(ets, i),
            icon: or_else(&ets.client_icons[i], || ETS_ICON.to_string()),
            max_volume: i32::from(ets.client_max_volume[i]),
            default_volume: i32::from(ets.client_default_volume[i]),
            default_latency: i32::from(ets.client_default_latency[i]),
            knx: RawClientKnxConfig::default(),
        })
        .collect();
    if !clients.is_empty() {
        base.client = clients;
    }

    let radios: Vec<RawRadioConfig> = (0..MAX_RADIOS)
        .filter(|&i| ets.radio_active[i])
        .map(|i| RawRadioConfig {
            name: or_else(&ets.radio_names[i], || format!("Radio {}", i + 1)),
            url: ets.radio_urls[i].trim().to_string(),
            cover: opt(&ets.radio_covers[i]),
        })
        .collect();
    if !radios.is_empty() {
        base.radio = radios;
    }

    base
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use super::*;

    /// #509: the four ETS zone parameters reach the zone configuration.
    #[test]
    fn zone_volume_and_receiver_parameters_reach_the_zone() {
        let mut ets = EtsParams::default();
        ets.zone_active[0] = true;
        ets.zone_names[0] = "Kitchen".into();
        ets.zone_default_volume[0] = 30;
        ets.zone_max_volume[0] = 70;
        ets.zone_airplay[0] = false;
        ets.zone_spotify[0] = true;
        let cfg = ets_params_to_file_config(&ets, FileConfig::default());
        let app = crate::config::load_raw_no_validate(cfg).expect("ETS config resolves");
        let zone = &app.zones[0];
        assert_eq!((zone.default_volume, zone.max_volume), (Some(30), 70));
        assert!(!zone.airplay && zone.spotify);

        // 0 is "Last value": no start volume, the restored volume stays.
        ets.zone_default_volume[0] = 0;
        let cfg = ets_params_to_file_config(&ets, FileConfig::default());
        let app = crate::config::load_raw_no_validate(cfg).expect("ETS config resolves");
        assert_eq!(app.zones[0].default_volume, None);
    }

    #[test]
    fn log_level_byte_map_matches_xtask_enum() {
        // xtask LogLevel enum: Error=0, Warn=1, Info=2, Debug=3, Trace=4.
        assert_eq!(log_level_from_u8(0), LogLevel::Error);
        assert_eq!(log_level_from_u8(1), LogLevel::Warn);
        assert_eq!(log_level_from_u8(2), LogLevel::Info);
        assert_eq!(log_level_from_u8(3), LogLevel::Debug);
        assert_eq!(log_level_from_u8(4), LogLevel::Trace);
        assert_eq!(log_level_from_u8(99), LogLevel::Info); // default
    }

    #[test]
    fn a_presence_source_maps_to_its_active_radio_and_an_invalid_one_is_ignored() {
        let mut ets = EtsParams::default();
        ets.radio_active[1] = true; // slot 2
        ets.radio_active[4] = true; // slot 5
        let source = |ets: &mut EtsParams, slot: u8| {
            ets.zone_presence_source[0] = slot;
            presence_source(ets, 0)
        };
        assert_eq!(source(&mut ets, 0), None);
        // Slot 5 is the second active radio, so index 1 of the radio list.
        assert_eq!(source(&mut ets, 5), Some(PresenceSource::Radio(1)));
        assert_eq!(source(&mut ets, 2), Some(PresenceSource::Radio(0)));
        // An inactive slot and one beyond MAX_RADIOS start nothing.
        assert_eq!(source(&mut ets, 3), None);
        let beyond = u8::try_from(MAX_RADIOS + 1).unwrap();
        assert_eq!(source(&mut ets, beyond), None);
        assert_eq!(source(&mut ets, u8::MAX), None);
    }

    #[test]
    fn maps_active_zones_clients_radios_and_scalars() {
        let mut ets = EtsParams::default();
        ets.zone_active[0] = true;
        ets.zone_names[0] = "Kitchen".into();
        ets.zone_active[2] = true;
        ets.zone_names[2] = "Bath".into();
        ets.client_active[0] = true;
        ets.client_names[0] = "Speaker".into();
        ets.client_macs[0] = "aa:bb:cc:dd:ee:ff".into();
        ets.client_default_zone[0] = 3; // 1-based: zone 3 → "Bath"
        ets.client_max_volume[0] = 80;
        ets.http_port = 8080;
        ets.log_level = 3; // Debug (Error=0, Warn=1, Info=2, Debug=3, Trace=4)
        ets.subsonic_url = "https://music.example.com".into();
        ets.mqtt_broker = "mqtt.local:1883".into();
        ets.mqtt_topic = "home/audio".into();
        ets.radio_active[0] = true;
        ets.radio_names[0] = "SomaFM".into();
        ets.radio_urls[0] = "http://ice.somafm.com/groove".into();

        let cfg = ets_params_to_file_config(&ets, FileConfig::default());

        assert_eq!(cfg.zone.len(), 2);
        assert_eq!(cfg.zone[0].name, "Kitchen");
        assert_eq!(cfg.zone[1].name, "Bath");
        assert_eq!(cfg.client.len(), 1);
        assert_eq!(cfg.client[0].name, "Speaker");
        assert_eq!(cfg.client[0].zone, "Bath", "index 2 resolves to Bath");
        assert_eq!(cfg.client[0].max_volume, 80);
        assert_eq!(cfg.http.port, 8080);
        assert!(matches!(cfg.system.log_level, LogLevel::Debug));
        assert!(cfg.subsonic.is_some());
        let mqtt = cfg.mqtt.expect("mqtt");
        assert_eq!(mqtt.broker, "mqtt.local:1883");
        assert_eq!(mqtt.base_topic, "home/audio/", "trailing slash appended");
        assert_eq!(cfg.radio.len(), 1);
        assert_eq!(cfg.radio[0].name, "SomaFM");
    }

    #[test]
    fn ets_mqtt_defaults_and_topic_normalisation() {
        let mut ets = EtsParams::default();
        ets.mqtt_broker = " mqtt.local:1883 ".into();
        let m = ets_mqtt_config(&ets, false);
        assert_eq!(m.broker, "mqtt.local:1883");
        assert_eq!(m.base_topic, "snapdog/", "ETS default topic");
        assert_eq!(m.client_id, "snapdog");
        assert!(m.username.is_empty() && m.password.is_empty());
        ets.mqtt_topic = "home/audio/".into();
        assert_eq!(ets_mqtt_config(&ets, false).base_topic, "home/audio/");
    }

    #[test]
    fn ets_password_is_dropped_without_a_username_and_kept_with_one() {
        let mut ets = EtsParams::default();
        ets.mqtt_broker = "mqtt.local:1883".into();
        ets.mqtt_pass = " s3cret ".into();
        // As it has always been: the password is not used, and MQTT still starts.
        let m = ets_mqtt_config(&ets, false);
        assert!(m.password.is_empty());
        let mut m = m;
        m.resolve().unwrap();
        // With SNAPDOG_MQTT_USERNAME the password is used.
        let m = ets_mqtt_config(&ets, true);
        assert_eq!(m.password.as_str(), "s3cret");
        ets.mqtt_username_supported = true;
        let mut m = ets_mqtt_config(&ets, false);
        assert_eq!(m.password.as_str(), "s3cret");
        assert!(m.resolve().unwrap_err().to_string().contains("username"));
        ets.mqtt_username = "installer".into();
        let mut m = ets_mqtt_config(&ets, false);
        assert_eq!(m.username, "installer");
        assert_eq!(m.password.as_str(), "s3cret");
        m.resolve().unwrap();
    }

    #[test]
    fn ets_broker_field_takes_a_tls_url_within_its_40_bytes() {
        use crate::knx::group_objects::mem::GLOBAL_MQTT_BROKER_SIZE;
        assert_eq!(GLOBAL_MQTT_BROKER_SIZE, 40);
        for broker in [
            "mqtts://homeassistant.local:8883",
            "mqtts://mqtt.example.org",
            "ssl://broker.lan.example.org:8883",
        ] {
            assert!(broker.len() <= GLOBAL_MQTT_BROKER_SIZE, "{broker}");
            let mut ets = EtsParams::default();
            ets.mqtt_broker = broker.into();
            let mut m = ets_mqtt_config(&ets, false);
            m.resolve().unwrap();
            assert!(m.endpoint().unwrap().tls, "{broker}");
        }
    }

    #[test]
    fn empty_ets_falls_back_to_base() {
        let ets = EtsParams::default(); // nothing active
        let mut base = FileConfig::default();
        base.name = "Base".into();
        let cfg = ets_params_to_file_config(&ets, base);
        assert!(cfg.zone.is_empty());
        assert!(cfg.client.is_empty());
        assert!(cfg.subsonic.is_none());
        assert_eq!(cfg.name, "Base", "base fields preserved");
    }

    #[test]
    fn heartbeat_interval_comes_from_ets() {
        let mut ets = EtsParams::default();
        ets.heartbeat_minutes = 30;
        let cfg = ets_params_to_file_config(&ets, FileConfig::default());
        assert_eq!(cfg.knx.expect("knx table").heartbeat_minutes, 30);

        // Without a value the base stays as it is.
        let cfg = ets_params_to_file_config(&EtsParams::default(), FileConfig::default());
        assert!(cfg.knx.is_none());
    }

    #[test]
    fn out_of_range_client_zone_falls_back_to_first_active_zone() {
        let mut ets = EtsParams::default();
        ets.zone_active[3] = true;
        ets.zone_names[3] = "Only".into();
        ets.client_active[0] = true;
        ets.client_names[0] = "C".into();
        ets.client_macs[0] = "aa:bb:cc:dd:ee:ff".into();
        ets.client_default_zone[0] = 9; // inactive → fall back to zone 4 "Only"
        let cfg = ets_params_to_file_config(&ets, FileConfig::default());
        assert_eq!(cfg.client[0].zone, "Only");
    }

    #[test]
    fn client_default_zone_is_one_based() {
        let mut ets = EtsParams::default();
        for z in [0, 1, 15] {
            ets.zone_active[z] = true;
            ets.zone_names[z] = format!("Z{}", z + 1);
        }
        ets.client_active[0] = true;
        ets.client_names[0] = "C".into();
        ets.client_macs[0] = "aa:bb:cc:dd:ee:ff".into();
        for (byte, expected) in [
            (1, "Z1"),
            (2, "Z2"),
            (16, "Z16"),
            (0, "Z1"),
            (3, "Z1"),
            (17, "Z1"),
        ] {
            ets.client_default_zone[0] = byte;
            let cfg = ets_params_to_file_config(&ets, FileConfig::default());
            assert_eq!(cfg.client[0].zone, expected, "byte {byte}");
        }
    }

    #[test]
    fn ets_default_byte_selects_the_first_of_two_zones() {
        let mut ets = EtsParams::default();
        for z in [0, 1] {
            ets.zone_active[z] = true;
            ets.zone_names[z] = format!("Z{}", z + 1);
        }
        ets.client_active[0] = true;
        ets.client_names[0] = "C".into();
        ets.client_macs[0] = "aa:bb:cc:dd:ee:ff".into();
        ets.client_default_zone[0] = 1; // the ETS default for "Zone 1"
        let cfg = ets_params_to_file_config(&ets, FileConfig::default());
        assert_eq!(cfg.client[0].zone, "Z1");
    }

    #[test]
    fn derived_config_resolves_through_the_load_pipeline() {
        // The ETS-derived FileConfig must pass the real resolution pipeline
        // (convention + skip-validate), including client→zone name resolution.
        let mut ets = EtsParams::default();
        ets.zone_active[0] = true;
        ets.zone_names[0] = "Living".into();
        ets.client_active[0] = true;
        ets.client_names[0] = "Sofa".into();
        ets.client_macs[0] = "aa:bb:cc:dd:ee:ff".into();
        ets.client_default_zone[0] = 1;

        let cfg = ets_params_to_file_config(&ets, FileConfig::default());
        let app = crate::config::load_raw_no_validate(cfg).expect("ETS config resolves");
        assert_eq!(app.zones.len(), 1);
        assert_eq!(app.clients.len(), 1);
        assert_eq!(app.clients[0].zone_index, 1, "client bound to zone 1");
    }

    /// The ETS path resolves Spotify names through the same pipeline as a file: an explicit
    /// ETS spotify name wins, `[spotify].name` of the base configuration names the rest, and
    /// without it (device mode with nothing but ETS) the device is named like the zone.
    #[test]
    fn ets_zones_follow_the_spotify_name_rules() {
        let mut ets = EtsParams::default();
        for (i, name) in ["Living", "Kitchen"].iter().enumerate() {
            ets.zone_active[i] = true;
            ets.zone_names[i] = (*name).into();
        }
        ets.zone_spotify_names[0] = "Sofa".into();
        let spotify_names = |ets: &EtsParams, base: FileConfig| -> Vec<String> {
            let cfg = ets_params_to_file_config(ets, base);
            crate::config::load_raw_no_validate(cfg)
                .expect("ETS config resolves")
                .zones
                .iter()
                .map(|z| z.spotify_name.clone())
                .collect()
        };

        let base: FileConfig = toml::from_str("[spotify]\nname = \"Home\"\n").unwrap();
        assert_eq!(spotify_names(&ets, base), ["Sofa", "Home Kitchen"]);

        // Device mode: no [spotify] section, nothing from ETS but the zone parameters.
        assert_eq!(
            spotify_names(&ets, FileConfig::default()),
            ["Sofa", "Kitchen"]
        );

        // A single ETS zone takes the name exactly.
        ets.zone_active[1] = false;
        ets.zone_spotify_names[0] = String::new();
        let base: FileConfig = toml::from_str("[spotify]\nname = \"Home\"\n").unwrap();
        assert_eq!(spotify_names(&ets, base), ["Home"]);
    }

    /// ETS stores the seek interval per zone in seconds; an unprogrammed byte (0) leaves the
    /// default of 10 seconds.
    #[test]
    fn ets_zones_carry_their_seek_interval() {
        let mut ets = EtsParams::default();
        for (i, secs) in [30_u8, 0, 60].into_iter().enumerate() {
            ets.zone_active[i] = true;
            ets.zone_names[i] = format!("Zone {}", i + 1);
            ets.zone_seek_interval[i] = secs;
        }
        let cfg = ets_params_to_file_config(&ets, FileConfig::default());
        let seconds: Vec<u8> = crate::config::load_raw_no_validate(cfg)
            .expect("ETS config resolves")
            .zones
            .iter()
            .map(|z| z.seek_interval_secs)
            .collect();
        assert_eq!(seconds, [30, 10, 60]);
    }
}
