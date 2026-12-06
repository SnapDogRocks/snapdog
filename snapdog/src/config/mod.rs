// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 Fabian Schmieder

//! Configuration loading and validation.
//!
//! Single TOML file → all derived config (KNX addresses, sink paths, snapserver.conf).
//! Convention over configuration: sensible defaults, auto-generated where possible.

mod convention;
pub mod interfaces;
mod mqtt;
mod notices;
mod types;

pub use mqtt::*;
pub use types::*;

use std::path::Path;

use anyhow::{Context, Result};

/// Load, validate, and resolve configuration from a TOML file.
///
/// A file that is not valid TOML fails with "Failed to parse <path>". A valid file
/// with a bad value (sample rate, duplicate zone, ...) fails with that message alone,
/// as it always did.
///
/// # Errors
///
/// Returns an error if the file cannot be read or contains invalid TOML/config.
pub fn load(path: &Path) -> Result<AppConfig> {
    let content = std::fs::read_to_string(path) /* blocking OK: called once at startup */
        .with_context(|| format!("Failed to read {}", path.display()))?;
    let (raw, unknown, mqtt_problem) =
        parse(&content).with_context(|| format!("Failed to parse {}", path.display()))?;
    resolve(raw, unknown, mqtt_problem)
}

/// Like [`load`], but takes the TOML text. Keys that no config struct knows
/// (typos, removed keys) are accepted, so existing files keep loading, but are
/// reported through [`AppConfig::notices`].
///
/// # Errors
///
/// Returns an error if the text is not valid TOML or the configuration is invalid.
pub fn load_str(content: &str) -> Result<AppConfig> {
    let (raw, unknown, mqtt_problem) = parse(content)?;
    resolve(raw, unknown, mqtt_problem)
}

/// Parse TOML text into the raw file structure, the paths of keys it ignored and,
/// when the `[mqtt]` section is what does not parse, a description of that problem.
///
/// A value of the wrong type inside `[mqtt]` (`broker = 5`, `discovery = "yes"`)
/// does not stop the start-up: like any other wrong `[mqtt]` setting it switches MQTT
/// off, and the problem is returned for the log and for `--check-config`. Anything
/// else that does not parse is an error, with the position TOML reports.
fn parse(content: &str) -> Result<(FileConfig, Vec<String>, Option<String>)> {
    // Names that an earlier, failed read left behind do not belong to this one.
    let _ = interfaces::take_origins();
    let mut unknown = Vec::new();
    let original = match toml::Deserializer::parse(content)
        .and_then(|de| deserialize_collecting(de, &mut unknown))
    {
        Ok(raw) => return Ok((raw, unknown, None)),
        Err(e) => e,
    };
    // Is the [mqtt] section what is wrong? Take it out and try again.
    if let Ok(mut table) = toml::from_str::<toml::Table>(content)
        && let Some(section) = table.remove("mqtt")
        && let Err(problem) = section.try_into::<MqttConfig>()
    {
        unknown.clear();
        if let Ok(raw) = deserialize_collecting(table, &mut unknown) {
            let place = original
                .span()
                .map_or_default(|span| key_and_line(content, span.start));
            let problem = format!("[mqtt]{place} {}", without_values(problem.message()));
            return Ok((raw, unknown, Some(problem)));
        }
    }
    Err(original.into())
}

/// Deserialize the file structure and collect the paths of the keys it ignored.
fn deserialize_collecting<'de, D>(
    de: D,
    unknown: &mut Vec<String>,
) -> std::result::Result<FileConfig, toml::de::Error>
where
    D: serde::Deserializer<'de, Error = toml::de::Error>,
{
    serde_ignored::deserialize(de, |path| unknown.push(path.to_string()))
}

fn resolve(
    raw: FileConfig,
    unknown: Vec<String>,
    mqtt_problem: Option<String>,
) -> Result<AppConfig> {
    let mut config = load_raw(raw)?;
    finish(&mut config, unknown, mqtt_problem);
    Ok(config)
}

/// Record what parsing found besides the configuration: the `[mqtt]` problem and the keys
/// no struct knows.
fn finish(config: &mut AppConfig, unknown: Vec<String>, mqtt_problem: Option<String>) {
    if mqtt_problem.is_some() {
        config.mqtt_problem = mqtt_problem;
    }
    for key in unknown {
        config.warn(format!(
            "Unknown configuration key `{}` is ignored. Check the spelling against snapdog.example.toml.",
            display_key_path(&key)
        ));
    }
}

pub use crate::net::listener::address_is_not_local;

/// Unknown-key list for a TOML text, in the form used in log messages.
/// Mainly for tests that need to assert a file contains no stale keys.
///
/// # Errors
///
/// Returns an error if the text cannot be parsed into the config structure.
pub fn unknown_keys(content: &str) -> Result<Vec<String>> {
    let (_, unknown, _) = parse(content)?;
    Ok(unknown.iter().map(|k| display_key_path(k)).collect())
}

/// Like [`unknown_keys`] for a fragment of a file.
///
/// Required keys may be missing, so a failure to build the full structure is not an
/// error. Only the keys seen before it count. Tests use this to check snippets of the example.
///
/// # Errors
///
/// Returns an error if the text is not valid TOML.
pub fn unknown_keys_in_fragment(content: &str) -> Result<Vec<String>> {
    let mut unknown = Vec::new();
    let _: std::result::Result<FileConfig, _> =
        serde_ignored::deserialize(toml::Deserializer::parse(content)?, |path| {
            unknown.push(display_key_path(&path.to_string()));
        });
    Ok(unknown)
}

/// Make a `serde_ignored` path readable: `zone.0.knx.foo` becomes `zone[0].knx.foo`
/// and the `?` that marks an `Option` is dropped (`spotify.?.name` becomes `spotify.name`).
#[must_use]
pub fn display_key_path(path: &str) -> String {
    let mut out = String::new();
    for segment in path.split('.').filter(|s| !s.is_empty() && *s != "?") {
        if segment.bytes().all(|b| b.is_ascii_digit()) {
            out.push('[');
            out.push_str(segment);
            out.push(']');
        } else {
            if !out.is_empty() {
                out.push('.');
            }
            out.push_str(segment);
        }
    }
    out
}

/// Expand a leading `~` or `~/` to the user's home directory. Other forms
/// (`~user`, a `~` elsewhere) and a missing home directory leave the text unchanged.
#[must_use]
pub fn expand_tilde(path: &str) -> String {
    let home = || {
        std::env::var("HOME")
            .ok()
            .or_else(|| std::env::var("USERPROFILE").ok())
            .filter(|h| !h.is_empty())
    };
    if path == "~" {
        return home().unwrap_or_else(|| path.to_string());
    }
    match (path.strip_prefix("~/"), home()) {
        (Some(rest), Some(home)) => format!("{}/{rest}", home.trim_end_matches('/')),
        _ => path.to_string(),
    }
}

/// Apply `~` expansion to every path-valued key a user writes by hand.
///
/// Before the expansion existed a leading `~` was taken literally, as a directory named
/// `~` under the working directory, so state and files written there are no longer read.
/// For every key whose value changes and whose old literal path (`exists`) is still there,
/// a notice says so and where the setting points now.
fn expand_paths(raw: &mut FileConfig, exists: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut notices = Vec::new();
    let mut expand = |key: &str, value: &str| -> String {
        let expanded = expand_tilde(value);
        if expanded != value && exists(value) {
            notices.push(format!(
                "[{key} = {value:?} now means {expanded}. A path named {value:?} relative to the \
                 working directory still exists and is no longer used. If it holds your data \
                 (state, pairing, logs, cache), move it to {expanded}."
            ));
        }
        expanded
    };

    raw.system.state_dir = expand("system].state_dir", &raw.system.state_dir.clone());
    raw.system.log_file = raw
        .system
        .log_file
        .take()
        .map(|p| expand("system].log_file", &p));
    if let Some(subsonic) = raw.subsonic.as_mut() {
        subsonic.cache.path = expand("subsonic.cache].path", &subsonic.cache.path.clone());
    }
    let mut slots = vec![
        ("http].tls_cert", &mut raw.http.tls_cert),
        ("http].tls_key", &mut raw.http.tls_key),
    ];
    if let Some(mqtt) = raw.mqtt.as_mut() {
        slots.extend([
            ("mqtt].password_file", &mut mqtt.password_file),
            ("mqtt].ca_file", &mut mqtt.ca_file),
            ("mqtt].client_cert", &mut mqtt.client_cert),
            ("mqtt].client_key", &mut mqtt.client_key),
        ]);
    }
    for (key, slot) in slots {
        if let Some(path) = slot.as_ref().and_then(|p| p.to_str()) {
            *slot = Some(std::path::PathBuf::from(expand(key, path)));
        }
    }
    notices
}

/// ` key `broker` (line 2):` for the value at byte `offset`, taken from its line.
fn key_and_line(content: &str, offset: usize) -> String {
    let before = &content[..offset.min(content.len())];
    let line = before.matches('\n').count() + 1;
    let key = before
        .rsplit('\n')
        .next()
        .and_then(|text| text.split('=').next())
        .map(str::trim)
        .filter(|key| !key.is_empty() && key.len() < 64);
    key.map_or_else(
        || format!(" line {line}:"),
        |key| format!(" key `{key}` (line {line}):"),
    )
}

/// A TOML type error says which value it found ("integer 5", "string yes"). The
/// section may hold a password, so the found value is left out: the kind stays.
fn without_values(message: &str) -> String {
    let Some(rest) = message.strip_prefix("invalid type: ") else {
        return message.to_string();
    };
    let (found, expected) = rest.split_once(", expected").unwrap_or((rest, ""));
    let kind = found.split(['`', '"']).next().unwrap_or(found).trim_end();
    if expected.is_empty() {
        format!("invalid type: {kind}")
    } else {
        format!("invalid type: {kind}, expected{expected}")
    }
}

/// Resolve raw TOML config into fully populated `AppConfig` with conventions applied.
///
/// # Errors
///
/// Returns an error if the configuration is invalid.
pub fn load_raw(raw: FileConfig) -> Result<AppConfig> {
    load_raw_inner(raw, false, &Overrides::default())
}

/// Like `load_raw` but skips zone/client validation (for KNX device mode).
///
/// # Errors
///
/// Returns an error if the configuration is invalid.
pub fn load_raw_no_validate(raw: FileConfig) -> Result<AppConfig> {
    load_raw_inner(raw, true, &Overrides::default())
}

/// Settings given on the command line. They are applied to the raw configuration before
/// role validation and bind resolution, so a flag behaves like the same key in the file.
#[derive(Debug, Clone, Default)]
pub struct Overrides {
    /// `--knx-device`: run as a KNX device with this individual address (`--knx-address`,
    /// else [`DEFAULT_KNX_DEVICE_ADDRESS`]).
    pub knx_device: Option<String>,
    /// `--knx-prog-mode`: start with programming mode active.
    pub knx_prog_mode: bool,
    /// `--knx-sync-system-clock`: let the KNX Time object set the system clock.
    pub knx_sync_system_clock: bool,
    /// `--webui`.
    pub webui: Option<WebUi>,
    /// `--port`. Takes precedence over `SNAPDOG_HTTP_PORT`.
    pub port: Option<u16>,
    /// `--bind`: addresses, `loopback` or interface names, like `[http].bind`.
    pub bind: Vec<String>,
    /// `--tls-cert`.
    pub tls_cert: Option<std::path::PathBuf>,
    /// `--tls-key`.
    pub tls_key: Option<std::path::PathBuf>,
    /// `--codec`.
    pub codec: Option<AudioCodec>,
    /// `--sample-rate`.
    pub sample_rate: Option<u32>,
    /// `--bit-depth`.
    pub bit_depth: Option<u16>,
    /// `--streaming-port`.
    pub streaming_port: Option<u16>,
    /// `--name`.
    pub name: Option<String>,
    /// `--log-level`.
    pub log_level: Option<LogLevel>,
}

/// Individual address of a KNX device started with `--knx-device` and no `--knx-address`.
pub const DEFAULT_KNX_DEVICE_ADDRESS: &str = "15.15.255";

