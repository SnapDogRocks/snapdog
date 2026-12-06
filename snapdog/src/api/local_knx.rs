// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 Fabian Schmieder

//! Optional local KNX management socket. The private directory is its access boundary.

use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::Path;

use anyhow::{Context, Result};
use tokio::net::{UnixListener, UnixStream};

use super::{AbortOnDrop, SharedState, routes};

async fn bind_private(path: &Path, allowed_group: Option<u32>) -> Result<UnixListener> {
    anyhow::ensure!(
        path.is_absolute(),
        "KNX management socket path must be absolute"
    );
    anyhow::ensure!(
        path.file_name().is_some_and(|n| n == "knx-control.sock"),
        "invalid KNX management socket filename"
    );
    let parent = path
        .parent()
        .context("KNX management socket needs a parent directory")?;
    let metadata =
        std::fs::symlink_metadata(parent).context("cannot inspect KNX socket directory")?;
    anyhow::ensure!(
        metadata.file_type().is_dir() && !metadata.file_type().is_symlink(),
        "KNX socket directory must be a real directory"
    );
    anyhow::ensure!(
        metadata.uid() == rustix::process::geteuid().as_raw(),
        "KNX socket directory must be owned by the server user"
    );
    let (directory_mode, socket_mode) = match allowed_group {
        Some(group) => {
            anyhow::ensure!(
                metadata.gid() == group,
                "KNX socket directory has the wrong management group"
            );
            (0o710, 0o660)
        }
        None => (0o700, 0o600),
    };
    anyhow::ensure!(
        metadata.mode() & 0o777 == directory_mode,
        "KNX socket directory has unsafe permissions"
    );
    // An attacker able to rename an ancestor could replace the validated directory
    // between inspection and bind. Root-owned sticky temporary directories are safe.
    let resolved = std::fs::canonicalize(parent).context("cannot resolve KNX socket directory")?;
    for ancestor in resolved.ancestors().skip(1) {
        let entry = std::fs::metadata(ancestor).context("cannot inspect KNX socket ancestor")?;
        let uid = entry.uid();
        let mode = entry.mode();
        anyhow::ensure!(
            uid == 0 || uid == rustix::process::geteuid().as_raw(),
            "untrusted KNX socket ancestor owner"
        );
        anyhow::ensure!(
            mode & 0o022 == 0 || (uid == 0 && mode & 0o1000 != 0),
            "writable KNX socket ancestor without sticky protection"
        );
    }

    match std::fs::symlink_metadata(path) {
        Ok(existing) => {
            anyhow::ensure!(
                existing.file_type().is_socket(),
                "refusing to replace non-socket KNX management path"
            );
            match tokio::time::timeout(std::time::Duration::from_secs(1), UnixStream::connect(path))
                .await
            {
                Ok(Err(error)) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                    std::fs::remove_file(path).context("cannot remove stale KNX socket")?;
                }
                _ => anyhow::bail!("KNX management socket is active or cannot be safely checked"),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("cannot inspect KNX management socket"),
    }
    let listener = UnixListener::bind(path).context("cannot bind KNX management socket")?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(socket_mode))
        .context("cannot restrict KNX management socket")?;
    Ok(listener)
}

