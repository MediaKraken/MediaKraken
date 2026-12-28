use axum::http::header;
use axum::http::{Extensions, HeaderMap, Method, Version};
use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    extract::DefaultBodyLimit,
    extract::FromRef,
    extract::Request,
    extract::State,
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use axum_extra::routing::RouterExt;
use axum_prometheus::PrometheusMetricLayer;
use axum_session::{Key, SameSite, SessionConfig, SessionLayer, SessionStore};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use hyper_util::{client::legacy::connect::HttpConnector, rt::TokioExecutor};
// These single-component imports are required: the codebase references the
// crates via `crate::mk_lib_database::...` / `crate::mk_lib_logging::...`
// paths, which only resolve with a root-level `use` re-export.
#[allow(clippy::single_component_path_imports)]
use mk_lib_database;
#[allow(clippy::single_component_path_imports)]
use mk_lib_logging;
use ring::digest;
use serde_json::json;
use sqlx::postgres::PgPool;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

use tokio::net::TcpListener;
use tokio::signal;
use tower::ServiceBuilder;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{NotForContentType, Predicate, SizeAbove};
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

type Client = hyper_util::client::legacy::Client<HttpConnector, Body>;
mod axum_custom_filters;
mod loki_errors;
mod user_preferences;

#[path = "admin"]
pub mod admin {
    pub mod bp_backup;
    pub mod bp_cron;
    pub mod bp_database;
    pub mod bp_game_servers;
    pub mod bp_hardware;
    pub mod bp_home;
    pub mod bp_library;
    pub mod bp_logging;
    pub mod bp_media_requests;
    pub mod bp_monitoring;
    pub mod bp_performance;
    pub mod bp_reports;
    pub mod bp_s3;
    pub mod bp_server_links;
    pub mod bp_settings;
    pub mod bp_torrent;
    pub mod bp_upc_import;
    pub mod bp_user;
}

#[path = "api"]
pub mod api {
    pub mod bp_api_catalog;
    pub mod bp_api_image;
    pub mod bp_api_inotify;
    pub mod bp_api_login;
    pub mod bp_api_title_search;
}

#[path = "error/bp_error.rs"]
mod bp_error;

#[path = "public"]
pub mod public {
    pub mod bp_about;
    pub mod bp_forgot_password;
    pub mod bp_health_check;
    pub mod bp_login;
    pub mod bp_logout;
    pub mod bp_register;
}

#[path = "user"]
pub mod user {
    pub mod bp_hardware;
    pub mod bp_home;
    pub mod bp_profile;
    pub mod bp_queue;
    pub mod bp_search;
    pub mod bp_sync;
    pub mod detail_map;
}

#[path = "user/internet"]
pub mod user_internet {
    pub mod bp_inter_flickr;
    pub mod bp_inter_home;
    pub mod bp_inter_twitchtv;
    pub mod bp_inter_vimeo;
    pub mod bp_inter_youtube;
}

#[path = "user/media"]
pub mod user_media {
    pub mod bp_media_book;
    pub mod bp_media_cctv;
    pub mod bp_media_collection;
    pub mod bp_media_game;
    pub mod bp_media_game_servers;
    pub mod bp_media_genre;
    pub mod bp_media_home_media;
    pub mod bp_media_image;
    pub mod bp_media_iradio;
    pub mod bp_media_movie;
    pub mod bp_media_music;
    pub mod bp_media_music_video;
    pub mod bp_media_new;
    pub mod bp_media_physical;
    pub mod bp_media_sports;
    pub mod bp_media_tv;
    pub mod bp_media_tv_live;
}

#[path = "user/metadata"]
pub mod user_metadata {
    pub mod bp_meta_book;
    pub mod bp_meta_game;
    pub mod bp_meta_game_system;
    pub mod bp_meta_movie;
    pub mod bp_meta_music;
    pub mod bp_meta_music_video;
    pub mod bp_meta_object;
    pub mod bp_meta_openlibrary;
    pub mod bp_meta_person;
    pub mod bp_meta_sports;
    pub mod bp_meta_tv;
}

#[path = "user/playback"]
pub mod user_playback {
    pub mod bp_audio;
    pub mod bp_comic;
    pub mod bp_video;
    pub mod hls_token;
}

#[derive(Clone)]
pub struct AppState {
    flash_config: axum_flash::Config,
    pub sqlx_pool_rw: PgPool,
    pub sqlx_pool_ro: PgPool,
    client: Client,
    login_limiter: Arc<RateLimiter>,
    register_limiter: Arc<RateLimiter>,
    /// HMAC key for the short-lived HLS playback tokens that let a Roku
    /// (cookie-less) Video node fetch playlists and segments. `None` when
    /// `MKWEBAPP_SIGNING_KEY` is unset or short, which disables token
    /// playback entirely (no token is issued or accepted).
    pub hls_token_key: Option<Arc<[u8]>>,
    /// Lifetime (seconds) of issued HLS playback tokens; see
    /// `load_hls_token_ttl_secs`.
    pub hls_token_ttl_secs: i64,
    /// Base URL cast devices (Chromecasts) fetch HLS playlists from, set
    /// with `MKWEBAPP_CAST_BASE_URL`. Chromecasts resolve hostnames through
    /// public DNS, which does not know the LAN-only `mk.mediakraken.media`,
    /// so the cast playlist URL must name an address the device can route to
    /// directly (the web app's LoadBalancer). `None` falls back to the
    /// request's Host header, which is what browsers and Roku use.
    pub cast_base_url: Option<String>,
    /// Superuser pool for the admin performance page
    /// (POSTGRES_USER_ADMIN/POSTGRES_PASSWORD_ADMIN, the CNPG superuser in
    /// the cluster deployment): `pg_stat_statements_reset()` requires
    /// superuser and `pg_stat_activity` hides other roles' backends from a
    /// non-superuser. `None` when the admin credentials are unset (local
    /// development); the performance page then falls back to the
    /// application pools.
    pub sqlx_pool_admin: Option<PgPool>,
}

// Our state type must implement this trait. That is how the config
// is passed to axum-flash in a type safe way.
impl FromRef<AppState> for axum_flash::Config {
    fn from_ref(state: &AppState) -> axum_flash::Config {
        state.flash_config.clone()
    }
}

/// Derives the stable 64-byte signing key from a secret. Pure and testable:
/// same input always yields the same key across processes and replicas.
fn derive_signing_key(secret: &str) -> Key {
    let hash = digest::digest(&digest::SHA512, secret.as_bytes());
    Key::from(hash.as_ref())
}

// Signing key for flash/session cookies. Derives a stable 64-byte key from
// MKWEBAPP_SIGNING_KEY so cookies survive restarts and are consistent across
// replicas. Falls back to an ephemeral key with a loud warning for dev.
fn load_signing_key() -> Key {
    match std::env::var("MKWEBAPP_SIGNING_KEY") {
        Ok(secret) if secret.len() >= 32 => derive_signing_key(&secret),
        _ => {
            tracing::warn!(
                "MKWEBAPP_SIGNING_KEY not set or shorter than 32 bytes; \
                 generating ephemeral key. Existing sessions will be invalidated on restart \
                 and replicas will not share cookies."
            );
            Key::generate()
        }
    }
}

/// The HMAC key for the short-lived HLS playback tokens (see
/// `user_playback::hls_token`), or `None` when `MKWEBAPP_SIGNING_KEY` is
/// unset or shorter than 32 bytes — in which case token playback (e.g.
/// Roku) is disabled and no token is ever issued or accepted.
///
/// The key is domain-separated: SHA-256 over `mkwebaxum:hls-token:` plus
/// the secret. The same environment secret also signs session cookies
/// (SHA-512 over the raw secret, see `derive_signing_key`) and encrypts
/// linked-server passwords (SHA-256 over `mkwebaxum:link-password:`, see
/// `admin::bp_server_links`); separating the derivations so that a leak of
/// one derived key does not allow forging the others.
fn load_hls_token_key() -> Option<Arc<[u8]>> {
    match std::env::var("MKWEBAPP_SIGNING_KEY") {
        Ok(secret) if secret.len() >= 32 => {
            let hash = digest::digest(
                &digest::SHA256,
                format!("mkwebaxum:hls-token:{secret}").as_bytes(),
            );
            Some(Arc::from(hash.as_ref()))
        }
        _ => {
            tracing::warn!(
                "MKWEBAPP_SIGNING_KEY not set or shorter than 32 bytes; \
                 HLS token playback (e.g. Roku) is disabled."
            );
            None
        }
    }
}