/// Load the configuration the way `snapdog` starts, with the command line applied.
///
/// Reads `path`, or for `--knx-device` without a file the parameters an ETS download left
/// (else built-in defaults). The `overrides` are applied before validation.
///
/// # Errors
///
/// Returns an error if the file cannot be read, or the configuration with the overrides is
/// invalid.
pub fn load_with_overrides(path: Option<&Path>, overrides: &Overrides) -> Result<AppConfig> {
    if let Some(path) = path {
        let content = std::fs::read_to_string(path) /* blocking OK: called once at startup */
            .with_context(|| format!("Failed to read {}", path.display()))?;
        let (mut raw, unknown, mqtt_problem) =
            parse(&content).with_context(|| format!("Failed to parse {}", path.display()))?;
        let notices = apply_overrides(&mut raw, overrides)?;
        validate_knx_configuration_source(&raw)?;
        let device = raw.knx.as_ref().is_some_and(|k| k.role == KnxRole::Device);
        let mut ets_applied = false;
        let mut ets_mqtt_password_ignored = false;
        if let Some(knx) = raw.knx.as_ref().filter(|k| k.role == KnxRole::Device) {
            validate_knx_role(knx)?;
            validate_knx_addresses(&raw)?;
            let _ = expand_paths(&mut raw, &|p| Path::new(p).exists());
            let address = raw.knx.as_ref().and_then(|k| k.individual_address.clone());
            (raw, ets_applied, ets_mqtt_password_ignored) =
                crate::knx::ets_device_config_with_source(raw, address.as_deref())?;
        }
        let mut config = load_raw_inner(raw, device, overrides)
            .with_context(|| format!("Failed to load {}", path.display()))?;
        config.ets_application_active = ets_applied;
        note_ignored_ets_mqtt_password(&mut config, ets_mqtt_password_ignored);
        for notice in notices {
            config.warn(notice);
        }
        if ets_applied && mqtt_problem.is_some() {
            config.warn("Invalid bootstrap [mqtt] was ignored because the application configuration came from ETS. Fix the TOML before switching to client mode or commissioning without ETS state.");
        }
        finish(
            &mut config,
            unknown,
            if ets_applied { None } else { mqtt_problem },
        );
        Ok(config)
    } else {
        let (raw, ets_applied, ets_mqtt_password_ignored) =
            crate::knx::ets_device_config_with_source(
                FileConfig::default(),
                overrides.knx_device.as_deref(),
            )?;
        let mut config = load_raw_inner(raw, true, overrides)?;
        config.ets_application_active = ets_applied;
        note_ignored_ets_mqtt_password(&mut config, ets_mqtt_password_ignored);
        Ok(config)
    }
}

fn note_ignored_ets_mqtt_password(config: &mut AppConfig, ignored: bool) {
    config.ets_mqtt_password_ignored = ignored;
    if ignored {
        config.warn("The ETS MQTT password is ignored because no MQTT username is configured. Program a username in ETS v15 or set SNAPDOG_MQTT_USERNAME; MQTT may otherwise connect without authentication.");
    }
}

/// Like [`load_with_overrides`], but takes the TOML text.
///
/// # Errors
///
/// Returns an error if the text is not valid TOML or the configuration is invalid.
pub fn load_str_with_overrides(content: &str, overrides: &Overrides) -> Result<AppConfig> {
    let (raw, unknown, mqtt_problem) = parse(content)?;
    let mut config = load_raw_inner(raw, false, overrides)?;
    finish(&mut config, unknown, mqtt_problem);
    Ok(config)
}

/// Apply the command line to the raw configuration. Returns the warnings to report.
fn apply_overrides(raw: &mut FileConfig, o: &Overrides) -> Result<Vec<String>> {
    let mut notices = Vec::new();
    if let Some(address) = &o.knx_device {
        let knx = raw.knx.get_or_insert_default();
        knx.role = KnxRole::Device;
        if let Some(configured) = knx.individual_address.as_ref()
            && configured != address
        {
            notices.push(format!(
                "--knx-device replaces [knx].individual_address = {configured} from the \
                 configuration file with {address}. Pass --knx-address {configured} to keep the \
                 file's address."
            ));
        }
        knx.individual_address = Some(address.clone());
    }
    if o.knx_prog_mode
        && let Some(knx) = raw.knx.as_mut()
    {
        knx.start_prog_mode = true;
    }
    if o.knx_sync_system_clock {
        if let Some(knx) = raw.knx.as_mut() {
            knx.sync_system_clock = true;
        } else {
            notices.push(
                "--knx-sync-system-clock has no effect: KNX is not configured. Add a [knx] \
                 section or pass --knx-device."
                    .to_owned(),
            );
        }
    }
    if let Some(webui) = o.webui {
        raw.http.webui = webui;
    }
    if let Some(port) = o.port {
        raw.http.port = port;
    }
    if !o.bind.is_empty() {
        raw.http.bind = resolve_http_bind(&o.bind).map_err(|e| anyhow::anyhow!("--bind: {e}"))?;
    }
    if let Some(cert) = &o.tls_cert {
        raw.http.tls_cert = Some(cert.clone());
    }
    if let Some(key) = &o.tls_key {
        raw.http.tls_key = Some(key.clone());
    }
    if let Some(codec) = o.codec {
        raw.snapcast.codec = codec;
    }
    if let Some(rate) = o.sample_rate {
        raw.audio.sample_rate = rate;
    }
    if let Some(bits) = o.bit_depth {
        raw.audio.bit_depth = bits;
    }
    if let Some(port) = o.streaming_port {
        raw.snapcast.streaming_port = port;
    }
    if let Some(name) = &o.name {
        raw.name.clone_from(name);
    }
    if let Some(level) = o.log_level {
        raw.system.log_level = level;
    }
    Ok(notices)
}

/// What each KNX role needs: a gateway URL for a client, an individual address (and an IPv4
/// interface, if one is named) for a device.
fn validate_knx_role(knx: &KnxConfig) -> Result<()> {
    match knx.role {
        KnxRole::Client => {
            let url = knx
                .url
                .as_deref()
                .context("KNX client mode requires 'url' (e.g. udp://192.168.1.50:3671)")?;
            crate::knx::validate_url(url).context("Invalid [knx] url")?;
        }
        KnxRole::Device => {
            anyhow::ensure!(
                knx.url.is_none(),
                "KNX device mode cannot use a gateway URL; remove [knx].url or select role = 'client'"
            );
            anyhow::ensure!(
                knx.persist_ets_config != Some(false),
                "KNX device mode requires ETS persistence; remove [knx].persist_ets_config = false"
            );
            anyhow::ensure!(
                knx.individual_address.is_some(),
                "KNX device mode requires 'individual_address' (e.g. 1.1.100)"
            );
            anyhow::ensure!(
                knx.bind.is_none_or(|ip| ip.is_ipv4()),
                "[knx].bind must be an IPv4 address: the KNX device server joins an IPv4 \
                 multicast group on that interface"
            );
        }
    }
    Ok(())
}

/// Values the file sets that the server ignores: an unsupported Spotify bitrate, and a
/// `[snapcast].default_zone` that names no zone.
fn ignored_value_notices(raw: &FileConfig) -> (Option<String>, Option<String>) {
    let bitrate = raw
        .spotify
        .as_ref()
        .filter(|sp| !matches!(sp.bitrate, 96 | 160 | 320))
        .map(|sp| {
            format!(
                "[spotify].bitrate = {} is not supported (96, 160 or 320), using 320",
                sp.bitrate
            )
        });
    let default_zone = raw
        .snapcast
        .default_zone
        .as_ref()
        .filter(|name| !raw.zone.iter().any(|z| z.name == **name))
        .map(|name| {
            format!(
                "[snapcast].default_zone = {name:?} names no zone (names are case-sensitive), so \
                 unknown clients join the first zone"
            )
        });
    (bitrate, default_zone)
}

/// The `[spotify]` and `[subsonic]` keys that are refused at load.
fn validate_spotify_and_subsonic(raw: &FileConfig) -> Result<()> {
    if let Some(sp) = raw.spotify.as_ref().filter(|sp| sp.bind.is_some()) {
        anyhow::bail!(
            "[spotify].bind is not supported: Spotify Connect's discovery server listens on all \
             interfaces (TCP port {}) and cannot be bound to an address. Limit that port in the \
             firewall instead, and remove the key.",
            sp.port
        );
    }

    if let Some(ref subsonic) = raw.subsonic {
        let url = url::Url::parse(&subsonic.url).context("Invalid Subsonic URL")?;
        anyhow::ensure!(
            matches!(url.scheme(), "http" | "https"),
            "Subsonic URL must use http or https"
        );
    }
    Ok(())
}

fn load_raw_inner(
    mut raw: FileConfig,
    skip_zone_validation: bool,
    overrides: &Overrides,
) -> Result<AppConfig> {
    let override_notices = apply_overrides(&mut raw, overrides)?;
    let path_notices = expand_paths(&mut raw, &|p| Path::new(p).exists());
    validate_knx_configuration_source(&raw)?;
    if !skip_zone_validation {
        anyhow::ensure!(
            !raw.zone.is_empty(),
            "At least one [[zone]] must be configured"
        );
        // Clients auto-register when snapcast.unknown_clients = "accept", so a
        // static [[client]] is only required for the ignore/reject policies.
        anyhow::ensure!(
            !raw.client.is_empty() || raw.snapcast.unknown_clients == UnknownClientPolicy::Accept,
            "At least one [[client]] must be configured (unless snapcast.unknown_clients = \"accept\")"
        );
    }

    // ── Uniqueness & format validation ─────────────────────────
    validate_raw_inputs(&raw)?;

    validate_knx_addresses(&raw)?;
    validate_spotify_and_subsonic(&raw)?;

    // Resolving clamps the volume limits, so what the file said has to be reported first.
    let volume_notices = volume_range_notices(&raw.client);
    let fade_notices = raw.audio.clamp_fades();
    let (bitrate_notices, default_zone_notices) = ignored_value_notices(&raw);

    // `[spotify].name` names the Spotify device of a zone that sets no spotify_name.
    let spotify_naming = convention::SpotifyNaming::new(raw.spotify.as_ref(), raw.zone.len());
    let spotify_notices = spotify_name_notices(&raw.zone, spotify_naming);

    let zones: Vec<ZoneConfig> = raw
        .zone
        .into_iter()
        .enumerate()
        .map(|(i, z)| convention::resolve_zone(i + 1, z, &raw.audio, &raw.snapcast, spotify_naming))
        .collect::<Vec<_>>();

    let zone_names: Vec<&str> = zones.iter().map(|z| z.name.as_str()).collect();

    let clients: Vec<ClientConfig> = raw
        .client
        .into_iter()
        .enumerate()
        .map(|(i, c)| convention::resolve_client(i + 1, c, &zone_names))
        .collect::<Result<_>>()?;

    let radios: Vec<RadioConfig> = raw.radio.into_iter().map(Into::into).collect();

    if let Some(ref knx) = raw.knx {
        validate_knx_role(knx)?;
    }
    // ── Presence validation ───────────────────────────────────
    for zone in &zones {
        validate_presence(zone, radios.len())?;
    }

    let name = raw.name;

    let mut config = AppConfig {
        ets_application_active: false,
        ets_mqtt_password_ignored: false,
        name,
        system: raw.system,
        audio: raw.audio,
        network: raw.network,
        http: raw.http,
        snapcast: raw.snapcast,
        mdns: raw.mdns,
        dbus: raw.dbus,
        airplay: raw.airplay,
        subsonic: raw.subsonic,
        spotify: raw.spotify,
        mqtt: raw.mqtt,
        mqtt_problem: None,
        knx: raw.knx,
        zones,
        clients,
        radios,
        notices: Vec::new(),
        bind_origins: interfaces::take_origins(),
    };

    let duplicates = duplicate_spotify_names(&config.zones).map(|m| (NoticeLevel::Warn, m));
    let load_notices = override_notices
        .into_iter()
        .chain(fade_notices)
        .chain(bitrate_notices)
        .chain(default_zone_notices)
        .chain(volume_notices)
        .chain(path_notices)
        .map(|m| (NoticeLevel::Warn, m))
        .chain(spotify_notices)
        .chain(duplicates);
    for (level, message) in load_notices {
        match level {
            NoticeLevel::Info => config.info(message),
            NoticeLevel::Warn => config.warn(message),
        }
    }
    apply_env_overrides(&mut config);
    if let Some(port) = overrides.port {
        // The command line wins over SNAPDOG_HTTP_PORT, as it always did.
        config.http.port = port;
    }
    resolve_binds(&mut config);
    resolve_mqtt(&mut config);
    validate(&mut config)?;

    Ok(config)
}

/// A device obtains its group addresses from ETS; accepting TOML addresses here
/// makes their effect depend on whether a previous ETS download exists.
fn validate_knx_configuration_source(raw: &FileConfig) -> Result<()> {
    let Some(knx) = raw.knx.as_ref().filter(|knx| knx.role == KnxRole::Device) else {
        return Ok(());
    };
    let has_address = knx
        .group_addresses()
        .iter()
        .any(|(_, value)| value.is_some())
        || raw.zone.iter().any(|zone| {
            zone.knx
                .group_addresses()
                .iter()
                .any(|(_, value)| value.is_some())
        })
        || raw.client.iter().any(|client| {
            client
                .knx
                .group_addresses()
                .iter()
                .any(|(_, value)| value.is_some())
        });
    anyhow::ensure!(
        !has_address,
        "KNX device mode uses ETS group addresses and cannot be combined with TOML group addresses. \
         Remove [knx], [[zone]].knx and [[client]].knx group addresses and program them in ETS, \
         or select [knx] role = 'client' and configure a gateway URL. This is a breaking change."
    );
    Ok(())
}