pub(super) async fn start_from_environment(state: SharedState) -> Result<Option<AbortOnDrop>> {
    let Some(path) = std::env::var_os("SNAPDOG_KNX_LOCAL_SOCKET") else {
        return Ok(None);
    };
    let path = std::path::PathBuf::from(path);
    let allowed_group = std::env::var("SNAPDOG_KNX_LOCAL_GROUP")
        .ok()
        .map(|value| {
            value
                .parse::<u32>()
                .context("invalid KNX local management group")
        })
        .transpose()?;
    let listener = bind_private(&path, allowed_group).await?;
    let app = routes::knx::local_router(state);
    tracing::info!(path = %path.display(), "Local KNX management socket listening");
    Ok(Some(AbortOnDrop(tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, app).await {
            tracing::error!(%error, "Local KNX management socket failed");
        }
    }))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn private_socket_rejects_unsafe_paths_and_live_listener() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.path().join("knx-control.sock");
        let listener = bind_private(&path, None).await.unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert!(bind_private(&path, None).await.is_err());
        drop(listener);
        let listener = bind_private(&path, None).await.unwrap(); // stale socket is recoverable
        drop(listener);
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"keep").unwrap();
        assert!(bind_private(&path, None).await.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"keep");
        std::fs::remove_file(&path).unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(bind_private(&path, None).await.is_err());
    }

    #[tokio::test]
    async fn group_access_is_explicit_and_never_grants_world_access() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o710)).unwrap();
        let path = dir.path().join("knx-control.sock");
        let gid = std::fs::metadata(dir.path()).unwrap().gid();
        assert!(bind_private(&path, None).await.is_err());
        assert!(
            bind_private(&path, Some(gid.wrapping_add(1)))
                .await
                .is_err()
        );
        let socket = bind_private(&path, Some(gid)).await.unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o660);
        drop(socket);
    }

    #[tokio::test]
    async fn private_socket_controls_a_real_loopback_device() {
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::sync::mpsc;

        async fn request(path: &Path, request: &str) -> (String, serde_json::Value) {
            let mut stream = UnixStream::connect(path).await.unwrap();
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut response = Vec::new();
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                stream.read_to_end(&mut response),
            )
            .await
            .unwrap()
            .unwrap();
            let split = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            (
                String::from_utf8_lossy(&response[..split]).into_owned(),
                serde_json::from_slice(&response[split + 4..]).unwrap(),
            )
        }

        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let raw: crate::config::FileConfig = toml::from_str(
            "[http]\napi_keys = ['secret-test-key']\n[knx]\nrole = 'device'\nindividual_address = '1.1.100'\nrestart_after_ets = false\n[[zone]]\nname = 'Room'\n[[radio]]\nname = 'Station'\nurl = 'https://secret-test-token@example.com/stream'\n",
        ).unwrap();
        let config = crate::config::load_raw(raw).unwrap();
        let store = crate::state::init(&config, None).unwrap();
        let (notify, _) = crate::api::ws::notification_channel();
        let (zone_tx, _zone_rx) = mpsc::channel(16);
        let (snap_tx, _snap_rx) = mpsc::channel(16);
        let mut zones = HashMap::new();
        zones.insert(1, zone_tx);
        let options = crate::knx::DeviceOptions {
            bind: Some("127.0.0.1:0".parse().unwrap()),
            interface: None,
            memory_path: Some(dir.path().join("knx-memory.bin")),
        };
        let bridge = crate::knx::start_with_options(
            &config,
            store.clone(),
            notify.clone(),
            zones.clone(),
            snap_tx.clone(),
            &options,
        )
        .await
        .unwrap();
        let state = Arc::new(crate::api::AppState {
            config,
            store,
            zone_commands: zones,
            snap_tx,
            covers: crate::state::cover::new_cache(),
            notifications: notify,
            eq_store: Arc::new(Mutex::new(crate::audio::eq::EqStore::load(
                &dir.path().join("eq.json"),
            ))),
            knx_device_control: bridge.device_control(),
            playlist_cache: Arc::new(crate::subsonic::PlaylistCache::new()),
            speaker_db: crate::spinorama::SpeakerDb::new(),
            subsonic: None,
            updater_http: crate::api::updater_http_client(),
        });
        let socket = dir.path().join("knx-control.sock");
        let listener = bind_private(&socket, None).await.unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, routes::knx::local_router(state))
                .await
                .unwrap();
        });
        let get = "GET /device-status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
        let (head, initial) = request(&socket, get).await;
        assert!(head.starts_with("HTTP/1.1 200"));
        assert_eq!(initial["individual_address"], "1.1.100");
        assert_eq!(initial["online"], true);
        assert_eq!(initial["programming_mode"], false);
        let (_, effective) = request(
            &socket,
            "GET /effective-configuration HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert_eq!(effective["zones"][0]["name"], "Room");
        assert_eq!(effective["source"], "bootstrap");
        assert_eq!(effective["mqtt_password_ignored"], false);
        assert_eq!(effective["radio_names"][0], "Station");
        assert!(!effective.to_string().contains("secret-test"));
        let (head, result) = request(&socket, "PUT /programming-mode HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntrue").await;
        assert!(head.starts_with("HTTP/1.1 200"));
        assert_eq!(result, true);
        let (_, actual) = request(&socket, get).await;
        assert_eq!(actual["programming_mode"], true);
        server.abort();
        bridge.shutdown().await;
    }
}
