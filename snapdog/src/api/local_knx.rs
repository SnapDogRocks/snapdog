// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 Fabian Schmieder

//! Optional local KNX management socket. The private directory is its access boundary.

use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::Path;

use anyhow::{Context, Result};
use tokio::net::{UnixListener, UnixStream};

use super::{AbortOnDrop, SharedState, routes};

async fn bind_private(path: &Path) -> Result<UnixListener> {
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
    anyhow::ensure!(
        metadata.mode() & 0o777 == 0o700,
        "KNX socket directory must have mode 0700"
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
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .context("cannot restrict KNX management socket")?;
    Ok(listener)
}

pub(super) async fn start_from_environment(state: SharedState) -> Result<Option<AbortOnDrop>> {
    let Some(path) = std::env::var_os("SNAPDOG_KNX_LOCAL_SOCKET") else {
        return Ok(None);
    };
    let path = std::path::PathBuf::from(path);
    let listener = bind_private(&path).await?;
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
        let listener = bind_private(&path).await.unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert!(bind_private(&path).await.is_err());
        drop(listener);
        let listener = bind_private(&path).await.unwrap(); // stale socket is recoverable
        drop(listener);
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"keep").unwrap();
        assert!(bind_private(&path).await.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"keep");
        std::fs::remove_file(&path).unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(bind_private(&path).await.is_err());
    }
}