/// Fill the bind setting of every service that has none from `[network].bind`.
///
/// Resolution order, see RFC LBD-0008: the service's own key, then `[network].bind`, then
/// the service's built-in default (which is what an unset key keeps). A service whose
/// backend takes one address (Snapcast streaming, the KNX device server) uses
/// `[network].bind` only when it holds exactly one address. With several it keeps its
/// default, which listens on every interface, and a warning says so: it never takes the
/// first entry of a list silently.
fn resolve_binds(config: &mut AppConfig) {
    let Some(network) = config.network.bind.clone().filter(|bind| !bind.is_empty()) else {
        return;
    };

    if config.http.bind.is_empty() {
        config.http.bind = network.iter().map(ToString::to_string).collect();
    }
    if config.airplay.bind.is_none() {
        config.airplay.bind = Some(network.clone());
    }

    let [only] = network.as_slice() else {
        let mut unapplied = vec![(
            "Snapcast streaming",
            "[snapcast].streaming_bind",
            config.snapcast.streaming_bind.is_none(),
        )];
        if let Some(knx) = config.knx.as_ref().filter(|k| k.role == KnxRole::Device) {
            unapplied.push(("The KNX device server", "[knx].bind", knx.bind.is_none()));
        }
        for (service, key, unset) in unapplied {
            if unset {
                config.warn(format!(
                    "[network].bind lists {} addresses, but {service} listens on exactly one, so it \
                     keeps its default and listens on all interfaces. Set {key} to choose one.",
                    network.len()
                ));
            }
        }
        return;
    };
    if config.snapcast.streaming_bind.is_none() {
        config.snapcast.streaming_bind = Some(*only);
    }
    let knx_device_unbound = config
        .knx
        .as_ref()
        .is_some_and(|knx| knx.role == KnxRole::Device && knx.bind.is_none());
    if knx_device_unbound {
        if only.is_ipv4() {
            if let Some(knx) = config.knx.as_mut() {
                knx.bind = Some(*only);
            }
        } else {
            config.warn(format!(
                "[network].bind = {only} is an IPv6 address, but the KNX device server joins an \
                 IPv4 multicast group, so it keeps its default interface. Set [knx].bind to an \
                 IPv4 address to choose one."
            ));
        }
    }
}

/// Check the `[mqtt]` section and load its file-based secrets.
///
/// A wrong `[mqtt]` setting switches MQTT off, it does not stop the server: the
/// audio keeps playing, which matters more than the smart-home link. The reason is
/// kept in [`AppConfig::mqtt_problem`] (this runs before logging is set up, so it
/// cannot be logged here). Nothing falls back to a weaker setting: there is no MQTT
/// at all until the section is fixed.
fn resolve_mqtt(config: &mut AppConfig) {
    let Some(mqtt) = config.mqtt.as_mut() else {
        return;
    };
    if let Err(e) = mqtt.resolve() {
        config.mqtt_problem = Some(format!("{e:#}"));
        config.mqtt = None;
    }
}

/// Check the individual address and every group address in the file.
fn validate_knx_addresses(raw: &FileConfig) -> Result<()> {
    if let Some(ref knx) = raw.knx
        && let Some(ref addr) = knx.individual_address
    {
        validate_knx_ia(addr).context("Invalid KNX individual address")?;
    }
    if let Some(ref knx) = raw.knx {
        validate_global_knx(knx)?;
    }
    for zone in &raw.zone {
        validate_zone_knx(&zone.knx).with_context(|| format!("Zone '{}' KNX error", zone.name))?;
        if let Some(secs) = zone.seek_interval_secs {
            anyhow::ensure!(
                types::SEEK_INTERVAL_SECS.contains(&secs),
                "Zone '{}': seek_interval_secs must be 1 to 60, not {secs}",
                zone.name
            );
        }
    }
    for client in &raw.client {
        validate_client_knx(&client.knx)
            .with_context(|| format!("Client '{}' KNX error", client.name))?;
    }
    Ok(())
}

/// What `[spotify].name` does for these zones, when it is set: it names the Spotify
/// device of every zone without a `spotify_name`, or it has no effect at all.
fn spotify_name_notices(
    zones: &[RawZoneConfig],
    naming: convention::SpotifyNaming<'_>,
) -> Vec<(NoticeLevel, String)> {
    let Some(base) = naming.base else {
        return Vec::new();
    };
    let named: Vec<&RawZoneConfig> = zones.iter().filter(|z| z.spotify_name.is_none()).collect();
    if named.is_empty() {
        return vec![(
            NoticeLevel::Info,
            format!(
                "[spotify].name = {base:?} has no effect: every zone sets its own \
                 [[zone]].spotify_name."
            ),
        )];
    }
    if naming.zone_count > 1 {
        let shown: Vec<String> = named.iter().map(|z| naming.device_name(&z.name)).collect();
        return vec![(
            NoticeLevel::Info,
            format!(
                "[spotify].name = {base:?} is a prefix because there are several zones: the \
                 Spotify devices are {}.",
                shown.join(", ")
            ),
        )];
    }
    Vec::new()
}

/// Two zones with the same Spotify device name run two receivers that Spotify cannot tell
/// apart (they also derive the same Zeroconf id). Reported once, naming the zones.
fn duplicate_spotify_names(zones: &[ZoneConfig]) -> Option<String> {
    let mut seen: std::collections::BTreeMap<&str, Vec<&str>> = std::collections::BTreeMap::new();
    for zone in zones {
        seen.entry(zone.spotify_name.as_str())
            .or_default()
            .push(zone.name.as_str());
    }
    let clashes: Vec<String> = seen
        .into_iter()
        .filter(|(_, names)| names.len() > 1)
        .map(|(name, names)| format!("{name:?} (zones {})", names.join(", ")))
        .collect();
    (!clashes.is_empty()).then(|| {
        format!(
            "Several zones would show the same Spotify device name: {}. Set a different \
             [[zone]].spotify_name for each.",
            clashes.join("; ")
        )
    })
}

/// Notices for `max_volume` and `default_volume` values outside 0 to 100, which
/// resolving a client clamps (`convention::resolve_client`).
fn volume_range_notices(clients: &[RawClientConfig]) -> Vec<String> {
    let mut notices = Vec::new();
    for client in clients {
        for (key, value) in [
            ("max_volume", client.max_volume),
            ("default_volume", client.default_volume),
        ] {
            if value > 100 {
                notices.push(format!(
                    "Client '{}': {key} {value} exceeds 100, using 100",
                    client.name
                ));
            } else if value < 0 {
                notices.push(format!(
                    "Client '{}': {key} {value} is below 0, using 0",
                    client.name
                ));
            }
        }
    }
    notices
}

/// Cross-field validation and normalization.
///
/// Runs after all overrides are applied, and again after command-line overrides (see
/// `main`), so it must be idempotent. It also recomputes the notices that depend on the
/// resolved settings (default encryption key, keys this build ignores), so those reflect
/// the final values.
///
/// # Errors
///
/// Returns an error if a value is out of range or two settings contradict each other.
pub fn validate(config: &mut AppConfig) -> Result<()> {
    // ── Audio format constraints ──────────────────────────────
    validate_audio_format(&config.audio)?;

    // An empty API key would switch authentication on and let an empty token through.
    anyhow::ensure!(
        config
            .http
            .api_keys
            .iter()
            .all(|k| !k.as_str().trim().is_empty()),
        "[http].api_keys contains an empty key. Remove it, or set a non-empty key"
    );

    // FLAC supports max 24-bit
    if config.snapcast.codec == AudioCodec::Flac && config.audio.bit_depth > 24 {
        config.warn(format!(
            "bit_depth {} is not supported by FLAC (maximum 24), using 24",
            config.audio.bit_depth
        ));
        config.audio.bit_depth = 24;
    }

    // An empty key is a secret that did not arrive (an unset compose variable, a blank
    // line in the file), not a request for the public built-in key.
    anyhow::ensure!(
        config.snapcast.codec != AudioCodec::F32lz4e
            || !config
                .snapcast
                .encryption_psk
                .as_ref()
                .is_some_and(|key| key.is_empty()),
        "codec f32lz4e is configured with an empty encryption key (encryption_psk or \
         SNAPDOG_SNAPCAST_ENCRYPTION_PSK). Set a real key, or remove the setting to use the \
         built-in key, which is public and protects nothing"
    );

    // Two services on one port are checked in one place, with their addresses:
    // `net::listener::check_unique`, at start and in `--check-config`.

    notices::collect(config);
    Ok(())
}

/// Check sample rate, bit depth and channel count. The command line is applied before,
/// so `--sample-rate 12345` fails like `sample_rate = 12345` does.
fn validate_audio_format(audio: &AudioConfig) -> Result<()> {
    anyhow::ensure!(
        matches!(
            audio.sample_rate,
            44100 | 48000 | 88200 | 96000 | 176_400 | 192_000
        ),
        "Unsupported sample rate: {}. Use 44100, 48000, 88200, 96000, 176400, or 192000",
        audio.sample_rate
    );
    anyhow::ensure!(
        matches!(audio.bit_depth, 16 | 24 | 32),
        "Unsupported bit depth: {}. Use 16, 24, or 32",
        audio.bit_depth
    );
    anyhow::ensure!(
        audio.channels > 0 && audio.channels <= 8,
        "Unsupported number of channels: {}. Use 1 to 8",
        audio.channels
    );
    Ok(())
}

/// Validate uniqueness of zone/client names and audio format parameters.
fn validate_raw_inputs(raw: &FileConfig) -> Result<()> {
    let mut zone_names_set = std::collections::HashSet::new();
    for zone in &raw.zone {
        if !zone_names_set.insert(&zone.name) {
            anyhow::bail!("Duplicate zone name: '{}'", zone.name);
        }
    }

    let mut client_names_set = std::collections::HashSet::new();
    let mut client_macs_set = std::collections::HashSet::new();
    for client in &raw.client {
        if !client_names_set.insert(&client.name) {
            anyhow::bail!("Duplicate client name: '{}'", client.name);
        }
        let mac = client.mac.to_lowercase();
        if !client_macs_set.insert(mac.clone()) {
            anyhow::bail!("Duplicate client MAC address: '{}'", client.mac);
        }
        mac.parse::<mac_address::MacAddress>()
            .with_context(|| format!("Invalid MAC address format: '{}'", client.mac))?;
    }

    validate_audio_format(&raw.audio)?;
    Ok(())
}

/// Validate presence schedule for a zone (time ranges, overlaps, radio indices).
fn validate_presence(zone: &ZoneConfig, num_radios: usize) -> Result<()> {
    let Some(ref presence) = zone.presence else {
        return Ok(());
    };
    let mut intervals: Vec<(u16, u16, usize)> = Vec::new();
    for (i, entry) in presence.schedule.iter().enumerate() {
        let from = types::parse_time(&entry.from).with_context(|| {
            format!(
                "Zone '{}' presence schedule[{i}]: invalid 'from' time '{}'",
                zone.name, entry.from
            )
        })?;
        let to = types::parse_time(&entry.to).with_context(|| {
            format!(
                "Zone '{}' presence schedule[{i}]: invalid 'to' time '{}'",
                zone.name, entry.to
            )
        })?;
        anyhow::ensure!(
            from < to,
            "Zone '{}' presence schedule[{i}]: 'from' ({}) must be before 'to' ({}). For overnight, use two entries, e.g. 22:00-24:00 and 00:00-06:00.",
            zone.name,
            entry.from,
            entry.to
        );
        for &(pf, pt, j) in &intervals {
            anyhow::ensure!(
                to <= pf || from >= pt,
                "Zone '{}' presence schedule[{i}] ({}-{}) overlaps with schedule[{j}] ({:02}:{:02}-{:02}:{:02})",
                zone.name,
                entry.from,
                entry.to,
                pf / 60,
                pf % 60,
                pt / 60,
                pt % 60
            );
        }
        intervals.push((from, to, i));

        if let types::PresenceSource::Radio(idx) = &entry.source {
            anyhow::ensure!(
                *idx < num_radios,
                "Zone '{}' presence schedule[{i}]: radio index {idx} out of range (have {num_radios} stations)",
                zone.name,
            );
        }
    }
    if let Some(types::PresenceSource::Radio(idx)) = &presence.default_source {
        anyhow::ensure!(
            *idx < num_radios,
            "Zone '{}' presence default_source: radio index {idx} out of range (have {num_radios} stations)",
            zone.name,
        );
    }
    Ok(())
}

