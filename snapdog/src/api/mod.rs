// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 Fabian Schmieder

//! REST API and WebSocket server via axum.

pub mod asyncapi;
mod auth;
#[cfg(feature = "api-docs")]
pub mod console;
pub mod error;
mod health;
#[cfg(unix)]
mod local_knx;
pub mod openapi;
mod origin;
mod routes;
pub use routes::media::run_playlist_refresh;
mod webui;
pub mod ws;

/// Cache-Control header value for immutable assets cached for 1 day.
pub(crate) const CACHE_CONTROL_1DAY: &str = "public, max-age=86400";

/// Install the process-wide rustls crypto provider (aws-lc-rs, matching reqwest's
/// client default).
///
/// Both the `ring` and `aws-lc-rs` crypto providers are present in the dependency
/// tree (via axum-server/bollard and reqwest respectively). With more than one
/// provider compiled in, rustls cannot auto-select a default, so `ServerConfig::builder()`
/// — reached through `axum_server::tls_rustls::RustlsConfig::from_pem_file` in [`serve`]
/// when `http.tls_cert`/`tls_key` are set — panics at runtime unless a default has been
/// installed first. Call this once at startup, before any TLS is set up.
///
/// Idempotent: the underlying `install_default` returns an error if a provider was
/// already installed (e.g. a second call from a test), which is intentionally ignored.
pub fn install_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

use std::collections::HashMap;
use std::hash::BuildHasher;
use std::sync::Arc;

use anyhow::Result;
use axum::Router;
use tokio::net::TcpListener;
use tower_http::compression::CompressionLayer;
use tower_http::trace::TraceLayer;

use crate::config::AppConfig;
use crate::player;
use crate::player::ZoneCommandSender;
use crate::state;

/// Shared application state accessible from all handlers.
pub struct AppState {
    /// Resolved application configuration.
    pub config: AppConfig,
    /// In-memory zone/client state store.
    pub store: state::SharedState,
    /// Command senders keyed by zone index (1-based).
    pub zone_commands: HashMap<usize, ZoneCommandSender>,
    /// Sender for Snapcast JSON-RPC commands.
    pub snap_tx: player::SnapcastCmdSender,
    /// Content-addressed cover art cache.
    pub covers: state::cover::SharedCoverCache,
    /// Broadcast sender for WebSocket notifications.
    pub notifications: ws::NotifySender,
    /// Shared parametric EQ store.
    pub eq_store: std::sync::Arc<std::sync::Mutex<crate::audio::eq::EqStore>>,
    /// KNX device control (programming mode). `None` in client mode.
    pub knx_device_control: Option<crate::knx::DeviceControlHandle>,
    /// Subsonic playlist list, shared with the zone players.
    pub playlist_cache: Arc<crate::subsonic::PlaylistCache>,
    /// Spinorama speaker profile database.
    pub speaker_db: crate::spinorama::SpeakerDb,
    /// The Subsonic client of the API routes, built once so requests share its connection
    /// pool. `None` without `[subsonic]`.
    pub subsonic: Option<crate::subsonic::SubsonicClient>,
    /// The HTTP client for the container updater sidecar.
    pub updater_http: reqwest::Client,
}

/// The HTTP client for the container updater sidecar: a short total timeout, it answers
/// from the same host.
#[must_use]
pub fn updater_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_default()
}

/// Thread-safe shared reference to [`AppState`].
pub type SharedState = Arc<AppState>;

/// Bind the HTTP listener for one `[http].bind` address and `[http].port`.
///
/// The default bind address is `::` (dual stack). A kernel with IPv6 compiled out or
/// disabled with `ipv6.disable=1` cannot create an IPv6 socket at all and the bind fails
/// with "address family not supported", which would leave the server unable to start
/// on its defaults. In that one case this falls back to `0.0.0.0` and warns. Every other
/// error, and every other configured address, is returned unchanged.
///
/// # Errors
///
/// Returns the I/O error of the bind that failed.
pub async fn bind_http_listener(bind: &str, port: u16) -> std::io::Result<TcpListener> {
    bind_with_fallback(bind, port, |addr| async move {
        let mut last = None;
        for socket_addr in tokio::net::lookup_host(addr).await? {
            match crate::net::listener::bind_tcp("HTTP API", "axum", socket_addr) {
                Ok(listener) => return TcpListener::from_std(listener),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::AddrNotAvailable,
                "the bind address resolves to no address",
            )
        }))
    })
    .await
}

