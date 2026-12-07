use axum::http::Method;
use axum::http::header;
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
    pub mod bp_monitoring;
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

/// The raw bytes of `MKWEBAPP_SIGNING_KEY` used as the HMAC key for the
/// short-lived HLS playback tokens (see `user_playback::hls_token`), or
/// `None` when the variable is unset or shorter than 32 bytes — in which
/// case token playback (e.g. Roku) is disabled and no token is ever issued
/// or accepted. Unlike the session signing key this is not hashed: HMAC
/// takes the secret directly and the value only ever authenticates HLS
/// playlist/segment fetches, never a session or cookie.
fn load_hls_token_key() -> Option<Arc<[u8]>> {
    match std::env::var("MKWEBAPP_SIGNING_KEY") {
        Ok(secret) if secret.len() >= 32 => Some(Arc::from(secret.into_bytes())),
        _ => {
            tracing::warn!(
                "MKWEBAPP_SIGNING_KEY not set or shorter than 32 bytes; \
                 HLS token playback (e.g. Roku) is disabled."
            );
            None
        }
    }
}

/// Simple in-memory rate limiter keyed by IP address.
struct RateLimiter {
    inner: RwLock<HashMap<String, Vec<Instant>>>,
    window: Duration,
    max_requests: usize,
}

impl RateLimiter {
    fn new(window: Duration, max_requests: usize) -> Self {
        Self {
            inner: RwLock::new(HashMap::new()),
            window,
            max_requests,
        }
    }

    async fn is_allowed(&self, key: &str) -> bool {
        let mut map = self.inner.write().await;
        let now = Instant::now();
        let entries = map.entry(key.to_string()).or_insert_with(Vec::new);
        entries.retain(|t| now.duration_since(*t) < self.window);
        if entries.len() >= self.max_requests {
            false
        } else {
            entries.push(now);
            true
        }
    }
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
    // Prevent client-side caching of pages that require auth.
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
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

    // Session config with security flags.
    // - secure_cookies: sent only over HTTPS (nginx ingress handles TLS).
    // - http_only: not accessible via JavaScript (mitigates XSS cookie theft).
    // - same_site: Lax allows same-site navigations but blocks cross-site POST.
    // - lifetime/max_age: session and cookie expire after 1 hour without activity.
    let session_config = SessionConfig::default()
        .with_table_name("mm_session")
        .with_secure(true)
        .with_http_only(true)
        .with_cookie_same_site(SameSite::Lax)
        // Inactivity timeout for stored sessions (sliding on activity).
        .with_lifetime(chrono::TimeDelta::seconds(3600))
        // Cookie Max-Age matches the session window; None would make it a browser-close cookie.
        .with_max_age(Some(chrono::TimeDelta::seconds(3600)));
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
    };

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
        .route_with_tsr("/admin", get(admin::bp_home::admin_home))
        .route_with_tsr("/admin/backup/{page}", get(admin::bp_backup::admin_backup))
        .route_with_tsr("/admin/cron", get(admin::bp_cron::admin_cron))
        .route_with_tsr(
            "/admin/cron_run/{guid}",
            get(admin::bp_cron::admin_cron_run),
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
        .route_with_tsr("/admin/home", get(admin::bp_home::admin_home))
        .route_with_tsr(
            "/admin/housekeeping_run/{script_name}",
            get(admin::bp_cron::admin_housekeeping_run),
        )
        .route_with_tsr("/admin/logging", get(admin::bp_logging::admin_logging))
        .route_with_tsr(
            "/admin/monitoring",
            get(admin::bp_monitoring::admin_monitoring),
        )
        .route_with_tsr(
            "/admin/library",
            get(admin::bp_library::admin_library).post(admin::bp_library::admin_library_share_add),
        )
        .route_with_tsr(
            "/admin/library_media_scan",
            get(admin::bp_library::admin_library_media_scan),
        )
        .route_with_tsr(
            "/admin/library_share_scan",
            get(admin::bp_library::admin_library_share_scan),
        )
        .route_with_tsr(
            "/admin/library/share_directories",
            get(admin::bp_library::admin_library_share_directories),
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
        .route_with_tsr("/user/home", get(user::bp_home::user_home))
        .route_with_tsr("/user/profile", get(user::bp_profile::user_profile))
        .route(
            "/user/profile/photo",
            post(user::bp_profile::user_profile_photo_post),
        )
        // axum's default 2 MB body limit would reject larger profile
        // pictures before the handler runs; allow the handler's size cap
        // plus slack for the multipart framing overhead.
        .layer(DefaultBodyLimit::max(
            user::bp_profile::MAX_PROFILE_IMAGE_BYTES + 1024 * 1024,
        ))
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
        .route_with_tsr("/public/logout", get(public::bp_logout::public_logout))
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
        // Push every 5xx response to Loki with request context; the
        // LokiErrorLayer captures the underlying cause where handlers log it.
        .layer(middleware::from_fn(loki_errors::capture_server_errors))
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
}