/// Apply environment variable overrides to the resolved configuration.
fn apply_env_overrides(config: &mut AppConfig) {
    override_http_port(config, std::env::var("SNAPDOG_HTTP_PORT").ok());
    if let Ok(val) = std::env::var("SNAPDOG_HTTP_API_KEYS") {
        config.http.api_keys = val
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SecretString::from)
            .collect();
    }
    if let Some(ref mut subsonic) = config.subsonic
        && let Ok(val) = std::env::var("SNAPDOG_SUBSONIC_PASSWORD")
    {
        subsonic.password = SecretString::from(val);
    }
    if let Some(ref mut mqtt) = config.mqtt {
        mqtt.apply_env(|name| std::env::var_os(name));
    }
    override_psk(
        config,
        std::env::var("SNAPDOG_SNAPCAST_ENCRYPTION_PSK").ok(),
    );
}

fn override_http_port(config: &mut AppConfig, value: Option<String>) {
    let Some(val) = value else { return };
    match val.trim().parse() {
        Ok(port) => config.http.port = port,
        Err(_) => config.warn(format!(
            "SNAPDOG_HTTP_PORT={val:?} is not a port number and is ignored, using http.port {}",
            config.http.port
        )),
    }
}

/// A variable that is set and empty (for example `${PSK:-}` in a compose file whose
/// secret did not arrive) is never used as a key: that would encrypt with an empty,
/// publicly known secret. A key from the file stays in place, and without one the
/// empty value is kept as such, so `f32lz4e` refuses to start in [`validate`] instead of
/// quietly falling back to the public built-in key. Either way a warning names the variable.
fn override_psk(config: &mut AppConfig, value: Option<String>) {
    let Some(val) = value else { return };
    if val.is_empty() {
        config.warn(
            "SNAPDOG_SNAPCAST_ENCRYPTION_PSK is set but empty, so it is ignored. An empty key \
             would encrypt with a secret everyone knows. Set it to a real key or unset it.",
        );
        if config.snapcast.encryption_psk.is_none() {
            config.snapcast.encryption_psk = Some(SecretString::from(val));
        }
    } else {
        config.snapcast.encryption_psk = Some(SecretString::from(val));
    }
}

// ── KNX address validation helpers ──────────────────────────

fn validate_knx_ga(ga: &str) -> Result<()> {
    let parts: Vec<&str> = ga.split('/').collect();
    match parts.len() {
        2 => {
            let main: u8 = parts[0].parse().context("Invalid main group")?;
            let sub: u16 = parts[1].parse().context("Invalid sub group")?;
            anyhow::ensure!(main <= 31, "Main group must be 0-31");
            anyhow::ensure!(sub <= 2047, "Sub group (2-level) must be 0-2047");
        }
        3 => {
            let main: u8 = parts[0].parse().context("Invalid main group")?;
            let middle: u8 = parts[1].parse().context("Invalid middle group")?;
            let _sub: u8 = parts[2].parse().context("Invalid sub group")?;
            anyhow::ensure!(main <= 31, "Main group must be 0-31");
            anyhow::ensure!(middle <= 7, "Middle group must be 0-7");
        }
        _ => anyhow::bail!(
            "Expected main/middle/sub (e.g. 1/0/3) or main/sub (e.g. 1/3) notation; a single number is not supported"
        ),
    }
    Ok(())
}

fn validate_knx_ia(ia: &str) -> Result<()> {
    let parts: Vec<&str> = ia.split('.').collect();
    anyhow::ensure!(parts.len() == 3, "Expected area.line.device format");
    let area: u8 = parts[0].parse().context("Invalid area")?;
    let line: u8 = parts[1].parse().context("Invalid line")?;
    let _device: u8 = parts[2].parse().context("Invalid device")?;
    anyhow::ensure!(area <= 15, "Area must be 0-15");
    anyhow::ensure!(line <= 15, "Line must be 0-15");
    Ok(())
}

/// The device-level group addresses in `[knx]`.
fn validate_global_knx(knx: &KnxConfig) -> Result<()> {
    for (key, ga) in knx.group_addresses() {
        if let Some(ga) = ga {
            validate_knx_ga(ga)
                .with_context(|| format!("Invalid Group Address '{ga}' for [knx] {key}"))?;
        }
    }
    Ok(())
}

fn validate_zone_knx(knx: &RawZoneKnxConfig) -> Result<()> {
    validate_group_addresses(&knx.group_addresses())
}

fn validate_client_knx(knx: &RawClientKnxConfig) -> Result<()> {
    validate_group_addresses(&knx.group_addresses())
}