/// Lifetime of issued HLS playback tokens, in seconds. Defaults to
/// `hls_token::TTL_SECS` (12 hours — long enough to cover a feature film
/// plus rebuffering and seeks); `MKWEBAPP_HLS_TOKEN_TTL_SECS` overrides it
/// for operators who want shorter-lived bearer URLs. Tokens are bound to
/// one (media, selection) pair, but they still travel in playlist URLs, so
/// a shorter TTL limits the damage of a leaked URL.
fn load_hls_token_ttl_secs() -> i64 {
    const DEFAULT_TTL_SECS: i64 = crate::user_playback::hls_token::TTL_SECS;
    match std::env::var("MKWEBAPP_HLS_TOKEN_TTL_SECS") {
        Ok(raw) => match raw.trim().parse::<i64>() {
            Ok(value) if value > 0 => value,
            _ => {
                tracing::warn!(
                    "MKWEBAPP_HLS_TOKEN_TTL_SECS is not a positive integer; using {DEFAULT_TTL_SECS}s"
                );
                DEFAULT_TTL_SECS
            }
        },
        Err(_) => DEFAULT_TTL_SECS,
    }
}

/// Session and cookie lifetime, in seconds. Defaults to 7 days: axum-session
/// 0.21 writes a session's `expires` once at creation and never slides it on
/// activity (nothing calls `update_database_expires`), so the window is an
/// absolute cap from sign-in and must cover the longest realistic gap
/// between sign-ins — the old 1-hour default expired mid-movie during Roku
/// playback (the position beacons kept the playback going, but the next
/// catalog fetch bounced to the sign-in screen). `MKWEBAPP_SESSION_LIFETIME_SECS`
/// overrides it.
fn load_session_lifetime_secs() -> i64 {
    const DEFAULT_LIFETIME_SECS: i64 = 7 * 24 * 60 * 60;
    match std::env::var("MKWEBAPP_SESSION_LIFETIME_SECS") {
        Ok(raw) => match raw.trim().parse::<i64>() {
            Ok(value) if value > 0 => value,
            _ => {
                tracing::warn!(
                    "MKWEBAPP_SESSION_LIFETIME_SECS is not a positive integer; using {DEFAULT_LIFETIME_SECS}s"
                );
                DEFAULT_LIFETIME_SECS
            }
        },
        Err(_) => DEFAULT_LIFETIME_SECS,
    }
}

/// Simple in-memory rate limiter keyed by IP address.
///
/// Bounded against abuse of the key space: entries whose timestamps all
/// fell out of the window are garbage-collected at most once per window,
/// and once [`MAX_TRACKED_KEYS`] distinct keys are tracked, requests from
/// brand-new keys are rejected rather than tracked. A client that sprays
/// random `X-Forwarded-For` values (the peer key is attacker-influenced
/// when a request bypasses the ingress proxy) can therefore neither grow
/// the map without bound nor disable limiting for existing keys by filling
/// it; the cost of saturation is that new clients see 429s until stale
/// entries are collected.
struct RateLimiter {
    inner: RwLock<RateLimiterState>,
    window: Duration,
    max_requests: usize,
}

struct RateLimiterState {
    entries: HashMap<String, Vec<Instant>>,
    last_gc: Instant,
}

/// Upper bound on tracked keys; see the [`RateLimiter`] docs.
const MAX_TRACKED_KEYS: usize = 10_000;

impl RateLimiter {
    fn new(window: Duration, max_requests: usize) -> Self {
        Self {
            inner: RwLock::new(RateLimiterState {
                entries: HashMap::new(),
                last_gc: Instant::now(),
            }),
            window,
            max_requests,
        }
    }

    async fn is_allowed(&self, key: &str) -> bool {
        let mut state = self.inner.write().await;
        let now = Instant::now();
        // Drop keys whose timestamps all expired, at most once per window.
        if now.duration_since(state.last_gc) >= self.window {
            state.entries.retain(|_, timestamps| {
                timestamps.retain(|t| now.duration_since(*t) < self.window);
                !timestamps.is_empty()
            });
            state.last_gc = now;
        }
        // A brand-new key beyond the cap is rejected without being tracked:
        // bounded memory, and the request is not silently unlimited. The
        // contains_key check must come before `entry` so a rejected key is
        // not inserted into the map.
        if !state.entries.contains_key(key) && state.entries.len() >= MAX_TRACKED_KEYS {
            return false;
        }
        let timestamps = state.entries.entry(key.to_string()).or_default();
        timestamps.retain(|t| now.duration_since(*t) < self.window);
        if timestamps.len() >= self.max_requests {
            return false;
        }
        timestamps.push(now);
        true
    }
}

/// Minimum response size (in bytes) worth gzip-compressing. Smaller
/// responses save less on the wire than the compression costs in CPU and
/// framing; this also keeps tiny payloads (e.g. /health_check) untouched.
const MIN_COMPRESSION_SIZE_BYTES: u64 = 1024;

/// Content-type prefixes whose responses are worth compressing: server-side
/// HTML, stylesheets, scripts, JSON/XML, SVG, and HLS playlists (text).
/// Media segments, binary downloads, fonts and raster images are already
/// compressed or incompressible, so they are deliberately excluded.
const COMPRESSIBLE_CONTENT_TYPE_PREFIXES: &[&str] = &[
    "text/",
    "application/javascript",
    "application/json",
    "application/xml",
    "application/vnd.apple.mpegurl",
    "image/svg+xml",
];

/// Compression predicate: compress only text-like responses. Responses
/// without a content-type (e.g. WebSocket upgrades, binary downloads) pass
/// through untouched.
fn compressible_content_type(
    _status: StatusCode,
    _version: Version,
    headers: &HeaderMap,
    _extensions: &Extensions,
) -> bool {
    let Some(content_type) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let content_type = content_type.to_ascii_lowercase();
    COMPRESSIBLE_CONTENT_TYPE_PREFIXES
        .iter()
        .any(|prefix| content_type.starts_with(prefix))
}