/// Bind one HTTP listener per `[http].bind` address. All of them are bound before any is
/// served, and the first that fails ends the start with the address that failed.
///
/// # Errors
///
/// Returns the address that could not be bound and the I/O error of its bind.
pub async fn bind_http_listeners(
    binds: &[String],
    port: u16,
) -> Result<Vec<TcpListener>, (String, std::io::Error)> {
    let mut listeners = Vec::with_capacity(binds.len());
    for bind in binds {
        match bind_http_listener(bind, port).await {
            Ok(listener) => listeners.push(listener),
            Err(e) => return Err((bind.clone(), e)),
        }
    }
    Ok(listeners)
}

async fn bind_with_fallback<T, F, Fut>(bind: &str, port: u16, mut attempt: F) -> std::io::Result<T>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = std::io::Result<T>>,
{
    match attempt(format!("{bind}:{port}")).await {
        Err(e) if bind == "::" && ipv6_unavailable(&e) => {
            tracing::warn!(
                error = %e,
                "IPv6 is not available on this host; binding the HTTP API to 0.0.0.0 instead of ::"
            );
            attempt(format!("0.0.0.0:{port}")).await
        }
        other => other,
    }
}

/// `EAFNOSUPPORT` or `EADDRNOTAVAIL` from creating or binding an IPv6 socket.
fn ipv6_unavailable(e: &std::io::Error) -> bool {
    #[cfg(target_os = "linux")]
    const EAFNOSUPPORT: i32 = 97;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    const EAFNOSUPPORT: i32 = 47;
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "ios")))]
    const EAFNOSUPPORT: i32 = -1;
    e.kind() == std::io::ErrorKind::AddrNotAvailable || e.raw_os_error() == Some(EAFNOSUPPORT)
}