/// Check every configured group address of a zone or client. The list comes from the struct
/// itself (`knx_group_addresses!`), so no key can be missed.
fn validate_group_addresses(entries: &[(&'static str, Option<&str>)]) -> Result<()> {
    for (key, ga) in entries {
        if let Some(ga) = ga {
            validate_knx_ga(ga)
                .with_context(|| format!("Invalid Group Address for {key}: '{ga}'"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_config_default_uses_the_same_server_name_as_deserialization() {
        let parsed: FileConfig = toml::from_str("").unwrap();
        assert_eq!(FileConfig::default().name, parsed.name);
        assert_eq!(parsed.name, "SnapDog");
    }

    #[test]
    fn device_mode_rejects_all_toml_group_address_sources() {
        for address in [
            "[knx]\nrole = 'device'\nindividual_address = '1.1.1'\nall_stop = '1/1/1'\n[[zone]]\nname = 'Room'\n",
            "[knx]\nrole = 'device'\nindividual_address = '1.1.1'\n[[zone]]\nname = 'Room'\n[zone.knx]\nplay = '1/1/1'\n",
            "[knx]\nrole = 'device'\nindividual_address = '1.1.1'\n[[zone]]\nname = 'Room'\n[[client]]\nname = 'Speaker'\nmac = '00:11:22:33:44:55'\nzone = 'Room'\n[client.knx]\nmute = '1/1/1'\n",
        ] {
            let error = load_str(address).unwrap_err().to_string();
            assert!(
                error.contains("cannot be combined with TOML group addresses"),
                "{error}"
            );
        }
        let valid =
            "[knx]\nrole = 'device'\nindividual_address = '1.1.1'\n[[zone]]\nname = 'Room'\n";
        assert!(load_str(valid).is_ok());
        let mixed_url = "[knx]\nrole = 'device'\nindividual_address = '1.1.1'\nurl = 'udp://127.0.0.1:3671'\n[[zone]]\nname = 'Room'\n";
        assert!(
            format!("{:#}", load_str(mixed_url).unwrap_err()).contains("cannot use a gateway URL")
        );
    }

    fn minimal_toml() -> &'static str {
        r#"
            [[zone]]
            name = "Ground Floor"

            [[client]]
            name = "Living Room"
            mac = "02:42:ac:11:00:10"
            zone = "Ground Floor"
        "#
    }

    /// A5: a wrong `[mqtt]` section switches MQTT off and leaves the server (and with
    /// it the audio) alone. The reason is kept for the start-up log and for
    /// `--check-config`.
    fn config_with_mqtt(section: &str) -> AppConfig {
        let raw: FileConfig =
            toml::from_str(&format!("{}\n[mqtt]\n{section}", minimal_toml())).unwrap();
        load_raw(raw).expect("a wrong [mqtt] section must not stop the server")
    }

    #[test]
    fn a_valid_mqtt_section_is_kept() {
        let c = config_with_mqtt("broker = \"192.168.1.10:1883\"");
        assert!(c.mqtt.is_some());
        assert!(c.mqtt_problem.is_none());
    }

    #[test]
    fn a_wrong_mqtt_section_switches_mqtt_off_and_says_why() {
        for (section, needle) in [
            // A password nobody would ever send.
            ("broker = \"b:1883\"\npassword = \"hunter2\"", "username"),
            ("broker = \"ws://b:9001\"", "WebSocket"),
            ("broker = \"b:1883\"\nbase_topic = \"a/#\"", "wildcards"),
            (
                "broker = \"b:1883\"\nca_file = \"/nonexistent/ca.pem\"",
                "plaintext",
            ),
        ] {
            let c = config_with_mqtt(section);
            assert!(c.mqtt.is_none(), "{section}");
            let problem = c.mqtt_problem.expect(section);
            assert!(problem.contains(needle), "{section}: {problem}");
            assert!(
                !problem.contains("hunter2"),
                "a secret in the message: {problem}"
            );
            // The rest of the configuration is untouched.
            assert_eq!(c.zones.len(), 1);
        }
    }

    /// Load `text` the way the server does, from a file.
    fn load_text(text: &str) -> Result<AppConfig> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("snapdog.toml");
        std::fs::write(&path, text).unwrap();
        load(&path)
    }

    /// Review finding m4: a value of the wrong type inside `[mqtt]` made the file not
    /// parse and stopped the whole server, unlike every other wrong `[mqtt]` setting.
    #[test]
    fn a_value_of_the_wrong_type_in_mqtt_switches_mqtt_off_too() {
        for (section, key, kind) in [
            ("broker = 5", "broker", "integer"),
            (
                "broker = \"b:1883\"\npassword = 12345\nusername = \"u\"\nclient_id = true",
                "client_id",
                "boolean",
            ),
            (
                "broker = \"b:1883\"\n[mqtt.homeassistant]\ndiscovery = \"yes\"",
                "discovery",
                "string",
            ),
            (
                "broker = \"b:1883\"\nclear_legacy_topics = \"true\"",
                "clear_legacy_topics",
                "string",
            ),
        ] {
            let text = format!("[mqtt]\n{section}\n[[zone]]\nname = \"Z\"\n");
            let config =
                load_text(&text).unwrap_or_else(|e| panic!("{section}: stopped the start: {e:#}"));
            assert!(config.mqtt.is_none(), "{section}");
            let problem = config.mqtt_problem.expect(section);
            assert!(
                problem.contains(&format!("`{key}`")),
                "{section}: {problem}"
            );
            assert!(problem.contains(kind), "{section}: {problem}");
            assert!(
                !problem.contains("12345"),
                "a value must not be echoed: {problem}"
            );
            assert_eq!(config.zones.len(), 1, "the rest of the file loads");
        }
    }

    #[test]
    fn a_type_error_outside_mqtt_still_stops_the_start_with_its_position() {
        let err = format!(
            "{:#}",
            load_text("[audio]\nsample_rate = \"x\"\n[mqtt]\nbroker = 5\n[[zone]]\nname = \"Z\"\n")
                .unwrap_err()
        );
        assert!(
            err.contains("sample_rate") && err.contains("line 2"),
            "{err}"
        );
        // TOML that does not parse at all is an error as before.
        assert!(load_text("[mqtt\nbroker = ").is_err());
    }

    #[test]
    fn a_wrong_section_elsewhere_still_stops_the_start() {
        // Only [mqtt] is soft: the rest of the file is as strict as ever.
        let raw: FileConfig =
            toml::from_str(&format!("{}\n[audio]\nsample_rate = 12345", minimal_toml())).unwrap();
        assert!(load_raw(raw).is_err());
    }

    #[test]
    fn parses_minimal_config() {
        let raw: FileConfig = toml::from_str(minimal_toml()).unwrap();
        let config = load_raw(raw).unwrap();
        assert_eq!(config.zones.len(), 1);
        assert_eq!(config.clients.len(), 1);
    }

    #[test]
    fn zone_conventions_applied() {
        let raw: FileConfig = toml::from_str(minimal_toml()).unwrap();
        let config = load_raw(raw).unwrap();
        let zone = &config.zones[0];
        assert_eq!(zone.index, 1);
        assert_eq!(zone.sink, "/snapsinks/zone1");
        assert_eq!(zone.stream_name, "Zone1");
        assert_eq!(zone.tcp_source_port, 4953);
    }

    #[test]
    fn knx_zone_no_defaults() {
        let raw: FileConfig = toml::from_str(minimal_toml()).unwrap();
        let config = load_raw(raw).unwrap();
        let knx = &config.zones[0].knx;
        // No convention defaults — all None unless explicitly configured
        assert!(knx.play.is_none());
        assert!(knx.volume.is_none());
        assert!(knx.mute.is_none());
    }

    #[test]
    fn knx_client_no_defaults() {
        let raw: FileConfig = toml::from_str(minimal_toml()).unwrap();
        let config = load_raw(raw).unwrap();
        let knx = &config.clients[0].knx;
        assert!(knx.volume.is_none());
        assert!(knx.mute.is_none());
    }

    #[test]
    fn client_zone_resolved_by_name() {
        let raw: FileConfig = toml::from_str(minimal_toml()).unwrap();
        let config = load_raw(raw).unwrap();
        assert_eq!(config.clients[0].zone_index, 1);
    }

    #[test]
    fn rejects_empty_zones() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "X"
        "#,
        )
        .unwrap();
        assert!(load_raw(raw).is_err());
    }

    #[test]
    fn accept_policy_allows_no_clients() {
        // Fresh servers with unknown_clients = "accept" have no static clients
        // (they auto-register), so a zone-only config must be accepted.
        let raw: FileConfig = toml::from_str(
            r#"
            [snapcast]
            unknown_clients = "accept"

            [[zone]]
            name = "Ground Floor"
        "#,
        )
        .unwrap();
        assert!(load_raw(raw).is_ok());
    }

    #[test]
    fn reject_policy_still_requires_clients() {
        // With unknown_clients = "reject", only known clients work, so a static
        // [[client]] is still required.
        let raw: FileConfig = toml::from_str(
            r#"
            [snapcast]
            unknown_clients = "reject"

            [[zone]]
            name = "Ground Floor"
        "#,
        )
        .unwrap();
        assert!(load_raw(raw).is_err());
    }

    #[test]
    fn rejects_invalid_zone_reference() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "Ground Floor"

            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "Nonexistent"
        "#,
        )
        .unwrap();
        assert!(load_raw(raw).is_err());
    }

    #[test]
    fn zone_sink_override() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "Custom"
            sink = "/custom/path"

            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "Custom"
        "#,
        )
        .unwrap();
        let config = load_raw(raw).unwrap();
        assert_eq!(config.zones[0].sink, "/custom/path");
    }

    #[test]
    fn second_zone_gets_correct_indices() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "A"
            [[zone]]
            name = "B"

            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "B"
        "#,
        )
        .unwrap();
        let config = load_raw(raw).unwrap();
        assert_eq!(config.zones[1].index, 2);
        assert_eq!(config.zones[1].sink, "/snapsinks/zone2");
        assert_eq!(config.zones[1].tcp_source_port, 4954);
        assert_eq!(config.zones[1].knx.play, None);
        assert_eq!(config.clients[0].zone_index, 2);
    }

    #[test]
    fn knx_client_mode_requires_url() {
        let raw: FileConfig = toml::from_str(
            r#"
            [knx]
            enabled = true
            mode = "client"

            [[zone]]
            name = "A"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#,
        )
        .unwrap();
        assert!(load_raw(raw).unwrap_err().to_string().contains("url"));
    }

    #[test]
    fn knx_device_mode_requires_individual_address() {
        let raw: FileConfig = toml::from_str(
            r#"
            [knx]
            enabled = true
            mode = "device"

            [[zone]]
            name = "A"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#,
        )
        .unwrap();
        assert!(
            load_raw(raw)
                .unwrap_err()
                .to_string()
                .contains("individual_address")
        );
    }

    #[test]
    fn knx_rejects_unknown_mode() {
        let result: Result<FileConfig, _> = toml::from_str(
            r#"
            [knx]
            enabled = true
            mode = "bogus"

            [[zone]]
            name = "A"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#,
        );
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("bogus"));
    }

    #[test]
    fn knx_disabled_skips_validation() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "A"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#,
        )
        .unwrap();
        assert!(load_raw(raw).is_ok());
    }

    fn seek_interval_config(secs: &str) -> Result<AppConfig> {
        let raw: FileConfig = toml::from_str(&format!(
            r#"
            [[zone]]
            name = "A"
            {secs}

            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#
        ))
        .unwrap();
        load_raw(raw)
    }

    #[test]
    fn the_seek_interval_defaults_to_ten_seconds_and_takes_one_to_sixty() {
        assert_eq!(
            seek_interval_config("").unwrap().zones[0].seek_interval_secs,
            10
        );
        for secs in [1, 30, 60] {
            let config = seek_interval_config(&format!("seek_interval_secs = {secs}")).unwrap();
            assert_eq!(config.zones[0].seek_interval_secs, secs);
        }
        for secs in [0, 61] {
            let err = seek_interval_config(&format!("seek_interval_secs = {secs}"))
                .expect_err("out of range");
            assert!(format!("{err:#}").contains("seek_interval_secs"), "{err:#}");
        }
    }

    #[test]
    fn presence_valid_schedule() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "A"
            [zone.presence]
            auto_off_delay = 900
            default_source = "radio:0"
            [[zone.presence.schedule]]
            from = "06:00"
            to = "09:00"
            source = "radio:0"
            [[zone.presence.schedule]]
            from = "09:00"
            to = "22:00"
            source = "playlist:abc123"

            [[radio]]
            name = "Test"
            url = "http://example.com/stream"

            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#,
        )
        .unwrap();
        assert!(load_raw(raw).is_ok());
    }

    #[test]
    fn presence_rejects_invalid_time() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "A"
            [zone.presence]
            [[zone.presence.schedule]]
            from = "25:00"
            to = "23:00"
            source = "none"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#,
        )
        .unwrap();
        let err = load_raw(raw).unwrap_err().to_string();
        assert!(
            err.contains("hour") || err.contains("25"),
            "expected hour error, got: {err}"
        );
    }

    #[test]
    fn presence_rejects_from_after_to() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "A"
            [zone.presence]
            [[zone.presence.schedule]]
            from = "18:00"
            to = "06:00"
            source = "none"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#,
        )
        .unwrap();
        assert!(
            load_raw(raw)
                .unwrap_err()
                .to_string()
                .contains("must be before")
        );
    }

    #[test]
    fn presence_rejects_overlapping_schedule() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "A"
            [zone.presence]
            [[zone.presence.schedule]]
            from = "06:00"
            to = "12:00"
            source = "none"
            [[zone.presence.schedule]]
            from = "10:00"
            to = "18:00"
            source = "none"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#,
        )
        .unwrap();
        assert!(load_raw(raw).unwrap_err().to_string().contains("overlaps"));
    }

    #[test]
    fn presence_rejects_invalid_radio_index() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "A"
            [zone.presence]
            default_source = "radio:5"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#,
        )
        .unwrap();
        assert!(
            load_raw(raw)
                .unwrap_err()
                .to_string()
                .contains("out of range")
        );
    }

    #[test]
    fn presence_rejects_invalid_source_format() {
        let result: Result<FileConfig, _> = toml::from_str(
            r#"
            [[zone]]
            name = "A"
            [zone.presence]
            default_source = "spotify:abc"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#,
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("invalid presence source")
        );
    }

    #[test]
    fn rejects_duplicate_zone_names() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "A"
            [[zone]]
            name = "A"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#,
        )
        .unwrap();
        assert!(
            load_raw(raw)
                .unwrap_err()
                .to_string()
                .contains("Duplicate zone name")
        );
    }

    #[test]
    fn rejects_duplicate_client_macs() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "A"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:01"
            zone = "A"
            [[client]]
            name = "Y"
            mac = "00:00:00:00:00:01"
            zone = "A"
        "#,
        )
        .unwrap();
        assert!(
            load_raw(raw)
                .unwrap_err()
                .to_string()
                .contains("Duplicate client MAC address")
        );
    }

    #[test]
    fn rejects_invalid_mac_format() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "A"
            [[client]]
            name = "X"
            mac = "not-a-mac"
            zone = "A"
        "#,
        )
        .unwrap();
        assert!(
            load_raw(raw)
                .unwrap_err()
                .to_string()
                .contains("Invalid MAC address format")
        );
    }

    #[test]
    fn rejects_invalid_knx_ga() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "A"
            knx = { play = "32/0/0" }

            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#,
        )
        .unwrap();
        let err = format!("{:?}", load_raw(raw).unwrap_err());
        assert!(
            err.contains("Main group must be 0-31"),
            "Expected 'Main group must be 0-31' in error, got: {err}",
        );
    }

    #[test]
    fn accepts_valid_knx_ga_2level() {
        let raw: FileConfig = toml::from_str(
            r#"
            [[zone]]
            name = "A"
            [zone.knx]
            play = "1/2047"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#,
        )
        .unwrap();
        assert!(load_raw(raw).is_ok());
    }

    fn zone_with_ga(ga: &str) -> FileConfig {
        toml::from_str(&format!(
            r#"
            [[zone]]
            name = "A"
            [zone.knx]
            play = "{ga}"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#
        ))
        .unwrap()
    }

    #[test]
    fn rejects_one_level_knx_ga_with_a_clear_message() {
        let err = format!("{:#}", load_raw(zone_with_ga("2049")).unwrap_err());
        assert!(
            err.contains("a single number is not supported"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn rejects_malformed_knx_ga() {
        for bad in ["1/8/0", "1/0/256", "1/2048", "a/b/c", "1/0/0/0", ""] {
            assert!(load_raw(zone_with_ga(bad)).is_err(), "{bad:?} accepted");
        }
    }

    #[test]
    fn validates_the_global_knx_addresses() {
        let toml = |key: &str, ga: &str| {
            let raw: FileConfig = toml::from_str(&format!(
                r#"
                [knx]
                role = "client"
                url = "udp://127.0.0.1:3671"
                {key} = "{ga}"

                [[zone]]
                name = "A"
                [[client]]
                name = "X"
                mac = "00:00:00:00:00:00"
                zone = "A"
            "#
            ))
            .unwrap();
            load_raw(raw)
        };
        assert!(toml("all_stop", "0/0/1").is_ok());
        assert!(toml("knx_time", "0/1").is_ok());
        let err = format!("{:#}", toml("server_online", "40/0/1").unwrap_err());
        assert!(
            err.contains("server_online") && err.contains("Main group must be 0-31"),
            "unexpected error: {err}"
        );
        assert!(toml("system_fault", "x").is_err());
    }

    #[test]
    fn knx_table_from_the_command_line_has_the_toml_defaults() {
        // `--knx-device` and `--knx-sync-system-clock` create the table with `Default`.
        let from_toml: KnxConfig = toml::from_str("role = \"device\"").unwrap();
        assert_eq!(
            KnxConfig::default().heartbeat_minutes,
            from_toml.heartbeat_minutes
        );
        assert_eq!(KnxConfig::default().heartbeat_minutes, 5);
    }

    fn knx_client(url: &str) -> FileConfig {
        toml::from_str(&format!(
            r#"
            [knx]
            role = "client"
            url = "{url}"
            [[zone]]
            name = "A"
            [[client]]
            name = "X"
            mac = "00:00:00:00:00:00"
            zone = "A"
        "#
        ))
        .unwrap()
    }

    #[test]
    fn knx_client_url_is_checked_when_the_config_loads() {
        for ok in [
            "udp://192.168.1.50:3671",
            "tunnel://gateway.local:3671",
            "router://224.0.23.12:3671",
            "tunnel://[::1]:3671",
        ] {
            assert!(load_raw(knx_client(ok)).is_ok(), "{ok}");
        }
        for (bad, why) in [
            ("192.168.1.50:3671", "'://'"),
            ("tcp://192.168.1.50:3671", "unsupported scheme"),
            ("udp://192.168.1.50", "missing port"),
            ("udp://1.2.3.4:0", "invalid port"),
            ("udp://user@192.168.1.50:3671", "invalid host"),
            ("udp://256.1.1.1:3671", "invalid IPv4 address"),
        ] {
            let err = format!("{:#}", load_raw(knx_client(bad)).unwrap_err());
            assert!(err.contains(why), "{bad}: {err}");
        }
    }

    // ── `~` expansion, environment overrides, re-validation ──────

    fn home() -> Option<String> {
        std::env::var("HOME").ok().filter(|h| !h.is_empty())
    }

    #[test]
    fn tilde_expands_only_at_the_start() {
        let Some(home) = home() else { return };
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(
            expand_tilde("~/.cache/snapdog/tracks"),
            format!("{}/.cache/snapdog/tracks", home.trim_end_matches('/'))
        );
        assert_eq!(expand_tilde("/var/~/x"), "/var/~/x");
        assert_eq!(expand_tilde("~other/x"), "~other/x");
        assert_eq!(expand_tilde("relative/path"), "relative/path");
    }

    #[test]
    fn a_leftover_literal_tilde_path_is_reported() {
        let Some(home) = home() else { return };
        let toml = "[system]\nstate_dir = \"~/state\"\nlog_file = \"/var/log/x.log\"\n\
                    [[zone]]\nname = \"A\"";
        let mut raw: FileConfig = toml::from_str(toml).unwrap();
        // The old literal directory exists: say what changed.
        let notices = expand_paths(&mut raw, &|p| p == "~/state");
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(
            notices[0].starts_with("[system].state_dir = \"~/state\" now means"),
            "{notices:?}"
        );
        assert!(
            notices[0].contains(&format!("{}/state", home.trim_end_matches('/'))),
            "{notices:?}"
        );
        assert!(notices[0].contains("move it"), "{notices:?}");
        // Nothing left behind, or no tilde at all: nothing to say.
        let mut raw: FileConfig = toml::from_str(toml).unwrap();
        assert_eq!(expand_paths(&mut raw, &|_| false), Vec::<String>::new());
        let mut raw: FileConfig = toml::from_str("[[zone]]\nname = \"A\"").unwrap();
        assert_eq!(expand_paths(&mut raw, &|_| true), Vec::<String>::new());
    }

    #[test]
    fn tilde_is_expanded_in_every_user_written_path() {
        let Some(home) = home() else { return };
        let config = load_str(
            r#"
            [system]
            state_dir = "~/state"
            log_file = "~/snapdog.log"
            [http]
            tls_cert = "~/cert.pem"
            tls_key = "~/key.pem"
            [subsonic]
            url = "http://navidrome:4533"
            username = "u"
            password = "p"
            [subsonic.cache]
            path = "~/.cache/snapdog/tracks"
            [[zone]]
            name = "A"
        "#,
        )
        .unwrap();
        let prefix = home.trim_end_matches('/');
        assert_eq!(config.system.state_dir, format!("{prefix}/state"));
        assert_eq!(
            config.system.log_file.as_deref(),
            Some(format!("{prefix}/snapdog.log").as_str())
        );
        assert_eq!(
            config.http.tls_cert.as_deref().and_then(|p| p.to_str()),
            Some(format!("{prefix}/cert.pem").as_str())
        );
        assert_eq!(
            config.subsonic.unwrap().cache.path,
            format!("{prefix}/.cache/snapdog/tracks")
        );
    }

    #[test]
    fn unparsable_http_port_variable_is_reported() {
        let mut config = load_str("[[zone]]\nname = \"A\"").unwrap();
        let before = config.http.port;
        override_http_port(&mut config, Some("not-a-port".into()));
        assert_eq!(config.http.port, before);
        assert!(
            config
                .notices
                .iter()
                .any(|n| n.message.contains("SNAPDOG_HTTP_PORT"))
        );
        override_http_port(&mut config, Some(" 8080 ".into()));
        assert_eq!(config.http.port, 8080);
        override_http_port(&mut config, None);
        assert_eq!(config.http.port, 8080);
    }

    #[test]
    fn revalidation_catches_values_set_after_loading() {
        let mut config = load_str("[[zone]]\nname = \"A\"").unwrap();
        assert!(validate(&mut config).is_ok());
        config.audio.sample_rate = 12345;
        let error = validate(&mut config).unwrap_err().to_string();
        assert!(error.contains("Unsupported sample rate"), "{error}");

        // A port collision set after loading is caught where every start checks it: by the
        // planned listeners (#505), not by `validate`.
        let mut config = load_str("[[zone]]\nname = \"A\"").unwrap();
        config.http.port = config.snapcast.streaming_port;
        let planned = crate::net::listener::planned(&config);
        assert!(crate::net::listener::check_unique(&planned).is_err());
    }

    #[test]
    fn revalidation_does_not_repeat_notices() {
        let mut config = load_str(
            "[audio]\nbit_depth = 32\n[snapcast]\ncodec = \"flac\"\n[[zone]]\nname = \"A\"",
        )
        .unwrap();
        let before = config.notices.clone();
        validate(&mut config).unwrap();
        assert_eq!(config.notices, before);
    }

    #[test]
    fn flac_clamp_is_reported_as_a_notice() {
        let config = load_str(
            "[audio]\nbit_depth = 32\n[snapcast]\ncodec = \"flac\"\n[[zone]]\nname = \"A\"",
        )
        .unwrap();
        assert_eq!(config.audio.bit_depth, 24);
        assert!(config.notices.iter().any(|n| n.message.contains("FLAC")));
    }

    #[test]
    fn an_address_that_is_not_ours_is_recognised_without_false_alarms() {
        // Loopback is always ours, as are the wildcard addresses.
        assert!(!address_is_not_local("127.0.0.1".parse().unwrap()));
        assert!(!address_is_not_local("0.0.0.0".parse().unwrap()));
        // TEST-NET-1 is reserved for documentation: no interface has it.
        assert!(address_is_not_local("192.0.2.1".parse().unwrap()));
    }

    // ── [spotify].name names the Spotify Connect device ─────────

    fn spotify_names(toml: &str) -> Vec<String> {
        load_str(toml)
            .unwrap()
            .zones
            .iter()
            .map(|z| z.spotify_name.clone())
            .collect()
    }

    fn zones(names: &[&str]) -> String {
        names.iter().fold(String::new(), |mut toml, name| {
            use std::fmt::Write;
            let _ = writeln!(toml, "[[zone]]\nname = \"{name}\"");
            toml
        })
    }

    #[test]
    fn one_zone_gets_exactly_the_spotify_name() {
        let toml = format!("[spotify]\nname = \"Home\"\n{}", zones(&["Living"]));
        assert_eq!(spotify_names(&toml), ["Home"]);
    }

    #[test]
    fn several_zones_get_the_name_as_a_prefix() {
        let toml = format!(
            "[spotify]\nname = \"Home\"\n{}",
            zones(&["Living", "Kitchen"])
        );
        assert_eq!(spotify_names(&toml), ["Home Living", "Home Kitchen"]);
    }

    #[test]
    fn a_zones_own_spotify_name_wins_over_the_global_name() {
        let toml = "[spotify]\nname = \"Home\"\n\
                    [[zone]]\nname = \"Living\"\nspotify_name = \"Sofa\"\n\
                    [[zone]]\nname = \"Kitchen\"\n";
        assert_eq!(spotify_names(toml), ["Sofa", "Home Kitchen"]);
        // One zone: the explicit name still wins.
        let toml =
            "[spotify]\nname = \"Home\"\n[[zone]]\nname = \"Living\"\nspotify_name = \"Sofa\"\n";
        assert_eq!(spotify_names(toml), ["Sofa"]);
    }

    #[test]
    fn without_a_usable_name_the_zone_name_is_the_device_name() {
        for head in [
            "",
            "[spotify]\n",
            "[spotify]\nname = \"\"\n",
            "[spotify]\nname = \"   \"\n",
        ] {
            let toml = format!("{head}{}", zones(&["Living", "Kitchen"]));
            assert_eq!(spotify_names(&toml), ["Living", "Kitchen"], "{head:?}");
        }
        let toml = format!("[spotify]\nbitrate = 160\n{}", zones(&["Living"]));
        assert_eq!(spotify_names(&toml), ["Living"]);
    }

    #[test]
    fn the_name_is_trimmed() {
        let toml = format!(
            "[spotify]\nname = \"  Home \"\n{}",
            zones(&["Living", "Kitchen"])
        );
        assert_eq!(spotify_names(&toml), ["Home Living", "Home Kitchen"]);
    }

    #[test]
    fn every_zone_keeps_its_own_stable_zeroconf_id() {
        let toml = format!(
            "[spotify]\nname = \"Home\"\n{}",
            zones(&["Living", "Kitchen", "Bath"])
        );
        let ids = |toml: &str| -> Vec<String> {
            spotify_names(toml)
                .into_iter()
                .map(|name| {
                    SpotifyConfig {
                        name,
                        bitrate: 320,
                        port: 7100,
                        zeroconf_backend: None,
                        bind: None,
                    }
                    .device_id()
                })
                .collect()
        };
        let first = ids(&toml);
        let distinct: std::collections::BTreeSet<_> = first.iter().collect();
        assert_eq!(distinct.len(), 3, "{first:?}");
        assert_eq!(first, ids(&toml), "the same names give the same ids");
    }

    #[test]
    fn spotify_name_notices_say_what_the_name_does() {
        let text = |toml: &str| -> Vec<String> {
            load_str(toml)
                .unwrap()
                .notices
                .into_iter()
                .filter(|n| n.message.contains("[spotify].name"))
                .map(|n| n.message)
                .collect()
        };
        // Takes effect for the only zone: nothing to say.
        let silent = |toml: String| assert_eq!(text(&toml), Vec::<String>::new());
        silent(format!("[spotify]\nname = \"Home\"\n{}", zones(&["A"])));
        // No name: nothing to say.
        silent(format!("[spotify]\n{}", zones(&["A", "B"])));
        // Several zones: the prefix, with the resulting names, in one line.
        let prefix = text(&format!(
            "[spotify]\nname = \"Home\"\n{}",
            zones(&["A", "B"])
        ));
        assert_eq!(prefix.len(), 1, "{prefix:?}");
        assert!(prefix[0].contains("is a prefix"), "{prefix:?}");
        assert!(prefix[0].contains("Home A, Home B"), "{prefix:?}");
        // Every zone has its own name: the setting does nothing.
        let none = text(
            "[spotify]\nname = \"Home\"\n\
             [[zone]]\nname = \"A\"\nspotify_name = \"X\"\n\
             [[zone]]\nname = \"B\"\nspotify_name = \"Y\"\n",
        );
        assert_eq!(none.len(), 1, "{none:?}");
        assert!(none[0].contains("has no effect"), "{none:?}");
    }

    #[test]
    fn two_zones_with_the_same_spotify_name_are_reported() {
        let config = load_str(
            "[[zone]]\nname = \"A\"\nspotify_name = \"Same\"\n\
             [[zone]]\nname = \"B\"\nspotify_name = \"Same\"\n",
        )
        .unwrap();
        let hits: Vec<_> = config
            .notices
            .iter()
            .filter(|n| n.message.contains("same Spotify device name"))
            .collect();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].message.contains("\"Same\" (zones A, B)"));
        assert_eq!(hits[0].level, NoticeLevel::Warn);
        // The global prefix cannot cause it, zone names are unique.
        let ok = load_str(&format!(
            "[spotify]\nname = \"Home\"\n{}",
            zones(&["A", "B"])
        ))
        .unwrap();
        assert!(
            !ok.notices
                .iter()
                .any(|n| n.message.contains("same Spotify"))
        );
    }

    #[test]
    fn channel_count_is_limited_to_one_through_eight() {
        let with = |channels: u8| {
            load_str(&format!(
                "[audio]\nchannels = {channels}\n[[zone]]\nname = \"A\""
            ))
        };
        assert!(with(1).is_ok());
        assert!(with(8).is_ok());
        for bad in [0, 9, 16] {
            let error = with(bad).unwrap_err().to_string();
            assert!(
                error.contains(&format!("Unsupported number of channels: {bad}")),
                "{error}"
            );
        }
    }

    #[test]
    fn out_of_range_client_volumes_are_reported_as_clamped() {
        let config = load_str(
            "[[zone]]\nname = \"A\"\n[[client]]\nname = \"K\"\nmac = \"02:42:ac:11:00:10\"\n\
             zone = \"A\"\nmax_volume = 120\ndefault_volume = -5\n",
        )
        .unwrap();
        assert_eq!(config.clients[0].max_volume, 100);
        assert_eq!(config.clients[0].default_volume, 0);
        let messages: Vec<&str> = config.notices.iter().map(|n| n.message.as_str()).collect();
        assert!(
            messages.contains(&"Client 'K': max_volume 120 exceeds 100, using 100"),
            "{messages:?}"
        );
        assert!(
            messages.contains(&"Client 'K': default_volume -5 is below 0, using 0"),
            "{messages:?}"
        );
        // In range: nothing to report.
        let quiet = load_str(
            "[[zone]]\nname = \"A\"\n[[client]]\nname = \"K\"\nmac = \"02:42:ac:11:00:10\"\nzone = \"A\"\n",
        )
        .unwrap();
        assert!(!quiet.notices.iter().any(|n| n.message.contains("volume")));
    }

    #[test]
    fn error_text_of_a_bad_value_is_the_bare_message() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("snapdog.toml");
        std::fs::write(
            &path,
            "[audio]\nsample_rate = 12345\n[[zone]]\nname = \"A\"",
        )
        .unwrap();
        let error = load(&path).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("Unsupported sample rate: 12345"),
            "{error:#}"
        );

        std::fs::write(&path, "[[zone]]\nname = ").unwrap();
        let error = load(&path).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("Failed to parse {}", path.display())
        );

        let error = load(&dir.path().join("missing.toml")).unwrap_err();
        assert!(error.to_string().starts_with("Failed to read"), "{error:#}");
    }

    #[test]
    fn unknown_keys_helper_lists_stale_keys() {
        let keys =
            unknown_keys("[snapcast]\nbogus = 1\n[[zone]]\nname = \"A\"\nnope = true").unwrap();
        assert_eq!(keys, ["snapcast.bogus", "zone[0].nope"]);
    }

    fn config_with_radios(radios: bool) -> AppConfig {
        let radio = if radios {
            "[[radio]]\nname = \"Test\"\nurl = \"http://example.com/stream\"\n"
        } else {
            ""
        };
        let raw: FileConfig = toml::from_str(&format!("{}\n{radio}", minimal_toml())).unwrap();
        load_raw(raw).unwrap()
    }

    /// MED-M1-A1: the indices shift when radios are configured, the `playlist_id` values do not.
    #[test]
    fn playlist_ids_stay_while_indices_shift() {
        let subsonic = ["42", "7"];
        let with = config_with_radios(true);
        let without = config_with_radios(false);

        assert_eq!(
            with.playlist_index_by_id("snapdog:radio", &subsonic),
            Some(0)
        );
        assert_eq!(with.playlist_index_by_id("subsonic:42", &subsonic), Some(1));
        assert_eq!(with.playlist_index_by_id("subsonic:7", &subsonic), Some(2));

        assert_eq!(
            without.playlist_index_by_id("snapdog:radio", &subsonic),
            None
        );
        assert_eq!(
            without.playlist_index_by_id("subsonic:42", &subsonic),
            Some(0)
        );
        assert_eq!(
            without.playlist_index_by_id("subsonic:7", &subsonic),
            Some(1)
        );
    }

    /// A bare Subsonic id or an index is never taken for a `playlist_id`.
    #[test]
    fn playlist_id_needs_its_prefix_and_an_existing_playlist() {
        let subsonic = ["42"];
        let c = config_with_radios(true);
        for bad in [
            "42",
            "1",
            "subsonic:",
            "subsonic:43",
            "other:42",
            "SUBSONIC:42",
            "",
        ] {
            assert_eq!(c.playlist_index_by_id(bad, &subsonic), None, "{bad:?}");
        }
        assert_eq!(subsonic_playlist_id("42"), "subsonic:42");
    }
}