/// Security headers middleware. Adds standard HTTP security headers to every response.
async fn security_headers(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::X_FRAME_OPTIONS,
        header::HeaderValue::from_static("DENY"),
    );
    headers.insert(
        header::X_XSS_PROTECTION,
        header::HeaderValue::from_static("1; mode=block"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        header::HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    // Content-Security-Policy. The app is server-rendered with self-hosted
    // Alpine.js/Tailwind, but pages legitimately load a few third-party
    // resources, so the policy allowlists exactly those:
    // - `script-src`/`style-src`: the image gallery's PhotoSwipe from
    //   cdn.jsdelivr.net and the Twitch embed script from embed.twitch.tv.
    //   `'unsafe-inline'` is required because the templates use inline
    //   `<script>` blocks and `onclick` handlers; removing it is a larger
    //   refactor. The JSON-in-script XSS fix (json_script_safe filter) is
    //   what actually blocks injection, CSP is defense in depth (it still
    //   blocks loading attacker-chosen external scripts).
    // - `'unsafe-eval'`: Alpine.js 3 (standard build) compiles every
    //   attribute expression (`x-data`, `x-show`, `@click`, ...) with
    //   `new Function()` at runtime. Without it, CSP throws
    //   "EvalError: call to Function() blocked by CSP", Alpine's init
    //   aborts, and all Alpine directives break (dropdowns stuck open,
    //   theme store never initialised). The stricter alternative is
    //   Alpine's CSP build (@alpinejs/csp), which requires rewriting
    //   unsupported expressions into Alpine.data() components.
    // - `img-src`/`media-src`: metadata artwork is same-origin, but radio
    //   streams and provider thumbnails/covers (Flickr, Vimeo, OpenLibrary,
    //   Twitch CDNs) are dynamic external hosts, so https (and http for
    //   legacy radio streams) is allowed for those resource types only.
    // - `frame-src`: the Vimeo/YouTube/Twitch embed iframes on the internet
    //   pages.
    headers.insert(
        header::HeaderName::from_static("content-security-policy"),
        header::HeaderValue::from_static(
            "default-src 'self'; \
             script-src 'self' 'unsafe-inline' 'unsafe-eval' https://cdn.jsdelivr.net https://embed.twitch.tv; \
             style-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net; \
             img-src 'self' data: blob: https:; \
             media-src 'self' blob: http: https:; \
             frame-src https://player.vimeo.com https://www.youtube.com https://embed.twitch.tv; \
             connect-src 'self'; \
             font-src 'self' data:; \
             object-src 'none'; \
             base-uri 'self'; \
             form-action 'self'; \
             frame-ancestors 'none'",
        ),
    );
    // Prevent client-side caching of pages that require auth. The static
    // and metadata mounts set their own Cache-Control further down the
    // stack, so only default to no-store when no layer has set one yet
    // (a plain `insert` would clobber the static mounts' immutable header).
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert_with(|| header::HeaderValue::from_static("no-store, no-cache, must-revalidate"));
    headers.remove(header::SERVER);
    response
}

// CSRF defense via strict same-origin check on state-changing requests.
// Rejects POST/PUT/PATCH/DELETE whose Origin (or Referer fallback) does not
// match MKWEBAPP_ALLOWED_ORIGINS (comma-separated list of scheme://host[:port]).
// An empty allowed-origins list is a production hard-fail.
async fn require_same_origin(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let is_state_changing = matches!(
        method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );
    if !is_state_changing {
        return next.run(req).await;
    }

    let allowed_raw = std::env::var("MKWEBAPP_ALLOWED_ORIGINS").unwrap_or_default();
    let allowed: Vec<&str> = allowed_raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if allowed.is_empty() {
        tracing::error!(
            "MKWEBAPP_ALLOWED_ORIGINS is empty; rejecting cross-origin requests \
             with 403. This is a production safety measure."
        );
        return (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response();
    }

    let headers = req.headers();
    let matches_allowed = |value: &str| -> bool {
        allowed.iter().any(|a| {
            value == *a
                || value
                    .strip_prefix(*a)
                    .map(|rest| rest.starts_with('/') || rest.is_empty())
                    .unwrap_or(false)
        })
    };

    // A literal "*" entry accepts any origin. The theater_tizen widget is
    // served by the TV's webview from a local origin whose port varies per
    // install, so a fixed list cannot name it; deployments that enable the
    // widget opt in explicitly (see MKWEBAPP_CORS_ORIGINS).
    if allowed.contains(&"*") {
        return next.run(req).await;
    }

    let origin_ok = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(matches_allowed)
        .or_else(|| {
            headers
                .get(header::REFERER)
                .and_then(|v| v.to_str().ok())
                .map(matches_allowed)
        })
        .unwrap_or(false);

    if !origin_ok {
        tracing::warn!(method = %method, uri = %req.uri(), "cross-origin state-changing request rejected");
        return (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response();
    }

    next.run(req).await
}

// CORS for browser-context clients (the theater_tizen WASM widget). The
// widget runs on the TV's local webview origin (http://127.0.0.1:<port>,
// port varies per install) and talks to this server cross-origin with
// credentials, so matching origins get Access-Control-Allow-* headers and
// their OPTIONS preflights are answered here (before routing: a widget
// POST with a JSON content type would otherwise 405 on the missing OPTIONS
// route). MKWEBAPP_CORS_ORIGINS is a comma-separated list with the same
// exact-or-path-prefix matching as MKWEBAPP_ALLOWED_ORIGINS, plus a literal
// "*" that echoes whatever origin asks (required for credentials: the
// wildcard ACAO value is ignored by browsers when cookies are sent).
// Origins that do not match are untouched, so same-origin web traffic pays
// nothing.
async fn cors_widget_origins(req: Request, next: Next) -> Response {
    let allowed_raw = std::env::var("MKWEBAPP_CORS_ORIGINS").unwrap_or_default();
    let allowed: Vec<&str> = allowed_raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let Some(origin) = origin else {
        return next.run(req).await;
    };
    let matches = allowed.contains(&"*")
        || allowed.iter().any(|a| {
            origin == *a
                || origin
                    .strip_prefix(*a)
                    .map(|rest| rest.starts_with('/') || rest.is_empty())
                    .unwrap_or(false)
        });
    if !matches {
        return next.run(req).await;
    }
    let Ok(allow_origin) = header::HeaderValue::from_str(&origin) else {
        return next.run(req).await;
    };
    if req.method() == Method::OPTIONS {
        // Preflight: answer here so no route is required.
        return (
            StatusCode::NO_CONTENT,
            [
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, allow_origin),
                (
                    header::ACCESS_CONTROL_ALLOW_METHODS,
                    header::HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"),
                ),
                (
                    header::ACCESS_CONTROL_ALLOW_HEADERS,
                    header::HeaderValue::from_static("Content-Type, Accept"),
                ),
                (
                    header::ACCESS_CONTROL_MAX_AGE,
                    header::HeaderValue::from_static("600"),
                ),
                (header::VARY, header::HeaderValue::from_static("Origin")),
            ],
        )
            .into_response();
    }
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, allow_origin);
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
        header::HeaderValue::from_static("true"),
    );
    headers.insert(header::VARY, header::HeaderValue::from_static("Origin"));
    response
}

/// Rate-limiting middleware for login and registration endpoints.
/// Only applies to POST requests on /public/login, /public/register, and
/// /public/forgot_password. All other requests pass through unmodified.
async fn rate_limit_auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    // Only apply rate limiting to auth POST endpoints.
    if req.method() != Method::POST {
        return next.run(req).await;
    }
    let path = req.uri().path();
    let limiter = match path {
        // /api/login is the JSON mirror of /public/login for non-browser
        // clients (Roku); throttle it with the same login budget.
        "/public/login" | "/public/forgot_password" | "/api/login" => &state.login_limiter,
        "/public/register" => &state.register_limiter,
        _ => return next.run(req).await,
    };

    let peer = match req.extensions().get::<ConnectInfo<SocketAddr>>() {
        Some(addr) => addr.0.ip().to_string(),
        None => return next.run(req).await,
    };
    // Behind the ingress (envoy) the peer address is shared by all clients,
    // so prefer the first X-Forwarded-For hop when the proxy provides one.
    // A forged XFF value can only weaken this soft limit; it cannot bypass
    // authentication or the CSRF check.
    let addr = req
        .headers()
        .get(header::HeaderName::from_static("x-forwarded-for"))
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(&peer);

    if !limiter.is_allowed(addr).await {
        tracing::warn!(ip = %addr, path, "rate limit exceeded on auth endpoint");
        return (
            StatusCode::TOO_MANY_REQUESTS,
            "too many requests, please try again later",
        )
            .into_response();
    }

    next.run(req).await
}

/// The client IP of a request, for recording (the login handlers persist it
/// as the user's last IP): the connector's peer address, overridden by the
/// first `X-Forwarded-For` hop when the ingress proxy provides one — the
/// same resolution the auth rate limiter uses (behind envoy the peer is
/// shared by all clients). `None` only when neither source has an address.
pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<String> {
    let forwarded = headers
        .get(header::HeaderName::from_static("x-forwarded-for"))
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    forwarded
        .map(str::to_string)
        .or_else(|| peer.map(|addr| addr.ip().to_string()))
}