/// Start the HTTP server on one listener, see [`serve_on`].
///
/// # Errors
///
/// Returns an error if the server fails. The caller is responsible for
/// pre-binding the `listener` before starting any subsystems so that a
/// port conflict is detected early and can be handled as a fatal error.
#[expect(clippy::too_many_arguments)]
pub async fn serve<S: BuildHasher>(
    listener: TcpListener,
    config: AppConfig,
    store: state::SharedState,
    zone_commands: HashMap<usize, ZoneCommandSender, S>,
    snap_tx: player::SnapcastCmdSender,
    covers: state::cover::SharedCoverCache,
    notifications: ws::NotifySender,
    eq_store: std::sync::Arc<std::sync::Mutex<crate::audio::eq::EqStore>>,
    knx_device_control: Option<crate::knx::DeviceControlHandle>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<()> {
    serve_on(
        vec![listener],
        config,
        store,
        zone_commands,
        snap_tx,
        covers,
        notifications,
        eq_store,
        knx_device_control,
        Arc::new(crate::subsonic::PlaylistCache::new()),
        shutdown,
    )
    .await
}

/// Aborts its task when dropped, so a background task ends with the server.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Start the HTTP server on every listener, all of them serving the same application.
///
/// # Errors
///
/// Returns an error if a server fails. The caller is responsible for
/// pre-binding the listeners before starting any subsystems so that a
/// port conflict is detected early and can be handled as a fatal error.
#[expect(clippy::too_many_arguments)]
pub async fn serve_on<S: BuildHasher>(
    listeners: Vec<TcpListener>,
    config: AppConfig,
    store: state::SharedState,
    zone_commands: HashMap<usize, ZoneCommandSender, S>,
    snap_tx: player::SnapcastCmdSender,
    covers: state::cover::SharedCoverCache,
    notifications: ws::NotifySender,
    eq_store: std::sync::Arc<std::sync::Mutex<crate::audio::eq::EqStore>>,
    knx_device_control: Option<crate::knx::DeviceControlHandle>,
    playlist_cache: Arc<crate::subsonic::PlaylistCache>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<()> {
    let subsonic = config
        .subsonic
        .as_ref()
        .map(crate::subsonic::SubsonicClient::new);
    let state = Arc::new(AppState {
        config,
        store,
        zone_commands: zone_commands.into_iter().collect(),
        snap_tx,
        covers,
        notifications,
        eq_store,
        knx_device_control,
        playlist_cache,
        speaker_db: crate::spinorama::SpeakerDb::new(),
        subsonic,
        updater_http: updater_http_client(),
    });

    let app = build_router(&state);

    #[cfg(unix)]
    let _local_knx = local_knx::start_from_environment(state.clone()).await?;

    // Reads the Subsonic playlist list on an interval and announces changes. Stops with the server.
    let _refresh = AbortOnDrop(tokio::spawn(routes::media::run_playlist_refresh(
        state.clone(),
    )));

    let tls_enabled = state.config.http.tls_cert.is_some();
    let scheme = if tls_enabled { "https" } else { "http" };

    for listener in &listeners {
        let local_addr = listener.local_addr()?;
        let port = local_addr.port();
        if local_addr.ip().is_unspecified() {
            tracing::info!("REST API listening on port {port} (all interfaces, {scheme})");
            tracing::info!("  → {scheme}://localhost:{port}");
        } else {
            tracing::info!("REST API listening on {scheme}://{local_addr}");
        }
    }

    if let (Some(cert_path), Some(key_path)) =
        (&state.config.http.tls_cert, &state.config.http.tls_key)
    {
        let rustls_config =
            axum_server::tls_rustls::RustlsConfig::from_pem_file(cert_path, key_path)
                .await
                .map_err(|e| anyhow::anyhow!("TLS configuration failed: {e}"))?;
        // TLS graceful shutdown via axum_server's Handle: when the cooperative
        // `shutdown` future resolves, stop accepting + drain in-flight, then
        // force-close after a grace period (parity with the plain-HTTP path). One
        // handle serves every listener.
        let handle = axum_server::Handle::new();
        let shutdown_handle = handle.clone();
        tokio::spawn(async move {
            shutdown.await;
            shutdown_handle.graceful_shutdown(Some(std::time::Duration::from_secs(10)));
        });
        // Serve the listeners that are already bound: binding their addresses again here
        // fails with "address in use", because the listeners still hold them (#343).
        let mut servers = Vec::with_capacity(listeners.len());
        for listener in listeners {
            let server = axum_server::from_tcp_rustls(listener.into_std()?, rustls_config.clone())?
                .handle(handle.clone());
            servers.push(server.serve(app.clone().into_make_service()));
        }
        futures_util::future::try_join_all(servers).await?;
    } else {
        // The one `shutdown` future ends every listener's server.
        let shutdown = futures_util::FutureExt::shared(shutdown);
        let servers = listeners.into_iter().map(|listener| {
            axum::serve(listener, app.clone()).with_graceful_shutdown(shutdown.clone())
        });
        futures_util::future::try_join_all(servers.map(std::future::IntoFuture::into_future))
            .await?;
    }
    Ok(())
}

/// Build the application `Router` from shared state, without binding a listener.
///
/// Extracted from [`serve`] (which calls this) so integration tests can drive the
/// full router in-process via `tower::ServiceExt::oneshot` — no TCP socket, no
/// background tasks. The route assembly here is the single source of truth for
/// both production serving and tests (`IT-T10`).
pub fn build_router(state: &SharedState) -> Router {
    let api_keys: Vec<String> = state
        .config
        .http
        .api_keys
        .iter()
        .map(|k| k.as_str().to_string())
        .collect();

    // Protected routes (API + WebSocket)
    let mut protected = Router::new()
        .merge(ws::router(state.clone()))
        .nest(
            "/api/v1/zones",
            routes::zones::router(state.clone()).merge(routes::eq::router(state.clone())),
        )
        .nest(
            "/api/v1/clients",
            routes::clients::router(state.clone())
                .merge(routes::client_eq::router(state.clone()))
                .merge(routes::speakers::client_speaker_router(state.clone())),
        )
        .nest("/api/v1/eq", routes::eq::presets_router())
        .nest("/api/v1/media", routes::media::router(state.clone()))
        .nest("/api/v1/system", routes::system::router(state.clone()))
        .nest("/api/v1/knx", routes::knx::router(state.clone()))
        .nest(
            "/api/v1/speakers",
            routes::speakers::speakers_router(state.clone()),
        );

    // The OpenAPI document lists every route and parameter, so it is served like the
    // API itself: behind the key when one is configured, open when none is.
    #[cfg(feature = "api-docs")]
    if state.config.http.api_docs {
        protected = protected.route(
            "/api/v1/openapi.json",
            axum::routing::get(openapi::openapi_json),
        );
    }

    // A page on another origin must not drive the API or read the WebSocket, with or without
    // an API key (origin.rs).
    protected = protected.layer(axum::middleware::from_fn(origin::reject_cross_origin));

    if !api_keys.is_empty() {
        tracing::info!(keys = api_keys.len(), "API authentication enabled");
        // Layer order is load-bearing: the LAST `.layer` is the OUTERMOST, so the
        // Extension (which inserts ApiKeys into request extensions) must come AFTER
        // the auth middleware here — otherwise `require_api_key` runs first, sees no
        // ApiKeys extension, and falls through (auth.rs), silently bypassing auth.
        protected = protected
            .layer(axum::middleware::from_fn(auth::require_api_key))
            .layer(axum::Extension(auth::ApiKeys(api_keys)));
    } else if state.config.http.bind_addresses().iter().any(|bind| {
        bind.parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_unspecified())
    }) {
        tracing::warn!(
            bind = ?state.config.http.bind_addresses(),
            "API authentication is disabled while listening on all interfaces"
        );
    }

    let webui_mode = state.config.http.webui;
    if webui_mode == crate::config::WebUi::Legacy {
        tracing::warn!(
            "The legacy web interface is deprecated and will be removed in a later release; \
             `webui = \"legacy\"` and `--webui legacy` will then serve the current interface"
        );
    }
    let app = Router::new()
        .merge(health::router(state.clone()))
        .merge(protected)
        .fallback(
            move |req: axum::http::Request<axum::body::Body>| async move {
                webui::fallback(&req, webui_mode)
            },
        );

    // The interactive console is opt-in. Its page embeds the whole document and no
    // key can be sent when a browser opens it, so it is never behind the API key. The
    // page and its script are served from the binary (console.rs). The config notice
    // for api_console says so at startup (config/notices.rs), so there is no second
    // warning here.
    #[cfg(feature = "api-docs")]
    let app = if state.config.http.api_docs && state.config.http.api_console {
        app.merge(console::router())
    } else {
        app
    };

    // The span records the path only: `/ws?token=` carries the API key in the query.
    app.layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http().make_span_with(
            |req: &axum::http::Request<axum::body::Body>| {
                tracing::debug_span!(
                    "request",
                    method = %req.method(),
                    path = %req.uri().path(),
                    version = ?req.version(),
                )
            },
        ))
}