#[cfg(test)]
mod bind_tests {
    use super::*;

    const ZONE: &str = "[[zone]]\nname = \"A\"\n";
    const KNX_DEVICE: &str = "[knx]\nrole = \"device\"\nindividual_address = \"1.1.100\"\n";

    fn load(toml: &str) -> AppConfig {
        load_str(&format!("{toml}\n{ZONE}")).unwrap()
    }

    fn ip(text: &str) -> std::net::IpAddr {
        text.parse().unwrap()
    }

    fn warned(config: &AppConfig, needle: &str) -> bool {
        config
            .notices
            .iter()
            .any(|n| n.level == NoticeLevel::Warn && n.message.contains(needle))
    }

    #[test]
    fn without_any_bind_every_service_keeps_its_own_default() {
        let config = load(KNX_DEVICE);
        assert_eq!(config.http.bind, Vec::<String>::new());
        assert_eq!(config.http.bind_addresses(), ["::"]);
        assert_eq!(config.airplay.bind, None);
        assert_eq!(config.snapcast.streaming_bind, None);
        assert_eq!(config.knx.unwrap().bind, None);
    }

    #[test]
    fn network_bind_is_the_default_of_every_service() {
        let config = load(&format!("[network]\nbind = [\"10.0.0.5\"]\n{KNX_DEVICE}"));
        assert_eq!(config.http.bind, ["10.0.0.5"]);
        assert_eq!(config.airplay.bind, Some(vec![ip("10.0.0.5")]));
        assert_eq!(config.snapcast.streaming_bind, Some(ip("10.0.0.5")));
        assert_eq!(config.knx.unwrap().bind, Some(ip("10.0.0.5")));
    }