#[tokio::main]
async fn main() {
    // The dependency graph links both the `ring` and `aws-lc-rs` rustls
    // crypto providers (e.g. kube's reqwest stack vs. the AWS SDK), so rustls
    // cannot pick one automatically and would panic on first TLS use. Install
    // the process-level default before anything touches TLS.
    let _ = rustls::crypto::ring::default_provider().install_default();
    // Capture tracing events on stdout (RUST_LOG, default "info") and forward
    // every ERROR-level event to Loki, so endpoint failures reach the log
    // backend with their actual cause.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer())
        .with(loki_errors::LokiErrorLayer)
        .init();
    if let Err(error) = mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(json!({
        "level": "info",
        "message": "App start",
        "module": module_path!(),
    }))
    .await
    {
        eprintln!("loki push error: {error}");
    }
    // connect to db and do a version check
    let (sqlx_pool_rw, sqlx_pool_ro) =
        match mk_lib_database::mk_lib_database::mk_lib_database_open_pool(50, 120).await {
            Ok(pools) => pools,
            Err(e) => {
                eprintln!("Failed to open database pool: {e}");
                return;
            }
        };
    if let Err(e) = mk_lib_database::mk_lib_database_version::mk_lib_database_version_check(
        &sqlx_pool_ro,
        false,
    )
    .await
    {
        eprintln!("Database version check failed: {e}");
    }
    // Superuser pool for the admin performance page: the stats reset
    // function requires superuser and pg_stat_activity only shows a
    // non-superuser the backends of its own role. The cluster deployment
    // injects POSTGRES_USER_ADMIN/POSTGRES_PASSWORD_ADMIN (the CNPG
    // superuser); when they are unset (local development) the page falls
    // back to the application pools. Lazy pool, so a missing or
    // unreachable admin database does not block startup.
    let sqlx_pool_admin = match (
        std::env::var("POSTGRES_USER_ADMIN"),
        std::env::var("POSTGRES_PASSWORD_ADMIN"),
    ) {
        (Ok(admin_user), Ok(admin_pass)) => {
            match mk_lib_database::mk_lib_database::mk_lib_database_open_pool_as(
                4,
                120,
                &admin_user,
                &admin_pass,
            )
            .await
            {
                Ok((admin_pool_rw, _admin_pool_ro)) => Some(admin_pool_rw),
                Err(e) => {
                    tracing::warn!(%e, "failed to open admin database pool; the performance page falls back to the application pools");
                    None
                }
            }
        }
        _ => {
            tracing::warn!(
                "POSTGRES_USER_ADMIN/POSTGRES_PASSWORD_ADMIN not set; the performance page falls back to the application pools"
            );
            None
        }
    };

    // Session config with security flags.
    // - secure_cookies: sent only over HTTPS (nginx ingress handles TLS).
    // - http_only: not accessible via JavaScript (mitigates XSS cookie theft).
    // - same_site: Lax allows same-site navigations but blocks cross-site POST.
    //   MKWEBAPP_SESSION_COOKIE_SAME_SITE=None switches to None, which the
    //   theater_tizen widget needs (its webview origin is a different site,
    //   so browsers would otherwise withhold the cookie on its cross-site
    //   fetches; None requires Secure, which with_secure(true) above sets).
    //   The default stays Lax so existing deployments are unchanged.
    // - lifetime/max_age: stored sessions and their cookies expire after a
    //   fixed window from creation (load_session_lifetime_secs — axum-session
    //   does not slide this on activity).
    let cookie_same_site = match std::env::var("MKWEBAPP_SESSION_COOKIE_SAME_SITE")
        .ok()
        .as_deref()
    {
        Some(value) if value.eq_ignore_ascii_case("none") => SameSite::None,
        Some(value) if value.eq_ignore_ascii_case("strict") => SameSite::Strict,
        _ => SameSite::Lax,
    };
    let session_lifetime_secs = load_session_lifetime_secs();
    let session_config = SessionConfig::default()
        .with_table_name("mm_session")
        .with_secure(true)
        .with_http_only(true)
        .with_cookie_same_site(cookie_same_site)
        // Absolute lifetime from creation: axum-session 0.21 writes `expires`
        // once and never updates it on activity, so this must cover the
        // longest gap between sign-ins (the old 1h default expired
        // mid-movie during Roku playback).
        .with_lifetime(chrono::TimeDelta::seconds(session_lifetime_secs))
        // Cookie Max-Age matches the session window; None would make it a browser-close cookie.
        .with_max_age(Some(chrono::TimeDelta::seconds(session_lifetime_secs)));
    let auth_config = AuthConfig::<i64>::default().with_anonymous_user_id(Some(1));
    let session_store =
        match SessionStore::<SessionPgPool>::new(Some(sqlx_pool_rw.clone().into()), session_config)
            .await
        {
            Ok(store) => store,
            Err(e) => {
                eprintln!("Failed to create session store: {e}");
                return;
            }
        };
    let (prometheus_layer, metric_handle) = PrometheusMetricLayer::pair();

    // build our application with routes
    let client: Client =
        hyper_util::client::legacy::Client::<(), ()>::builder(TokioExecutor::new())
            .build(HttpConnector::new());

    let signing_key = load_signing_key();

    // Rate limiters: 10 requests per minute for login, 5 per minute for registration.
    let login_limiter = Arc::new(RateLimiter::new(Duration::from_secs(60), 10));
    let register_limiter = Arc::new(RateLimiter::new(Duration::from_secs(60), 5));

    let app_state = AppState {
        flash_config: axum_flash::Config::new(signing_key),
        sqlx_pool_rw: sqlx_pool_rw.clone(),
        sqlx_pool_ro: sqlx_pool_ro.clone(),
        client: client.clone(),
        login_limiter: login_limiter.clone(),
        register_limiter: register_limiter.clone(),
        hls_token_key: load_hls_token_key(),
        hls_token_ttl_secs: load_hls_token_ttl_secs(),
        cast_base_url: std::env::var("MKWEBAPP_CAST_BASE_URL")
            .ok()
            .filter(|url| !url.is_empty()),
        sqlx_pool_admin,
    };

    // Gzip compressible text responses (HTML/CSS/JS/JSON/SVG/playlists)
    // above MIN_COMPRESSION_SIZE_BYTES. Media segments, binary downloads
    // and Range requests pass through untouched; see
    // `compressible_content_type` for the content-type allowlist.
    let compression_layer = CompressionLayer::new().compress_when(
        SizeAbove::new(MIN_COMPRESSION_SIZE_BYTES)
            .and(NotForContentType::SSE)
            .and(compressible_content_type),
    );

    // route_with_tsr creates two routes.....one with trailing slash
    let app = Router::new()
        // Title search is registered before the auth/session layers so its
        // AuthSession extractor works; the handler itself answers 401 for
        // anonymous users and 200 for any authenticated user.
        .route_with_tsr(
            "/api/titlesearch/{title}",
            get(api::bp_api_title_search::api_title_search),
        )
        // Remote inotify events from the share hosts' remote_inotify
        // program (same registration position and session-auth pattern as
        // title search; JSON in and out).
        .route_with_tsr("/api/inotify", post(api::bp_api_inotify::api_inotify))
        // JSON login for non-browser clients (Roku). Mirrors /public/login's
        // verification but answers JSON with no redirect, so the session
        // cookie is returned on the 200 for clients that cannot read the
        // Set-Cookie off a 303 they do not control.
        .route_with_tsr("/api/login", post(api::bp_api_login::api_login))
        // Read-only movie catalog for the Roku client: session-authed JSON
        // list of movies that have local media.
        .route_with_tsr(
            "/api/catalog/{category}",
            get(api::bp_api_catalog::api_catalog),
        )
        // Movie detail document for the Roku detail page (one catalog item
        // by its media guid). Registered next to the catalog; the extra
        // path segment keeps it distinct from /api/catalog/{category}.
        .route_with_tsr(
            "/api/catalog/movie/{guid}",
            get(api::bp_api_catalog::api_catalog_movie_detail),
        )
        // Chapter markers for the Roku chapter skip (one catalog item by
        // its media guid); same extra-path-segment pattern as the detail
        // and watched routes.
        .route_with_tsr(
            "/api/catalog/movie/{guid}/chapters",
            get(api::bp_api_catalog::api_catalog_movie_chapters),
        )
        // Mark-watched call for the Roku channel: fired when a playback
        // runs to its end, keyed by the media guid the catalog hands out.
        .route_with_tsr(
            "/api/catalog/movie/{guid}/watched",
            post(api::bp_api_catalog::api_catalog_movie_watched),
        )
        // On-the-fly resized images for the Roku channel: /thumbs/{width}/
        // {*path} serves metadata/{path} resized to `width` pixels wide
        // (aspect preserved), cached on disk. Unauthenticated like the
        // /metadata mount it sits beside, because roSGNode's Poster fetches
        // images with its own HTTP client (no session cookie). Plain
        // `.route` (not `route_with_tsr`): the TSRedirection sibling
        // `.../{*path}/` conflicts with the catch-all and panics at
        // startup (same as the torrent download route above).
        .route(
            "/thumbs/{width}/{*path}",
            get(api::bp_api_image::api_image_thumbed),
        )
        .route_with_tsr("/admin", get(admin::bp_home::admin_home))
        .route_with_tsr("/admin/backup/{page}", get(admin::bp_backup::admin_backup))
        .route_with_tsr("/admin/cron", get(admin::bp_cron::admin_cron))
        // POST, not GET: running a cron job mutates state (queue publish +
        // DB update), and the same-origin CSRF middleware only inspects
        // state-changing methods. The admin cron page triggers it via fetch.
        .route_with_tsr(
            "/admin/cron_run/{guid}",
            post(admin::bp_cron::admin_cron_run),
        )
        .route_with_tsr(
            "/admin/cron_update",
            post(admin::bp_cron::admin_cron_update),
        )
        .route_with_tsr("/admin/database", get(admin::bp_database::admin_database))
        .route_with_tsr(
            "/admin/game_servers/{page}",
            get(admin::bp_game_servers::admin_game_servers),
        )
        .route_with_tsr("/admin/hardware", get(admin::bp_hardware::admin_hardware))
        .route_with_tsr(
            "/admin/hardware_scan",
            post(admin::bp_hardware::admin_hardware_scan),
        )
        .route_with_tsr(
            "/admin/hardware_device_delete/{guid}",
            post(admin::bp_hardware::admin_hardware_device_delete),
        )
        .route_with_tsr("/admin/home", get(admin::bp_home::admin_home))
        .route_with_tsr(
            "/admin/housekeeping_run/{script_name}",
            post(admin::bp_cron::admin_housekeeping_run),
        )
        .route_with_tsr("/admin/logging", get(admin::bp_logging::admin_logging))
        .route_with_tsr(
            "/admin/media_requests",
            get(admin::bp_media_requests::admin_media_requests),
        )
        // POST, not GET: removing requests mutates state, and the same-origin
        // CSRF middleware only inspects state-changing methods. The summary
        // page triggers it from the per-row delete modal.
        .route_with_tsr(
            "/admin/media_request_delete/{media_type_enum}/{media_type_metadata}",
            post(admin::bp_media_requests::admin_media_request_delete),
        )
        .route_with_tsr(
            "/admin/monitoring",
            get(admin::bp_monitoring::admin_monitoring),
        )
        // Admin performance page: live pg_stat_activity statements plus the
        // pg_stat_statements slowest-query table with its reset button.
        .route_with_tsr(
            "/admin/performance",
            get(admin::bp_performance::admin_performance),
        )
        // POST, not GET: resetting the stats mutates state, and the
        // same-origin CSRF middleware only inspects state-changing methods.
        // The page triggers it via a plain form post; the handler redirects
        // back to /admin/performance.
        .route_with_tsr(
            "/admin/performance/reset",
            post(admin::bp_performance::admin_performance_reset),
        )
        .route_with_tsr(
            "/admin/library",
            get(admin::bp_library::admin_library).post(admin::bp_library::admin_library_share_add),
        )
        .route_with_tsr(
            "/admin/library_media_scan",
            post(admin::bp_library::admin_library_media_scan),
        )
        .route_with_tsr(
            "/admin/library_share_scan",
            post(admin::bp_library::admin_library_share_scan),
        )
        .route_with_tsr(
            "/admin/library/share_directories",
            get(admin::bp_library::admin_library_share_directories),
        )
        .route_with_tsr(
            "/admin/library/share_delete/{share_guid}",
            post(admin::bp_library::admin_library_share_delete),
        )
        .route_with_tsr(
            "/admin/server_links",
            get(admin::bp_server_links::admin_server_links)
                .post(admin::bp_server_links::admin_server_links_post),
        )
        .route_with_tsr("/admin/s3", get(admin::bp_s3::admin_s3))
        .route_with_tsr(
            "/admin/settings",
            get(admin::bp_settings::admin_settings).post(admin::bp_settings::admin_settings_post),
        )
        .route_with_tsr(
            "/admin/report_known_media/{page}",
            get(admin::bp_reports::admin_report_known_media),
        )
        .route_with_tsr(
            "/admin/report_unmatched_media/{page}",
            get(admin::bp_reports::admin_report_unmatched_media),
        )
        // Static "match" segment next to the "{page}" dynamic route:
        // matchit gives static routes precedence, so no conflict.
        .route_with_tsr(
            "/admin/report_unmatched_media/match",
            post(admin::bp_reports::admin_report_unmatched_media_match),
        )
        .route_with_tsr(
            "/admin/report_unmatched_media/match_id",
            post(admin::bp_reports::admin_report_unmatched_media_match_id),
        )
        .route_with_tsr("/admin/torrent", get(admin::bp_torrent::admin_torrent))
        .route_with_tsr(
            "/admin/upc",
            get(admin::bp_upc_import::admin_upc_import)
                .post(admin::bp_upc_import::admin_upc_import_post),
        )
        .route_with_tsr(
            "/admin/torrent_add",
            post(admin::bp_torrent::admin_torrent_add),
        )
        .route_with_tsr(
            "/admin/torrent_start/{torrent_id}",
            post(admin::bp_torrent::admin_torrent_start),
        )
        .route_with_tsr(
            "/admin/torrent_stop/{torrent_id}",
            post(admin::bp_torrent::admin_torrent_stop),
        )
        .route_with_tsr(
            "/admin/torrent_delete/{torrent_id}",
            post(admin::bp_torrent::admin_torrent_delete),
        )
        .route(
            // Catch-all: completed torrent files may sit in nested
            // directories, so a single segment 404s. Plain `.route`
            // (not `route_with_tsr`): the TSRedirection sibling
            // `.../{*path}/` conflicts with the catch-all and panics at
            // startup.
            "/admin/torrent_download/{*path}",
            get(admin::bp_torrent::admin_torrent_download),
        )
        .route_with_tsr("/admin/user/{page}", get(admin::bp_user::admin_user))
        .route_with_tsr(
            "/admin/user/edit/{id}",
            get(admin::bp_user::admin_user_edit).post(admin::bp_user::admin_user_edit_post),
        )
        .route_with_tsr(
            "/admin/user/delete/{id}",
            post(admin::bp_user::admin_user_delete),
        )
        .route_with_tsr(
            "/user/internet/flickr",
            get(user_internet::bp_inter_flickr::user_inter_flickr),
        )
        .route_with_tsr(
            "/user/internet/flickr/{guid}",
            get(user_internet::bp_inter_flickr::user_inter_flickr_detail),
        )
        .route_with_tsr(
            "/user/internet",
            get(user_internet::bp_inter_home::user_inter_home),
        )
        .route_with_tsr(
            "/user/metadata/openlibrary/{page}",
            get(user_metadata::bp_meta_openlibrary::user_inter_openlibrary),
        )
        .route(
            // Catch-all: OpenLibrary keys contain a slash (e.g.
            // `works/OL12345W`), so a single `{work_id}` segment 404s.
            // Plain `.route` (not `route_with_tsr`): the TSRedirection
            // sibling `.../{*work_id}/` conflicts with the catch-all and
            // panics at startup.
            "/user/metadata/openlibrary_detail/{*work_id}",
            get(user_metadata::bp_meta_openlibrary::user_inter_openlibrary_detail),
        )
        .route_with_tsr(
            "/user/internet/twitchtv",
            get(user_internet::bp_inter_twitchtv::user_inter_twitchtv),
        )
        .route_with_tsr(
            "/user/internet/twitchtv/{stream_name}",
            get(user_internet::bp_inter_twitchtv::user_inter_twitchtv_detail),
        )
        .route_with_tsr(
            "/user/internet/vimeo",
            get(user_internet::bp_inter_vimeo::user_inter_vimeo),
        )
        .route_with_tsr(
            "/user/internet/vimeo/{video_id}",
            get(user_internet::bp_inter_vimeo::user_inter_vimeo_detail),
        )
        .route_with_tsr(
            "/user/internet/youtube",
            get(user_internet::bp_inter_youtube::user_inter_youtube),
        )
        .route_with_tsr(
            "/user/internet/youtube/{guid}",
            get(user_internet::bp_inter_youtube::user_inter_youtube_detail),
        )
        .route_with_tsr(
            "/user/media/book/{page}",
            get(user_media::bp_media_book::user_media_book),
        )
        .route_with_tsr(
            "/user/media/book_detail/{guid}",
            get(user_media::bp_media_book::user_media_book_detail),
        )
        .route_with_tsr(
            "/user/media/cctv",
            get(user_media::bp_media_cctv::user_media_cctv),
        )
        .route_with_tsr(
            "/user/media/game/{page}",
            get(user_media::bp_media_game::user_media_game),
        )
        .route_with_tsr(
            "/user/media/game_detail/{guid}",
            get(user_media::bp_media_game::user_media_game_detail),
        )
        .route_with_tsr(
            "/user/media/game_servers/{page}",
            get(user_media::bp_media_game_servers::user_media_game_servers),
        )
        .route_with_tsr(
            "/user/media/game_server_detail/{guid}",
            get(user_media::bp_media_game_servers::user_media_game_servers_detail),
        )
        .route_with_tsr(
            "/user/media/genre",
            get(user_media::bp_media_genre::user_media_genre),
        )
        .route_with_tsr(
            "/user/media/home_media/{page}",
            get(user_media::bp_media_home_media::user_media_home_media),
        )
        .route_with_tsr(
            "/user/media/image",
            get(user_media::bp_media_image::user_media_image),
        )
        .route_with_tsr(
            "/user/media/iradio/{page}",
            get(user_media::bp_media_iradio::user_media_iradio),
        )
        .route_with_tsr(
            "/user/media/live_tv",
            get(user_media::bp_media_tv_live::user_media_tv_live),
        )
        .route(
            "/user/metadata/object/{*object_key}",
            get(user_metadata::bp_meta_object::metadata_object_proxy),
        )
        .route_with_tsr(
            "/user/media/movie/{page}",
            get(user_media::bp_media_movie::user_media_movie),
        )
        .route_with_tsr(
            "/user/media/movie_detail/{guid}",
            get(user_media::bp_media_movie::user_media_movie_detail),
        )
        .route_with_tsr(
            "/user/media/music/{page}",
            get(user_media::bp_media_music::user_media_music),
        )
        .route_with_tsr(
            "/user/media/music_detail/{guid}",
            get(user_media::bp_media_music::user_media_music_detail),
        )
        .route_with_tsr(
            "/user/media/music_video/{page}",
            get(user_media::bp_media_music_video::user_media_music_video),
        )
        .route_with_tsr(
            "/user/media/music_video_detail/{guid}",
            get(user_media::bp_media_music_video::user_media_music_video_detail),
        )
        .route_with_tsr(
            "/user/media/new",
            get(user_media::bp_media_new::user_media_new_root),
        )
        .route_with_tsr(
            "/user/media/new/{page}",
            get(user_media::bp_media_new::user_media_new),
        )
        .route_with_tsr(
            "/user/media/physical/{page}",
            get(user_media::bp_media_physical::user_media_physical_post),
        )
        .route_with_tsr(
            "/user/media/sports/{page}",
            get(user_media::bp_media_sports::user_media_sports),
        )
        .route_with_tsr(
            "/user/media/sports_detail/{guid}",
            get(user_media::bp_media_sports::user_media_sports_detail),
        )
        .route_with_tsr(
            "/user/media/tv/{page}",
            get(user_media::bp_media_tv::user_media_tv),
        )
        .route_with_tsr(
            "/user/media/tv_detail/{guid}",
            get(user_media::bp_media_tv::user_media_tv_detail),
        )
        .route_with_tsr(
            "/user/metadata/book/{page}",
            get(user_metadata::bp_meta_book::user_metadata_book),
        )
        .route_with_tsr(
            "/user/metadata/book_detail/{guid}",
            get(user_metadata::bp_meta_book::user_metadata_book_detail),
        )
        .route_with_tsr(
            "/user/metadata/collection/{page}",
            get(user_media::bp_media_collection::user_media_collection),
        )
        .route_with_tsr(
            "/user/metadata/collection_detail/{guid}",
            get(user_media::bp_media_collection::user_media_collection_detail),
        )
        .route_with_tsr(
            "/user/metadata/game/{page}",
            get(user_metadata::bp_meta_game::user_metadata_game),
        )
        .route_with_tsr(
            "/user/metadata/game_detail/{guid}",
            get(user_metadata::bp_meta_game::user_metadata_game_detail),
        )
        .route_with_tsr(
            "/user/metadata/game_system/{page}",
            get(user_metadata::bp_meta_game_system::user_metadata_game_system),
        )
        .route_with_tsr(
            "/user/metadata/game_system_detail/{guid}",
            get(user_metadata::bp_meta_game_system::user_metadata_game_system_detail),
        )
        .route_with_tsr(
            "/user/metadata/movie/{page}",
            get(user_metadata::bp_meta_movie::user_metadata_movie),
        )
        .route_with_tsr(
            "/user/metadata/movie_detail/{guid}",
            get(user_metadata::bp_meta_movie::user_metadata_movie_detail),
        )
        // State-changing (request add/remove), so POST behind the
        // same-origin CSRF check like the other mutating routes.
        .route_with_tsr(
            "/user/metadata/movie_request/{guid}",
            post(user_metadata::bp_meta_movie::user_metadata_movie_request),
        )
        .route_with_tsr(
            "/user/metadata/movie_request_delete/{guid}",
            post(user_metadata::bp_meta_movie::user_metadata_movie_request_delete),
        )
        .route_with_tsr(
            "/user/metadata/music/{page}",
            get(user_metadata::bp_meta_music::user_metadata_music),
        )
        .route_with_tsr(
            "/user/metadata/music_band/{credit_id}/{page}",
            get(user_metadata::bp_meta_music::user_metadata_music_band),
        )
        .route_with_tsr(
            "/user/metadata/music_album/{release_id}",
            get(user_metadata::bp_meta_music::user_metadata_music_album),
        )
        .route_with_tsr(
            "/user/metadata/music_video/{page}",
            get(user_metadata::bp_meta_music_video::user_metadata_music_video),
        )
        .route_with_tsr(
            "/user/metadata/music_video_detail/{guid}",
            get(user_metadata::bp_meta_music_video::user_metadata_music_video_detail),
        )
        .route_with_tsr(
            "/user/metadata/person/{page}",
            get(user_metadata::bp_meta_person::user_metadata_person),
        )
        .route_with_tsr(
            "/user/metadata/person_detail/{guid}",
            get(user_metadata::bp_meta_person::user_metadata_person_detail),
        )
        .route_with_tsr(
            "/user/metadata/sports/{page}",
            get(user_metadata::bp_meta_sports::user_metadata_sports),
        )
        .route_with_tsr(
            "/user/metadata/sports_detail/{guid}",
            get(user_metadata::bp_meta_sports::user_metadata_sports_detail),
        )
        .route_with_tsr(
            "/user/metadata/tv/{page}",
            get(user_metadata::bp_meta_tv::user_metadata_tv),
        )
        .route_with_tsr(
            "/user/metadata/tv_detail/{guid}",
            get(user_metadata::bp_meta_tv::user_metadata_tv_detail),
        )
        .route_with_tsr(
            "/user/playback/audio",
            get(user_playback::bp_audio::user_playback_audio),
        )
        .route_with_tsr(
            "/user/playback/comic",
            get(user_playback::bp_comic::user_playback_comic),
        )
        .route_with_tsr(
            "/user/playback/video",
            get(user_playback::bp_video::user_playback_video),
        )
        .route_with_tsr(
            "/user/playback/stream/{media_guid}",
            get(user_playback::bp_video::user_playback_stream),
        )
        .route_with_tsr(
            "/user/playback/hls/start",
            post(user_playback::bp_video::user_playback_hls_start),
        )
        .route_with_tsr(
            "/user/playback/hls/stop",
            post(user_playback::bp_video::user_playback_hls_stop),
        )
        // Resume positions: the web player and the Roku channel read the
        // saved position when playback starts and report progress during
        // playback (the write is beacon-friendly, query params only). One
        // route_with_tsr for both methods: calling it twice for the same
        // path would register the trailing-slash redirect route twice and
        // panic on the MethodRouter merge.
        .route_with_tsr(
            "/user/playback/position",
            get(user_playback::bp_video::user_playback_position_read)
                .post(user_playback::bp_video::user_playback_position_write),
        )
        .route_with_tsr(
            "/user/playback/hls/{media_guid}/{selection}/{file_name}",
            get(user_playback::bp_video::user_playback_hls_segment),
        )
        .route_with_tsr("/user/hardware", get(user::bp_hardware::user_hardware))
        .route_with_tsr(
            "/user/hardware/phue",
            get(user::bp_hardware::user_hardware_phue),
        )
        .route_with_tsr(
            "/user/hardware/chromecast",
            get(user::bp_hardware::user_hardware_chromecast),
        )
        .route_with_tsr(
            "/user/hardware/chromecast/add",
            post(user::bp_hardware::user_hardware_chromecast_add),
        )
        .route_with_tsr(
            "/user/hardware/chromecast/delete/{guid}",
            post(user::bp_hardware::user_hardware_chromecast_delete),
        )
        .route_with_tsr(
            "/user/hardware/tvtuner",
            get(user::bp_hardware::user_hardware_tvtuner),
        )
        .route_with_tsr(
            "/user/hardware/globalcache",
            get(user::bp_hardware::user_hardware_globalcache),
        )
        .route_with_tsr(
            "/user/hardware/dlna",
            get(user::bp_hardware::user_hardware_dlna),
        )
        .route_with_tsr(
            "/user/hardware/onvif",
            get(user::bp_hardware::user_hardware_onvif),
        )
        .route_with_tsr(
            "/user/hardware/onvif/add",
            post(user::bp_hardware::user_hardware_onvif_add),
        )
        .route_with_tsr(
            "/user/hardware/onvif/delete/{uuid}",
            post(user::bp_hardware::user_hardware_onvif_delete),
        )
        .route_with_tsr("/user/home", get(user::bp_home::user_home))
        .route_with_tsr("/user/profile", get(user::bp_profile::user_profile))
        .route(
            // axum's default 2 MB body limit would reject larger profile
            // pictures before the handler runs; allow the handler's size cap
            // plus slack for the multipart framing overhead. The limit is
            // applied to this route's MethodRouter only — a Router-level
            // .layer() here would raise the body limit for every route
            // registered before it (axum applies Router::layer to the
            // existing routes), handing all endpoints an ~11 MB body.
            "/user/profile/photo",
            post(user::bp_profile::user_profile_photo_post).layer(DefaultBodyLimit::max(
                user::bp_profile::MAX_PROFILE_IMAGE_BYTES + 1024 * 1024,
            )),
        )
        .route(
            "/user/profile/pagination",
            post(user::bp_profile::user_profile_pagination_post),
        )
        .route(
            "/user/profile/number-format-language",
            post(user::bp_profile::user_profile_number_format_language_post),
        )
        .route_with_tsr("/user/queue", get(user::bp_queue::user_queue))
        .route("/user/search", get(user::bp_search::user_search))
        .route_with_tsr("/user/sync/{page}", get(user::bp_sync::user_sync))
        .route_with_tsr(
            "/user/user_media_movie_status",
            post(user_media::bp_media_movie::user_media_movie_status),
        )
        .route_with_tsr(
            "/user/user_media_movie_cast",
            post(user_media::bp_media_movie::user_media_movie_cast),
        )
        .route_with_tsr(
            "/user/user_metadata_movie_status",
            post(user_metadata::bp_meta_movie::user_metadata_movie_status),
        )
        .route_with_tsr(
            "/user/user_metadata_game_status",
            post(user_metadata::bp_meta_game::user_metadata_game_status),
        )
        .route_with_tsr(
            "/user/user_media_tv_status/{uuid}/{key}",
            post(user_media::bp_media_tv::user_media_tv_status),
        )
        .route_with_tsr(
            "/user/user_metadata_tv_status/{uuid}/{key}",
            post(user_metadata::bp_meta_tv::user_metadata_tv_status),
        )
        // JSON status upsert for the search result card toggles — the
        // TV-show twin of /user/user_metadata_movie_status. Distinct path
        // shape from the seeded-row route above, so both coexist.
        .route_with_tsr(
            "/user/user_metadata_tv_status",
            post(user_metadata::bp_meta_tv::user_metadata_tv_status_update),
        )
        // Per-episode and bulk (season/series) watched/rating writes for
        // the TV metadata detail page's episode browser.
        .route_with_tsr(
            "/user/user_metadata_tv_episode_status/{guid}",
            post(user_metadata::bp_meta_tv::user_metadata_tv_episode_status),
        )
        // "Invalid metadata match" report button (movies, TV shows):
        // posts {guid, kind} and inserts a dismissable admin notification.
        .route_with_tsr(
            "/user/user_metadata_invalid_match",
            post(user_metadata::bp_meta_movie::user_metadata_invalid_match),
        )
        // POST, not GET: logging out mutates server-side session state, so
        // it belongs behind the same-origin CSRF check (which only inspects
        // state-changing methods). The menus submit it as a small form.
        .route_with_tsr("/public/logout", post(public::bp_logout::public_logout))
        .route_with_tsr(
            "/public/login",
            get(public::bp_login::public_login).post(public::bp_login::public_login_post),
        )
        .nest_service(
            "/static",
            ServiceBuilder::new()
                .layer(SetResponseHeaderLayer::overriding(
                    header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("public, max-age=31536000, immutable"),
                ))
                .service(ServeDir::new("static")),
        )
        .nest_service(
            "/metadata",
            ServiceBuilder::new()
                .layer(SetResponseHeaderLayer::overriding(
                    header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("public, max-age=3600"),
                ))
                .service(ServeDir::new("metadata")),
        )
        .layer(
            AuthSessionLayer::<
                mk_lib_database::mk_lib_database_user::User,
                i64,
                SessionPgPool,
                PgPool,
            >::new(Some(sqlx_pool_rw.clone()))
            .with_config(auth_config),
        )
        .layer(SessionLayer::new(session_store))
        .route_with_tsr("/public/about", get(public::bp_about::public_about))
        .route_with_tsr("/error/401", get(bp_error::general_not_authorized))
        .route_with_tsr("/error/403", get(bp_error::general_not_administrator))
        .route_with_tsr("/error/500", get(bp_error::general_error))
        .route_with_tsr(
            "/public/forgot_password",
            get(public::bp_forgot_password::public_forgot_password)
                .post(public::bp_forgot_password::public_forgot_password_post),
        )
        .route_with_tsr(
            "/public/register",
            get(public::bp_register::public_register)
                .post(public::bp_register::public_register_post),
        )
        .route_with_tsr(
            "/health_check",
            get(public::bp_health_check::public_health_check),
        )
        .route("/metrics", get(|| async move { metric_handle.render() }))
        .layer(prometheus_layer)
        .layer(middleware::from_fn_with_state(
            app_state.clone(),
            rate_limit_auth,
        ))
        .layer(middleware::from_fn(require_same_origin))
        // CORS sits outside the CSRF middleware so widget preflights are
        // answered before routing and CORS headers also wrap the CSRF 403s.
        .layer(middleware::from_fn(cors_widget_origins))
        // Push every 5xx response to Loki with request context; the
        // LokiErrorLayer captures the underlying cause where handlers log it.
        .layer(middleware::from_fn(loki_errors::capture_server_errors))
        // Gzip compressible text responses; sits inside security_headers so
        // those headers still wrap every response.
        .layer(compression_layer.clone())
        // Outermost so its headers are added to every response, including
        // CSRF 403s and rate-limit 429s.
        .layer(middleware::from_fn(security_headers))
        .with_state(app_state);
    // add a fallback service for handling routes to unknown paths.
    // Merged in separately so it stays outside the session layer (a 404 must
    // not create or refresh a session) while still carrying security headers.
    let app = app.merge(
        Router::new()
            .fallback(bp_error::general_not_found)
            .layer(compression_layer)
            .layer(middleware::from_fn(security_headers)),
    );

    let listener = match TcpListener::bind("0.0.0.0:8080").await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Failed to bind to port 8080: {e}");
            return;
        }
    };
    if let Err(e) = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    {
        eprintln!("Server error: {e}");
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if signal::ctrl_c().await.is_err() {
            eprintln!("Failed to install Ctrl+C handler");
        }
    };

    let terminate = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut s) => s.recv().await,
            Err(e) => {
                eprintln!("Failed to install SIGTERM handler: {}", e);
                None
            }
        };
    };

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    #[test]
    fn test_compressible_content_type() {
        let allows = |content_type: Option<&'static str>| {
            let mut headers = HeaderMap::new();
            if let Some(ct) = content_type {
                headers.insert(header::CONTENT_TYPE, header::HeaderValue::from_static(ct));
            }
            compressible_content_type(
                StatusCode::OK,
                Version::HTTP_11,
                &headers,
                &Extensions::new(),
            )
        };
        // Text-like payloads are compressed, including with parameters
        // (charset) and mixed case.
        assert!(allows(Some("text/html; charset=utf-8")));
        assert!(allows(Some("TEXT/CSS")));
        assert!(allows(Some("application/javascript")));
        assert!(allows(Some("application/json")));
        assert!(allows(Some("image/svg+xml")));
        assert!(allows(Some("application/vnd.apple.mpegurl")));
        // Already-compressed or binary payloads are never compressed.
        assert!(!allows(Some("video/mp2t")));
        assert!(!allows(Some("application/octet-stream")));
        assert!(!allows(Some("image/png")));
        assert!(!allows(Some("font/woff2")));
        // No content-type (e.g. WebSocket upgrades) is never compressed.
        assert!(!allows(None));
    }

    #[test]
    fn test_compression_predicate_chain() {
        let predicate = SizeAbove::new(MIN_COMPRESSION_SIZE_BYTES)
            .and(NotForContentType::SSE)
            .and(compressible_content_type);
        // Fixed-size bodies report an exact size hint, which SizeAbove
        // prefers over a Content-Length header.
        let response = |content_type: &'static str, size: usize| {
            Response::builder()
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(vec![0u8; size]))
                .unwrap()
        };
        // Large text responses are compressed...
        assert!(predicate.should_compress(&response("text/html", 4096)));
        // ...but SSE, binary, and small responses are not.
        assert!(!predicate.should_compress(&response("text/event-stream", 4096)));
        assert!(!predicate.should_compress(&response("video/mp2t", 4096)));
        assert!(!predicate.should_compress(&response("text/html", 16)));
    }

    #[test]
    fn test_derive_signing_key_length() {
        let key = derive_signing_key(&"a".repeat(32));
        assert_eq!(key.master().len(), 64);
    }

    // The only test that mutates MKWEBAPP_SIGNING_KEY; its checks run sequentially on one thread.
    #[test]
    fn test_load_signing_key_fallback() {
        let secret = "test-signing-key-secret-0123456789"; // >= 32 chars so the derived path is taken
        let expected = derive_signing_key(secret);
        // SAFETY: this is the only test touching MKWEBAPP_SIGNING_KEY and it
        // performs its mutations sequentially on a single thread.
        unsafe { env::set_var("MKWEBAPP_SIGNING_KEY", secret) };
        assert_eq!(load_signing_key().master(), expected.master());

        for secret in ["short", ""] {
            // SAFETY: this is the only test touching MKWEBAPP_SIGNING_KEY and it
            // performs its mutations sequentially on a single thread.
            unsafe { env::set_var("MKWEBAPP_SIGNING_KEY", secret) };
            let key = load_signing_key();
            assert_eq!(key.master().len(), 64);
        }

        // SAFETY: same as above; restores the unset state for anything else in the process.
        unsafe { env::remove_var("MKWEBAPP_SIGNING_KEY") };
    }

    #[test]
    fn test_derive_signing_key_deterministic() {
        let key1 = derive_signing_key("test_secret_key_32_bytes_long!");
        let key2 = derive_signing_key("test_secret_key_32_bytes_long!");
        assert_eq!(key1.master(), key2.master());
    }

    #[test]
    fn test_derive_signing_key_different_inputs_different_keys() {
        let key1 = derive_signing_key("first_secret_key_32_bytes!");
        let key2 = derive_signing_key("second_secret_key_32_bytes!");
        assert_ne!(key1.master(), key2.master());
    }

    #[tokio::test]
    async fn test_rate_limiter_allows_within_limit() {
        let limiter = RateLimiter::new(Duration::from_secs(60), 5);
        for _ in 0..5 {
            assert!(limiter.is_allowed("192.168.1.1").await);
        }
    }

    #[tokio::test]
    async fn test_rate_limiter_blocks_over_limit() {
        let limiter = RateLimiter::new(Duration::from_secs(60), 3);
        for _ in 0..3 {
            assert!(limiter.is_allowed("10.0.0.1").await);
        }
        assert!(!limiter.is_allowed("10.0.0.1").await);
    }

    #[tokio::test]
    async fn test_rate_limiter_different_keys_independent() {
        let limiter = RateLimiter::new(Duration::from_secs(60), 2);
        assert!(limiter.is_allowed("ip1").await);
        assert!(limiter.is_allowed("ip1").await);
        assert!(!limiter.is_allowed("ip1").await);
        assert!(limiter.is_allowed("ip2").await);
        assert!(limiter.is_allowed("ip2").await);
        assert!(!limiter.is_allowed("ip2").await);
    }

    #[tokio::test]
    async fn test_rate_limiter_window_expiry() {
        let limiter = RateLimiter::new(Duration::from_millis(100), 2);
        assert!(limiter.is_allowed("temp").await);
        assert!(limiter.is_allowed("temp").await);
        assert!(!limiter.is_allowed("temp").await);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(limiter.is_allowed("temp").await);
    }

    #[tokio::test]
    async fn test_rate_limiter_gc_drops_stale_keys() {
        // last_gc is stamped at construction; after waiting more than one
        // window the next call collects the stale entry instead of keeping
        // it (and the empty key) around forever.
        let limiter = RateLimiter::new(Duration::from_millis(50), 5);
        assert!(limiter.is_allowed("old-key").await);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(limiter.is_allowed("new-key").await);
        let state = limiter.inner.read().await;
        assert!(!state.entries.contains_key("old-key"));
        assert!(state.entries.contains_key("new-key"));
    }

    #[tokio::test]
    async fn test_rate_limiter_caps_tracked_keys() {
        // Saturate the cap with distinct keys, then verify a brand-new key
        // is rejected without being inserted into the map (bounded memory
        // under an X-Forwarded-For spray) and existing keys still work.
        let limiter = RateLimiter::new(Duration::from_secs(60), 10);
        for index in 0..MAX_TRACKED_KEYS {
            assert!(limiter.is_allowed(&format!("ip-{index}")).await);
        }
        assert!(!limiter.is_allowed("overflow-key").await);
        assert!(limiter.inner.read().await.entries.len() <= MAX_TRACKED_KEYS);
        assert!(limiter.is_allowed("ip-0").await);
    }
}