#[cfg(test)]
mod crypto_provider_tests {
    /// Regression: with both `ring` and `aws-lc-rs` in the tree, `ServerConfig::builder()`
    /// (used by the axum-server TLS path in `serve`) panics unless a default provider was
    /// installed. `install_crypto_provider` must make the builder succeed.
    #[test]
    fn builder_ok_after_provider_installed() {
        super::install_crypto_provider();
        // Panics with "Could not automatically determine the process-level CryptoProvider"
        // if no default is installed.
        // rustls deprecates this builder in favour of an explicit provider, but the TLS
        // path of axum-server still calls it, so it is exactly what has to work.
        #[allow(deprecated)]
        let _ = rustls::ServerConfig::builder();
    }
}

#[cfg(test)]
mod bind_fallback_tests {
    use super::{bind_with_fallback, ipv6_unavailable};
    use std::io::{Error, ErrorKind};

    #[cfg(target_os = "linux")]
    const EAFNOSUPPORT: i32 = 97;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    const EAFNOSUPPORT: i32 = 47;

    #[test]
    fn classifies_the_no_ipv6_errors_only() {
        assert!(ipv6_unavailable(&Error::from(ErrorKind::AddrNotAvailable)));
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
        assert!(ipv6_unavailable(&Error::from_raw_os_error(EAFNOSUPPORT)));
        assert!(!ipv6_unavailable(&Error::from(ErrorKind::AddrInUse)));
        assert!(!ipv6_unavailable(&Error::from(ErrorKind::PermissionDenied)));
    }

    #[tokio::test]
    async fn falls_back_to_ipv4_when_the_default_bind_has_no_ipv6() {
        let tried = std::sync::Mutex::new(Vec::new());
        let got = bind_with_fallback("::", 5555, |addr| {
            tried.lock().unwrap().push(addr.clone());
            async move {
                if addr.starts_with("::") {
                    Err(Error::from(ErrorKind::AddrNotAvailable))
                } else {
                    Ok(addr)
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(got, "0.0.0.0:5555");
        assert_eq!(*tried.lock().unwrap(), vec![":::5555", "0.0.0.0:5555"]);
    }

    #[tokio::test]
    async fn does_not_retry_other_errors_or_other_addresses() {
        // Port in use on `::` is a real conflict, not a missing IPv6 stack.
        let e = bind_with_fallback::<(), _, _>("::", 5555, |_| async {
            Err(Error::from(ErrorKind::AddrInUse))
        })
        .await
        .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::AddrInUse);

        // An explicitly configured address is never replaced.
        let tried = std::sync::Mutex::new(0);
        let e = bind_with_fallback::<(), _, _>("192.168.1.10", 5555, |_| {
            *tried.lock().unwrap() += 1;
            async { Err(Error::from(ErrorKind::AddrNotAvailable)) }
        })
        .await
        .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::AddrNotAvailable);
        assert_eq!(*tried.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn binds_for_real_on_loopback() {
        let l = super::bind_http_listener("127.0.0.1", 0).await.unwrap();
        assert!(l.local_addr().unwrap().is_ipv4());
    }
}