    #[test]
    fn a_service_key_wins_over_network_bind() {
        let config = load(&format!(
            "[network]\nbind = [\"10.0.0.5\"]\n[http]\nbind = \"127.0.0.1\"\n[airplay]\nbind = [\"10.0.0.6\"]\n\
             [snapcast]\nstreaming_bind = \"10.0.0.7\"\n{KNX_DEVICE}bind = \"10.0.0.8\"\n"
        ));
        assert_eq!(config.http.bind, ["127.0.0.1"]);
        assert_eq!(config.airplay.bind, Some(vec![ip("10.0.0.6")]));
        assert_eq!(config.snapcast.streaming_bind, Some(ip("10.0.0.7")));
        assert_eq!(config.knx.unwrap().bind, Some(ip("10.0.0.8")));
    }

    #[test]
    fn several_network_addresses_reach_the_services_that_take_a_list() {
        let config = load("[network]\nbind = [\"10.0.0.5\", \"10.0.1.5\"]\n");
        assert_eq!(config.http.bind, ["10.0.0.5", "10.0.1.5"]);
        assert_eq!(
            config.airplay.bind,
            Some(vec![ip("10.0.0.5"), ip("10.0.1.5")])
        );
    }

    #[test]
    fn a_single_address_service_never_takes_the_first_of_several() {
        let config = load(&format!(
            "[network]\nbind = [\"10.0.0.5\", \"10.0.1.5\"]\n{KNX_DEVICE}"
        ));
        assert_eq!(config.snapcast.streaming_bind, None);
        assert_eq!(config.knx.as_ref().unwrap().bind, None);
        assert!(warned(&config, "Snapcast streaming listens on exactly one"));
        assert!(warned(
            &config,
            "The KNX device server listens on exactly one"
        ));
        assert!(warned(&config, "[snapcast].streaming_bind"));
        // A service that chose its own address has nothing to warn about.
        let config = load(
            "[network]\nbind = [\"10.0.0.5\", \"10.0.1.5\"]\n[snapcast]\nstreaming_bind = \"10.0.0.5\"\n",
        );
        assert!(!warned(&config, "Snapcast streaming"));
    }

    #[test]
    fn http_bind_takes_a_string_or_a_list() {
        assert_eq!(
            load("[http]\nbind = \"127.0.0.1\"").http.bind,
            ["127.0.0.1"]
        );
        assert_eq!(
            load("[http]\nbind = [\"127.0.0.1\", \"::1\"]").http.bind,
            ["127.0.0.1", "::1"]
        );
        let error = load_str(&format!("[http]\nbind = 5\n{ZONE}")).unwrap_err();
        assert!(format!("{error:#}").contains("bind"), "{error:#}");
    }

    #[test]
    fn a_single_address_key_with_a_list_is_an_error_that_says_so() {
        let error = load_str(&format!(
            "[snapcast]\nstreaming_bind = [\"10.0.0.5\", \"10.0.1.5\"]\n{ZONE}"
        ))
        .unwrap_err();
        let text = format!("{error:#}");
        assert!(
            text.contains("exactly one address") && text.contains('2'),
            "{text}"
        );
        // A list of one is fine, so is the plain string.
        let config = load("[snapcast]\nstreaming_bind = [\"10.0.0.5\"]\n");
        assert_eq!(config.snapcast.streaming_bind, Some(ip("10.0.0.5")));
    }

    #[test]
    fn knx_bind_must_be_an_ipv4_address_and_network_bind_is_skipped_when_it_is_not() {
        let error = load_str(&format!("{KNX_DEVICE}bind = \"::1\"\n{ZONE}")).unwrap_err();
        assert!(
            format!("{error:#}").contains("must be an IPv4 address"),
            "{error:#}"
        );

        let config = load(&format!("[network]\nbind = [\"::1\"]\n{KNX_DEVICE}"));
        assert_eq!(config.knx.as_ref().unwrap().bind, None);
        assert!(warned(&config, "IPv6 address"));
        assert_eq!(config.http.bind, ["::1"]);
    }

    #[test]
    fn knx_client_mode_has_no_bind_to_resolve() {
        let config = load(
            "[network]\nbind = [\"10.0.0.5\"]\n[knx]\nrole = \"client\"\nurl = \"udp://192.168.1.50:3671\"\n",
        );
        assert_eq!(config.knx.unwrap().bind, None);
    }

    #[test]
    fn a_hostname_is_no_network_bind() {
        let error = load_str(&format!("[network]\nbind = [\"localhost\"]\n{ZONE}")).unwrap_err();
        assert!(
            format!("{error:#}").to_lowercase().contains("ip"),
            "{error:#}"
        );
    }

    #[test]
    fn the_plan_follows_the_resolved_addresses() {
        let config = load("[network]\nbind = [\"127.0.0.1\"]\n");
        let plan = crate::net::listener::planned(&config);
        let of = |service: &str| {
            plan.iter()
                .filter(|l| l.service.starts_with(service))
                .map(|l| l.addr.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(of("HTTP API"), ["127.0.0.1:5555"]);
        assert_eq!(of("Snapcast streaming"), ["127.0.0.1:1704"]);
        assert_eq!(of("AirPlay zone 1"), ["127.0.0.1:7001"]);
    }
}

#[cfg(test)]
mod interface_bind_tests {
    use super::interfaces::{Interface, InterfaceTable, with_table};
    use super::*;

    const ZONE: &str = "[[zone]]\nname = \"A\"\n";
    const KNX_DEVICE: &str = "[knx]\nrole = \"device\"\nindividual_address = \"1.1.100\"\n";

    fn ip(text: &str) -> std::net::IpAddr {
        text.parse().unwrap()
    }

    fn host() -> InterfaceTable {
        InterfaceTable::new(vec![
            Interface {
                name: "eth0".into(),
                addrs: vec![ip("192.168.1.10"), ip("fd00::10"), ip("fe80::1")],
            },
            Interface {
                name: "eth1".into(),
                addrs: vec![ip("10.0.0.5"), ip("10.0.0.6")],
            },
        ])
    }

    fn load(toml: &str) -> Result<AppConfig> {
        with_table(host(), || load_str(&format!("{toml}\n{ZONE}")))
    }

    fn error_of(toml: &str) -> String {
        match load(toml) {
            Ok(_) => panic!("the configuration should not load"),
            Err(e) => format!("{e:#}"),
        }
    }

    #[test]
    fn network_bind_by_name_reaches_every_service() {
        let config = load(&format!("[network]\nbind = \"eth0\"\n{KNX_DEVICE}")).unwrap();
        assert_eq!(config.http.bind, ["192.168.1.10", "fd00::10"]);
        assert_eq!(
            config.airplay.bind,
            Some(vec![ip("192.168.1.10"), ip("fd00::10")])
        );
        // Two addresses, so the services that take one keep their default and say so.
        assert_eq!(config.snapcast.streaming_bind, None);
        assert!(
            config
                .notices
                .iter()
                .any(|n| n.message.contains("exactly one"))
        );
    }

    #[test]
    fn a_service_key_takes_a_name_next_to_addresses() {
        let config = load(
            "[http]\nbind = [\"eth1\", \"127.0.0.1\"]\n[airplay]\nbind = [\"eth0\", \"10.9.9.9\"]\n",
        )
        .unwrap();
        assert_eq!(config.http.bind, ["10.0.0.5", "10.0.0.6", "127.0.0.1"]);
        assert_eq!(
            config.airplay.bind,
            Some(vec![ip("192.168.1.10"), ip("fd00::10"), ip("10.9.9.9")])
        );
    }

    #[test]
    fn loopback_is_both_loopback_addresses() {
        let config = load("[http]\nbind = \"loopback\"\n").unwrap();
        assert_eq!(config.http.bind, ["127.0.0.1", "::1"]);
    }

    #[test]
    fn the_single_address_services_take_an_interface_with_one_ipv4_address() {
        let config = load(&format!(
            "[snapcast]\nstreaming_bind = \"eth0\"\n{KNX_DEVICE}bind = \"eth0\"\n"
        ))
        .unwrap();
        assert_eq!(config.snapcast.streaming_bind, Some(ip("192.168.1.10")));
        assert_eq!(config.knx.unwrap().bind, Some(ip("192.168.1.10")));
    }

    #[test]
    fn network_bind_with_one_ipv4_interface_reaches_the_single_address_services() {
        let config = load(&format!("[network]\nbind = \"loopback\"\n{KNX_DEVICE}")).unwrap();
        // loopback is two addresses, so the single-address services keep their default.
        assert_eq!(config.snapcast.streaming_bind, None);
        assert_eq!(config.http.bind, ["127.0.0.1", "::1"]);
    }

    #[test]
    fn an_interface_with_two_ipv4_addresses_names_the_line_to_write() {
        let error = error_of("[snapcast]\nstreaming_bind = \"eth1\"\n");
        assert!(error.contains("exactly one address"), "{error}");
        assert!(error.contains("10.0.0.5, 10.0.0.6"), "{error}");
        assert!(error.contains("for example \"10.0.0.5\""), "{error}");
    }

    #[test]
    fn an_unknown_name_stops_the_load_and_lists_the_interfaces() {
        for toml in [
            "[network]\nbind = [\"eht0\"]\n",
            "[airplay]\nbind = \"eht0\"\n",
            "[snapcast]\nstreaming_bind = \"eht0\"\n",
        ] {
            let error = error_of(toml);
            assert!(error.contains("\"eht0\""), "{error}");
            assert!(
                error.contains("Interfaces found: eth0 (192.168.1.10"),
                "{error}"
            );
        }
    }

    #[test]
    fn an_http_host_name_that_is_no_interface_is_left_to_the_bind() {
        let config = load("[http]\nbind = \"localhost\"\n").unwrap();
        assert_eq!(config.http.bind, ["localhost"]);
    }

    #[test]
    fn addresses_still_work_as_they_did() {
        let config = load("[network]\nbind = [\"10.0.0.5\"]\n[http]\nbind = \"::\"\n").unwrap();
        assert_eq!(config.http.bind, ["::"]);
        assert_eq!(config.snapcast.streaming_bind, Some(ip("10.0.0.5")));
    }

    fn scope_of(toml: &str) -> Option<Vec<std::net::IpAddr>> {
        load(toml).unwrap().mdns_scope()
    }

    #[test]
    fn the_announcement_is_not_limited_without_a_bind() {
        assert_eq!(scope_of(""), None);
        assert_eq!(scope_of("[http]\nbind = \"0.0.0.0\"\n"), None);
        assert_eq!(scope_of("[http]\nbind = [\"eth0\", \"::\"]\n"), None);
    }

    #[test]
    fn the_announcement_follows_the_http_bind() {
        assert_eq!(
            scope_of("[network]\nbind = \"eth0\"\n"),
            Some(vec![ip("192.168.1.10"), ip("fd00::10")])
        );
        assert_eq!(
            scope_of("[http]\nbind = [\"127.0.0.1\", \"eth1\"]\n"),
            Some(vec![ip("10.0.0.5"), ip("10.0.0.6"), ip("127.0.0.1")])
        );
    }

    #[test]
    fn a_host_name_that_is_not_an_address_leaves_the_announcement_unlimited() {
        assert_eq!(scope_of("[http]\nbind = \"somehost\"\n"), None);
        assert_eq!(
            scope_of("[http]\nbind = \"localhost\"\n"),
            Some(vec![ip("127.0.0.1")])
        );
    }

    #[test]
    fn the_snapcast_announcement_widens_the_scope_to_where_the_stream_listens() {
        let on = "[mdns]\nadvertise_snapcast = true\n";
        // Stream on all interfaces: announcing it on a subset would be wrong the other way.
        assert_eq!(scope_of(&format!("[http]\nbind = \"eth0\"\n{on}")), None);
        assert_eq!(
            scope_of(&format!(
                "[http]\nbind = \"192.168.1.10\"\n[snapcast]\nstreaming_bind = \"10.0.0.5\"\n{on}"
            )),
            Some(vec![ip("10.0.0.5"), ip("192.168.1.10")])
        );
    }

    #[test]
    fn the_listener_table_says_which_entry_an_address_came_from() {
        let config =
            load("[network]\nbind = \"eth1\"\n[http]\nbind = [\"eth0\", \"127.0.0.1\"]\n").unwrap();
        let rows = crate::net::listener::table_from(&config, &[]);
        let via = |addr: &str| {
            rows.iter()
                .find(|r| r.service == "HTTP API" && r.address == addr)
                .unwrap_or_else(|| panic!("no HTTP row for {addr}"))
                .via
                .clone()
        };
        assert_eq!(via("192.168.1.10").as_deref(), Some("eth0"));
        assert_eq!(via("fd00::10").as_deref(), Some("eth0"));
        assert_eq!(
            via("127.0.0.1"),
            None,
            "an address written as an address has no via"
        );
        let table = crate::net::listener::format_table(&rows);
        assert!(table.contains("192.168.1.10"), "{table}");
        assert!(table.contains("(via eth0)"), "{table}");
    }

    #[test]
    fn loopback_is_named_as_the_origin() {
        let config = load("[http]\nbind = \"loopback\"\n").unwrap();
        let rows = crate::net::listener::table_from(&config, &[]);
        let http: Vec<_> = rows.iter().filter(|r| r.service == "HTTP API").collect();
        assert_eq!(http.len(), 2);
        assert!(http.iter().all(|r| r.via.as_deref() == Some("loopback")));
    }
}

#[cfg(test)]
mod gap_tests {
    //! #505: values the configuration used to accept and then ignore or misreport.
    use super::*;

    const ZONES: &str = "[[zone]]\nname = \"Ground Floor\"\n[[zone]]\nname = \"Garden\"\n";

    fn load(toml: &str) -> AppConfig {
        load_str(&format!("{toml}\n{ZONES}")).unwrap()
    }

    fn has_notice(config: &AppConfig, needle: &str) -> bool {
        config.notices.iter().any(|n| n.message.contains(needle))
    }

    #[test]
    fn an_unknown_default_zone_is_reported() {
        let wrong_case = load("[snapcast]\ndefault_zone = \"garden\"\n");
        assert!(has_notice(
            &wrong_case,
            "default_zone = \"garden\" names no zone"
        ));
        let known = load("[snapcast]\ndefault_zone = \"Garden\"\n");
        assert!(!has_notice(&known, "default_zone"));
    }

    #[test]
    fn an_unsupported_spotify_bitrate_is_reported() {
        let c = load("[spotify]\nbitrate = 128\n");
        assert!(has_notice(&c, "[spotify].bitrate = 128 is not supported"));
        assert!(!has_notice(&load("[spotify]\nbitrate = 160\n"), "bitrate"));
    }

    #[test]
    fn a_fade_above_the_maximum_is_clamped_with_a_notice() {
        let c = load("[audio]\nzone_switch_fade_ms = 5000\n");
        assert_eq!(c.audio.zone_switch_fade_ms, MAX_FADE_MS);
        assert!(has_notice(&c, "[audio].zone_switch_fade_ms = 5000"));
        assert!(!has_notice(
            &load("[audio]\nsource_switch_fade_ms = 1000\n"),
            "fade"
        ));
    }

    #[test]
    fn a_schedule_ending_at_24_00_covers_23_59() {
        assert_eq!(parse_time("24:00").unwrap(), 1440);
        assert!(parse_time("24:01").is_err());
        assert!(parse_time("25:00").is_err());
        let c = load(
            "[[zone]]\nname = \"Night\"\n[zone.presence]\n\
             [[zone.presence.schedule]]\nfrom = \"22:00\"\nto = \"24:00\"\nsource = \"none\"\n\
             [[zone.presence.schedule]]\nfrom = \"00:00\"\nto = \"06:00\"\nsource = \"none\"\n",
        );
        let schedule = &c.zones[0].presence.as_ref().unwrap().schedule;
        let covers = |minute: u16| {
            schedule.iter().any(|e| {
                (parse_time(&e.from).unwrap()..parse_time(&e.to).unwrap()).contains(&minute)
            })
        };
        assert!(covers(23 * 60 + 59));
        assert!(covers(0));
        // 24:00 is the end of the day, never a start.
        assert!(
            load_str(&format!(
                "[[zone]]\nname = \"N\"\n[zone.presence]\n[[zone.presence.schedule]]\n\
                 from = \"24:00\"\nto = \"24:00\"\nsource = \"none\"\n{ZONES}"
            ))
            .is_err()
        );
    }

    #[test]
    fn equal_ports_on_different_addresses_are_allowed() {
        let c = load(
            "[http]\nbind = \"127.0.0.1\"\nport = 1780\n\
             [snapcast]\nstreaming_bind = \"127.0.0.2\"\nstreaming_port = 1780\n",
        );
        let planned = crate::net::listener::planned(&c);
        crate::net::listener::check_unique(&planned).expect("different addresses");
        let overlapping = load("[http]\nport = 1780\n[snapcast]\nstreaming_port = 1780\n");
        let planned = crate::net::listener::planned(&overlapping);
        assert!(crate::net::listener::check_unique(&planned).is_err());
    }

    #[test]
    fn tilde_is_expanded_in_the_mqtt_file_keys() {
        let Some(home) = std::env::var("HOME").ok().filter(|h| !h.is_empty()) else {
            return;
        };
        let mut raw: FileConfig = toml::from_str(
            "[mqtt]\nbroker = \"mqtts://broker:8883\"\npassword_file = \"~/pw\"\n\
             ca_file = \"~/ca.pem\"\nclient_cert = \"~/c.pem\"\nclient_key = \"~/k.pem\"\n",
        )
        .unwrap();
        expand_paths(&mut raw, &|_| false);
        let mqtt = raw.mqtt.unwrap();
        let home = home.trim_end_matches('/');
        for (path, name) in [
            (mqtt.password_file, "pw"),
            (mqtt.ca_file, "ca.pem"),
            (mqtt.client_cert, "c.pem"),
            (mqtt.client_key, "k.pem"),
        ] {
            assert_eq!(
                path.unwrap(),
                std::path::PathBuf::from(format!("{home}/{name}"))
            );
        }
    }

    #[test]
    fn the_airplay_password_is_kept_out_of_debug_output() {
        let c = load("[airplay]\npassword = \"hunter2-airplay\"\n");
        assert_eq!(
            c.airplay.password.as_ref().map(SecretString::as_str),
            Some("hunter2-airplay")
        );
        assert!(!format!("{c:?}").contains("hunter2-airplay"));
    }
}

#[cfg(test)]
mod cli_override_tests {
    //! The command line goes through [`load_with_overrides`], the entry point `main` uses.
    use super::interfaces::{Interface, InterfaceTable, with_table};
    use super::*;
    use std::io::Write;

    const ZONE: &str = "[[zone]]\nname = \"A\"\n";

    fn host() -> InterfaceTable {
        InterfaceTable::new(vec![Interface {
            name: "eth0".into(),
            addrs: vec!["192.168.1.10".parse().unwrap()],
        }])
    }

    fn load(toml: &str, overrides: &Overrides) -> Result<AppConfig> {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        write!(file, "{ZONE}{toml}").unwrap();
        with_table(host(), || load_with_overrides(Some(file.path()), overrides))
    }

    fn device() -> Overrides {
        Overrides {
            knx_device: Some(DEFAULT_KNX_DEVICE_ADDRESS.into()),
            ..Overrides::default()
        }
    }

    #[test]
    fn knx_device_from_the_command_line_inherits_the_network_bind() {
        let config = load("[network]\nbind = \"eth0\"\n", &device()).unwrap();
        let knx = config.knx.unwrap();
        assert_eq!(knx.role, KnxRole::Device);
        assert_eq!(knx.bind, Some("192.168.1.10".parse().unwrap()));
    }

    #[test]
    fn knx_device_switches_a_section_without_url_to_device_mode() {
        let file = "[knx]\n";
        let without_flag = load(file, &Overrides::default()).unwrap_err();
        assert!(format!("{without_flag:#}").contains("requires 'url'"));
        let config = load(file, &device()).unwrap();
        assert_eq!(config.knx.unwrap().role, KnxRole::Device);
    }

    #[test]
    fn knx_device_flag_does_not_override_toml_group_address_exclusivity() {
        let file = "[knx]\n[zone.knx]\nvolume = \"1/1/1\"\n";
        let error = load(file, &device()).unwrap_err();
        assert!(format!("{error:#}").contains("cannot be combined with TOML group addresses"));
    }

    #[test]
    fn bind_from_the_command_line_resolves_names_like_the_file_key() {
        let by_name = Overrides {
            bind: vec!["eth0".into()],
            ..Overrides::default()
        };
        assert_eq!(load("", &by_name).unwrap().http.bind, ["192.168.1.10"]);
        let loopback = Overrides {
            bind: vec!["loopback".into()],
            ..Overrides::default()
        };
        let config = load("", &loopback).unwrap();
        assert_ne!(config.http.bind, Vec::<String>::new());
        assert!(config.http.bind.iter().all(|a| {
            a.parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        }));
    }

    #[test]
    fn the_command_line_port_wins_over_the_file() {
        let o = Overrides {
            port: Some(8080),
            ..Overrides::default()
        };
        assert_eq!(load("[http]\nport = 7000\n", &o).unwrap().http.port, 8080);
    }

    #[test]
    fn sync_clock_without_knx_is_reported_instead_of_creating_a_client_section() {
        let o = Overrides {
            knx_sync_system_clock: true,
            ..Overrides::default()
        };
        let config = load("", &o).unwrap();
        assert!(config.knx.is_none());
        assert!(
            config
                .notices
                .iter()
                .any(|n| n.message.contains("--knx-sync-system-clock"))
        );
    }
}

#[cfg(test)]
mod single_source_tests {
    //! #506: facts that are written down once.
    use super::*;

    #[test]
    fn every_knx_key_is_validated() {
        let zone_keys: Vec<&str> = ZoneKnxAddresses::default()
            .group_addresses()
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        let client_keys: Vec<&str> = ClientKnxAddresses::default()
            .group_addresses()
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!((zone_keys.len(), client_keys.len()), (45, 11));
        for key in zone_keys {
            let toml = format!("[[zone]]\nname = \"A\"\n[zone.knx]\n{key} = \"not/a/ga/x\"\n");
            let error = format!("{:#}", load_str(&toml).unwrap_err());
            assert!(
                error.contains(key),
                "zone key {key} is not validated: {error}"
            );
        }
        for key in client_keys {
            let toml = format!(
                "[[zone]]\nname = \"A\"\n[[client]]\nname = \"C\"\nmac = \"02:42:ac:11:00:10\"\n\
                 zone = \"A\"\n[client.knx]\n{key} = \"not/a/ga/x\"\n"
            );
            let error = format!("{:#}", load_str(&toml).unwrap_err());
            assert!(
                error.contains(key),
                "client key {key} is not validated: {error}"
            );
        }
    }

    #[test]
    fn the_default_volume_and_device_address_are_defined_once() {
        assert_eq!(types::default_volume(), crate::state::DEFAULT_VOLUME);
        assert_eq!(DEFAULT_KNX_DEVICE_ADDRESS, "15.15.255");
    }
}
