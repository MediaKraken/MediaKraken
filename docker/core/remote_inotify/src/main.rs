//! remote_inotify — forwards file-change events from a MediaKraken share host
//! to the web app's `POST /api/inotify` endpoint.
//!
//! Runs on the machine that owns the media shares (the NAS, or any Linux box
//! with the share directories mounted). Everything is read from a JSON config
//! file (see `remote_inotify.example.json`): the API address (`api_ip`,
//! `api_port`, `api_tls`), the `Origin` header to present, the login
//! credentials, and the directories to watch. For every completed media-file
//! write (close-after-write) or move/rename into a watched tree it computes
//! the file's blake3 digest and posts the share-relative path plus the
//! digest. The web app then stores the digest on the matching `mm_media` row,
//! or wakes the media scanner to pick the file up if it is not known yet.
//!
//! The program logs in once through the normal `/public/login` endpoint and
//! keeps the session cookie. The web app session slides on activity, so after
//! a quiet period the next event simply triggers a transparent re-login. The
//! login endpoint is rate-limited to 10 attempts/minute, so this program
//! enforces a cooldown between login attempts and drops events rather than
//! hammering it. Accounts with 2FA (Authy) configured cannot log in from here
//! — use a dedicated account without 2FA.
//!
//! Watched directories are watched recursively: inotify is not recursive by
//! itself, so every subdirectory gets its own watch, and watches are added
//! for new directories as they appear. If a watched directory is deleted or
//! moved, the watches under it are dropped and a restart is recommended in
//! the log (the media scanner remains the backstop for anything missed).
//!
//! Usage:
//!   remote_inotify [path/to/remote_inotify.json]
//! (defaults to ./remote_inotify.json)

use inotify::{EventMask, Inotify, WatchDescriptor, WatchMask};
use reqwest::redirect::Policy;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::error::Error;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::mpsc;

const DEFAULT_CONFIG_PATH: &str = "remote_inotify.json";
const CHANNEL_BUFFER: usize = 4096;
/// The web app rate-limits /public/login to 10 attempts/minute; stay well
/// under that between attempts.
const LOGIN_COOLDOWN: Duration = Duration::from_secs(65);
/// Back off this long after the login endpoint answers 429.
const LOGIN_BACKOFF_429: Duration = Duration::from_secs(300);
/// Bound for the (mtime, size) dedupe cache; cleared wholesale when exceeded.
const DEDUPE_CACHE_MAX: usize = 20_000;
const HASH_CHUNK_SIZE: usize = 1 << 20;
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// Exactly the file kinds mkmediascanner ingests (mk_lib_common
/// `MEDIA_EXTENSION` union `SUBTITLE_EXTENSION`), so events are only sent for
/// files the scanner knows how to handle.
const DEFAULT_EXTENSIONS: [&str; 38] = [
    "webm", "mkv", "flv", "vob", "ogv", "ogg", "drc", "mng", "avi", "mov", "qt", "wmv", "wma",
    "yuv", "rm", "rmvb", "asf", "mp4", "m4p", "m4v", "mpg", "mp2", "mpeg", "mpe", "mp3", "flac",
    "mpv", "m2v", "nsv", "pdf", "lrc", "srt", "smi", "ssa", "ass", "vtt", "sub", "idx",
];

/// The file events that mean "a complete file now exists": closed after
/// being written, or renamed/moved into a watched directory. Directory
/// CREATE/DELETE/MOVED_FROM keep the recursive watch set current.
fn file_event_mask() -> WatchMask {
    WatchMask::CREATE
        | WatchMask::DELETE
        | WatchMask::CLOSE_WRITE
        | WatchMask::MOVED_FROM
        | WatchMask::MOVED_TO
}

/// One watched directory: a local path plus the optional prefix used to map
/// paths under it onto `mm_media_path`.
#[derive(Debug, Deserialize)]
struct WatchedDirectory {
    path: PathBuf,
    /// Share-relative prefix of the files under `path`, without leading or
    /// trailing slashes. Empty when `path` is the share export root itself.
    #[serde(default)]
    media_prefix: String,
}

#[derive(Debug, Deserialize)]
struct Config {
    api_ip: String,
    #[serde(default = "default_api_port")]
    api_port: u16,
    #[serde(default = "default_api_tls")]
    api_tls: bool,
    /// Value of the `Origin` header sent on every request; must be in the
    /// web app's MKWEBAPP_ALLOWED_ORIGINS or the same-origin middleware
    /// rejects the state-changing login and inotify POSTs.
    origin: String,
    username: String,
    password: String,
    /// Extensions to forward, dotless and case-insensitive. Empty means the
    /// scanner's media+subtitle list.
    #[serde(default)]
    extensions: Vec<String>,
    directories: Vec<WatchedDirectory>,
}

fn default_api_port() -> u16 {
    443
}

fn default_api_tls() -> bool {
    true
}

impl Config {
    fn base_url(&self) -> String {
        let scheme = if self.api_tls { "https" } else { "http" };
        format!("{scheme}://{}:{}", self.api_ip, self.api_port)
    }

    /// Normalized (lowercase, dotless) extension list; falls back to the
    /// scanner's media+subtitle list when the config leaves it empty.
    fn watched_extensions(&self) -> Vec<String> {
        let raw = if self.extensions.is_empty() {
            DEFAULT_EXTENSIONS.map(|ext| ext.to_string()).to_vec()
        } else {
            self.extensions.clone()
        };
        raw.into_iter()
            .map(|ext| ext.trim().trim_start_matches('.').to_ascii_lowercase())
            .filter(|ext| !ext.is_empty())
            .collect()
    }
}

fn load_config(path: &Path) -> Result<Config, Box<dyn Error>> {
    let raw = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read config file {}: {error}", path.display()))?;
    let config: Config = serde_json::from_str(&raw)
        .map_err(|error| format!("invalid config file {}: {error}", path.display()))?;
    if config.api_ip.trim().is_empty() {
        return Err("api_ip must not be empty".into());
    }
    if config.origin.trim().is_empty() {
        return Err(
            "origin must not be empty (the web app rejects state-changing requests from unknown origins)"
                .into(),
        );
    }
    if config.username.trim().is_empty() {
        return Err("username must not be empty".into());
    }
    if config.password.is_empty() {
        return Err("password must not be empty".into());
    }
    if config.directories.is_empty() {
        return Err("directories must not be empty".into());
    }
    for dir in &config.directories {
        if !dir.path.is_absolute() {
            return Err(format!("directory path must be absolute: {}", dir.path.display()).into());
        }
    }
    Ok(config)
}

/// The share-relative path to post for a file under a watched root — the
/// same shape `mm_media_path` stores: leading slash, optional prefix.
/// `None` for non-UTF-8 paths, which the scanner cannot store either.
fn media_path_for(root: &Path, media_prefix: &str, file: &Path) -> Option<String> {
    let relative = file.strip_prefix(root).ok()?.to_str()?;
    if relative.is_empty() {
        return None;
    }
    let prefix = media_prefix.trim_matches('/');
    if prefix.is_empty() {
        Some(format!("/{relative}"))
    } else {
        Some(format!("/{prefix}/{relative}"))
    }
}

fn is_watched_extension(file: &Path, extensions: &[String]) -> bool {
    let Some(ext) = file.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    extensions
        .iter()
        .any(|watched| watched.as_str() == ext.to_ascii_lowercase())
}

/// The blake3 digest of a file, streamed in chunks — lowercase hex, matching
/// what mk_lib_hash produces and what the web app validates. `io::Error`
/// (not `Box<dyn Error>`) so the closure is `Send` for `spawn_blocking`.
fn hash_file(path: &Path) -> Result<String, std::io::Error> {
    let mut file = std::fs::File::open(path).map_err(|error| {
        std::io::Error::other(format!("cannot open {}: {error}", path.display()))
    })?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; HASH_CHUNK_SIZE];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// The path component of a `Location` header value, which may be relative
/// (`/user/home`) or absolute (`https://host/user/home`).
fn location_path(location: &str) -> &str {
    let after_scheme = location
        .split_once("://")
        .map_or(location, |(_, rest)| rest);
    after_scheme
        .find('/')
        .map_or("", |index| &after_scheme[index..])
}

struct WebAuth {
    client: reqwest::Client,
    base_url: String,
    origin: String,
    username: String,
    password: String,
    /// Latest Set-Cookie from the web app (the session cookie).
    cookie: Option<String>,
    logged_in: bool,
    next_login_attempt: Instant,
}

enum PostOutcome {
    Accepted,
    /// The session is gone (expired or invalid); re-login and retry once.
    Unauthorized,
    Failed(String),
}

impl WebAuth {
    fn new(
        client: reqwest::Client,
        base_url: String,
        origin: String,
        username: String,
        password: String,
    ) -> Self {
        WebAuth {
            client,
            base_url,
            origin,
            username,
            password,
            cookie: None,
            logged_in: false,
            next_login_attempt: Instant::now(),
        }
    }

    /// Keep the newest session cookie; the web app renews it on login, and
    /// re-reading it on every response stays correct if it ever changes.
    fn update_cookie(&mut self, response: &reqwest::Response) {
        for value in response.headers().get_all(reqwest::header::SET_COOKIE) {
            let Ok(value) = value.to_str() else {
                continue;
            };
            let pair = value.split(';').next().unwrap_or("").trim();
            if !pair.is_empty() && pair.contains('=') {
                self.cookie = Some(pair.to_string());
            }
        }
    }

    /// Log in through /public/login. Enforces the cooldown so a bad
    /// credential or an unreachable web app cannot trip the 10/min login
    /// rate limit. Returns whether a session is held afterwards.
    async fn login(&mut self) -> bool {
        let now = Instant::now();
        if now < self.next_login_attempt {
            return false;
        }
        self.next_login_attempt = now + LOGIN_COOLDOWN;
        let url = format!("{}/public/login", self.base_url);
        let response = self
            .client
            .post(&url)
            .header(reqwest::header::ORIGIN, &self.origin)
            .form(&[
                ("username", self.username.as_str()),
                ("password", self.password.as_str()),
            ])
            .send()
            .await;
        let Ok(response) = response else {
            self.logged_in = false;
            eprintln!("login request to {url} failed (network); retrying on the next event");
            return false;
        };
        self.update_cookie(&response);
        let status = response.status();
        if status.is_redirection() {
            // The login handler redirects to /user/home on success and back
            // to /public/login on failure.
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default();
            let success = location_path(location).starts_with("/user/home");
            self.logged_in = success;
            if !success {
                eprintln!(
                    "login rejected (redirect to {location}); check username/password — accounts with 2FA cannot log in here"
                );
            }
            return success;
        }
        self.logged_in = false;
        if status.as_u16() == 429 {
            self.next_login_attempt = now + LOGIN_BACKOFF_429;
            eprintln!("login rate limited (HTTP 429); backing off for {LOGIN_BACKOFF_429:?}");
        } else {
            eprintln!("login failed with HTTP {status}");
        }
        false
    }

    async fn ensure_logged_in(&mut self) -> bool {
        if self.logged_in {
            return true;
        }
        self.login().await
    }

    /// POST one inotify event; the caller retries once after a re-login on
    /// Unauthorized.
    async fn post_inotify(&mut self, media_path: &str, blake3: &str) -> PostOutcome {
        let url = format!("{}/api/inotify", self.base_url);
        let mut request = self
            .client
            .post(&url)
            .header(reqwest::header::ORIGIN, &self.origin)
            .json(&json!({ "Path": media_path, "Blake3": blake3 }));
        if let Some(cookie) = &self.cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        let Ok(response) = request.send().await else {
            return PostOutcome::Failed("network error".to_string());
        };
        self.update_cookie(&response);
        let status = response.status();
        if status.is_success() {
            PostOutcome::Accepted
        } else if status.as_u16() == 401 {
            PostOutcome::Unauthorized
        } else {
            let body = response.text().await.unwrap_or_default();
            PostOutcome::Failed(format!("HTTP {status}: {body}"))
        }
    }
}

/// One candidate file event from the reader thread.
#[derive(Debug)]
struct FileEvent {
    /// Watched root the file lives under.
    root: PathBuf,
    /// Share-relative prefix for this root.
    media_prefix: String,
    /// Full local path of the file.
    file: PathBuf,
}

/// Where a watch descriptor points: the watched directory plus the watched
/// root and prefix that directory belongs to.
#[derive(Debug, Clone)]
struct WatchInfo {
    root: PathBuf,
    media_prefix: String,
    watched_dir: PathBuf,
}

/// Add watches for `dir` and every directory under it (iterative, so deep
/// trees cannot overflow a call stack). Returns the number of watches added.
fn watch_tree(
    inotify: &Inotify,
    root: &Path,
    media_prefix: &str,
    watch_info: &mut HashMap<WatchDescriptor, WatchInfo>,
) -> usize {
    let mut count = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        match inotify.watches().add(&dir, file_event_mask()) {
            Ok(wd) => {
                watch_info.insert(
                    wd.clone(),
                    WatchInfo {
                        root: root.to_path_buf(),
                        media_prefix: media_prefix.to_string(),
                        watched_dir: dir.clone(),
                    },
                );
                count += 1;
            }
            Err(error) => {
                eprintln!(
                    "failed to add inotify watch for {}: {error} (raise fs.inotify.max_user_watches if this is a watch limit)",
                    dir.display()
                );
            }
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                continue;
            };
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            }
        }
    }
    count
}

/// Drop the watch for `dir` and every watched directory under it, keeping
/// the kernel and the local map in sync (the kernel drops watches for
/// deleted inodes on its own; removed entries make `remove` a no-op that is
/// simply ignored).
fn drop_subtree_watches(
    inotify: &Inotify,
    watch_info: &mut HashMap<WatchDescriptor, WatchInfo>,
    dir: &Path,
) {
    let stale: Vec<WatchDescriptor> = watch_info
        .iter()
        .filter(|(_, info)| info.watched_dir == dir || info.watched_dir.starts_with(dir))
        .map(|(wd, _)| wd.clone())
        .collect();
    for wd in stale {
        watch_info.remove(&wd);
        let _ = inotify.watches().remove(wd);
    }
}

/// The blocking inotify loop, meant to run on its own thread via
/// `spawn_blocking`: reads events, keeps the recursive watch set current, and
/// forwards complete-file events over `tx`. It never returns; shutdown is by
/// process exit.
fn run_reader(
    mut inotify: Inotify,
    mut watch_info: HashMap<WatchDescriptor, WatchInfo>,
    tx: mpsc::Sender<FileEvent>,
) {
    let mut buffer = [0u8; 4096];
    loop {
        let events = match inotify.read_events_blocking(&mut buffer) {
            Ok(events) => events,
            Err(error) => {
                eprintln!("failed to read inotify events: {error}");
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        for event in events {
            let is_dir = event.mask.contains(EventMask::ISDIR);
            let Some(name) = event.name else {
                continue;
            };
            // Non-UTF-8 names cannot be stored as mm_media_path.
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(info) = watch_info.get(&event.wd) else {
                // The watch was dropped (deleted or moved directory).
                continue;
            };
            let full_path = info.watched_dir.join(name);
            if is_dir && event.mask.contains(EventMask::CREATE) {
                match inotify.watches().add(&full_path, file_event_mask()) {
                    Ok(wd) => {
                        watch_info.insert(
                            wd,
                            WatchInfo {
                                root: info.root.clone(),
                                media_prefix: info.media_prefix.clone(),
                                watched_dir: full_path,
                            },
                        );
                    }
                    Err(error) => {
                        eprintln!(
                            "failed to add inotify watch for new directory {}: {error} (raise fs.inotify.max_user_watches if this is a watch limit)",
                            full_path.display()
                        );
                    }
                }
            } else if is_dir
                && (event.mask.contains(EventMask::DELETE)
                    || event.mask.contains(EventMask::MOVED_FROM))
            {
                drop_subtree_watches(&inotify, &mut watch_info, &full_path);
                eprintln!(
                    "directory {} was deleted or moved; dropped its inotify watches — restart remote_inotify to watch it again",
                    full_path.display()
                );
            } else if !is_dir
                && (event.mask.contains(EventMask::CLOSE_WRITE)
                    || event.mask.contains(EventMask::MOVED_TO))
            {
                let file_event = FileEvent {
                    root: info.root.clone(),
                    media_prefix: info.media_prefix.clone(),
                    file: full_path.clone(),
                };
                // try_send: a slow or unreachable web app must not wedge the
                // reader (the kernel would drop events anyway once its queue
                // overflows), and the media scanner is the backstop.
                if tx.try_send(file_event).is_err() {
                    eprintln!(
                        "event queue full; dropping event for {} (the media scanner picks it up on its next run)",
                        full_path.display()
                    );
                }
            }
        }
    }
}

/// Filter, dedupe, hash, and forward one candidate event.
async fn handle_event(
    auth: &mut WebAuth,
    event: FileEvent,
    extensions: &[String],
    dedupe: &mut HashMap<PathBuf, (SystemTime, u64)>,
) {
    if !is_watched_extension(&event.file, extensions) {
        return;
    }
    let Some(media_path) = media_path_for(&event.root, &event.media_prefix, &event.file) else {
        return;
    };
    // The file may already be gone (deleted between event and now).
    let Ok(metadata) = tokio::fs::metadata(&event.file).await else {
        return;
    };
    if !metadata.is_file() {
        return;
    }
    let Some(modified) = metadata.modified().ok() else {
        return;
    };
    // Repeated events for an unchanged file (CLOSE_WRITE plus MOVED_TO,
    // editor re-saves) are forwarded only once per (mtime, size).
    let fingerprint = (modified, metadata.len());
    if dedupe.get(&event.file) == Some(&fingerprint) {
        return;
    }

    // Hash off the async runtime: a large file is seconds of blocking I/O.
    let hash_path = event.file.clone();
    let hash = match tokio::task::spawn_blocking(move || hash_file(&hash_path)).await {
        Ok(Ok(hash)) => hash,
        Ok(Err(error)) => {
            eprintln!("hash failed for {}: {error}", event.file.display());
            return;
        }
        Err(error) => {
            eprintln!("hash task failed for {}: {error}", event.file.display());
            return;
        }
    };

    if !auth.ensure_logged_in().await {
        eprintln!(
            "not logged in (web app unreachable or login cooldown); event for {} dropped",
            media_path
        );
        return;
    }
    let outcome = auth.post_inotify(&media_path, &hash).await;
    match outcome {
        PostOutcome::Accepted => {
            if dedupe.len() >= DEDUPE_CACHE_MAX {
                dedupe.clear();
            }
            dedupe.insert(event.file, fingerprint);
        }
        PostOutcome::Unauthorized => {
            // Session expired: re-login once and retry the event.
            if auth.ensure_logged_in().await
                && matches!(
                    auth.post_inotify(&media_path, &hash).await,
                    PostOutcome::Accepted
                )
            {
                if dedupe.len() >= DEDUPE_CACHE_MAX {
                    dedupe.clear();
                }
                dedupe.insert(event.file, fingerprint);
            } else {
                eprintln!(
                    "inotify post for {media_path} not accepted after re-login; will retry on the next event for the file"
                );
            }
        }
        PostOutcome::Failed(detail) => {
            eprintln!("inotify post for {media_path} failed: {detail}");
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let config_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_CONFIG_PATH));
    let config = load_config(&config_path)?;
    let extensions = config.watched_extensions();
    println!("remote_inotify: config from {}", config_path.display());
    println!(
        "remote_inotify: API at {}, origin {}",
        config.base_url(),
        config.origin
    );

    let client = reqwest::Client::builder()
        .redirect(Policy::none())
        .timeout(HTTP_TIMEOUT)
        .build()
        .map_err(|error| format!("failed to build HTTP client: {error}"))?;

    let mut auth = WebAuth::new(
        client,
        config.base_url(),
        config.origin.clone(),
        config.username.clone(),
        config.password.clone(),
    );
    // Best-effort initial login: surface bad credentials early, but do not
    // exit if the web app is briefly unreachable — the first event retries.
    if auth.ensure_logged_in().await {
        println!("remote_inotify: logged in as {}", config.username);
    } else {
        eprintln!(
            "remote_inotify: initial login failed; will retry on the first event (check api_ip/api_port/api_tls/origin and the credentials)"
        );
    }

    let inotify =
        Inotify::init().map_err(|error| format!("failed to initialize inotify: {error}"))?;
    let mut watch_info = HashMap::new();
    for dir in &config.directories {
        let media_prefix = dir.media_prefix.trim_matches('/');
        let count = watch_tree(&inotify, &dir.path, media_prefix, &mut watch_info);
        println!(
            "remote_inotify: watching {} ({} directories, media_prefix '{media_prefix}')",
            dir.path.display(),
            count
        );
    }
    if watch_info.is_empty() {
        return Err(
            "no inotify watches could be added; check the configured directories and fs.inotify.max_user_watches"
                .into(),
        );
    }

    let (tx, mut rx) = mpsc::channel::<FileEvent>(CHANNEL_BUFFER);
    // read_events_blocking is a blocking syscall; keep it off the runtime.
    let mut reader_handle =
        tokio::task::spawn_blocking(move || run_reader(inotify, watch_info, tx));

    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut dedupe: HashMap<PathBuf, (SystemTime, u64)> = HashMap::new();
    println!("remote_inotify: ready; forwarding file events to the web app");

    loop {
        tokio::select! {
            maybe_event = rx.recv() => {
                // Channel closed (reader task exited) → nothing left to do.
                let Some(event) = maybe_event else { break };
                handle_event(&mut auth, event, &extensions, &mut dedupe).await;
            }
            _ = tokio::signal::ctrl_c() => {
                println!("remote_inotify: received ctrl-c, shutting down");
                break;
            }
            _ = terminate.recv() => {
                println!("remote_inotify: received SIGTERM, shutting down");
                break;
            }
        }
    }

    // The reader is parked inside read_events_blocking(); bound the join so
    // shutdown stays within systemd/Docker grace windows (same as mkinotify).
    let _ = tokio::time::timeout(Duration::from_secs(5), &mut reader_handle).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_CONFIG: &str = r#"{
        "api_ip": "10.0.1.50",
        "api_port": 8443,
        "api_tls": true,
        "origin": "https://mk.example.com",
        "username": "remote_inotify",
        "password": "secret",
        "extensions": ["MKV", ".mp4"],
        "directories": [
            { "path": "/mnt/nas/movies", "media_prefix": "/movies/" },
            { "path": "/mnt/nas/tv" }
        ]
    }"#;

    fn parse_valid() -> Config {
        serde_json::from_str(VALID_CONFIG).expect("valid config parses")
    }

    #[test]
    fn config_parses_with_all_fields() {
        let config = parse_valid();
        assert_eq!(config.api_ip, "10.0.1.50");
        assert_eq!(config.api_port, 8443);
        assert!(config.api_tls);
        assert_eq!(config.origin, "https://mk.example.com");
        assert_eq!(config.username, "remote_inotify");
        assert_eq!(config.password, "secret");
        assert_eq!(config.directories.len(), 2);
        assert_eq!(config.directories[0].path, PathBuf::from("/mnt/nas/movies"));
        assert_eq!(config.directories[0].media_prefix, "/movies/");
        // media_prefix defaults to empty when omitted.
        assert_eq!(config.directories[1].media_prefix, "");
    }

    #[test]
    fn config_applies_defaults() {
        let config: Config = serde_json::from_str(
            r#"{
                "api_ip": "10.0.1.50",
                "origin": "https://mk.example.com",
                "username": "u",
                "password": "p",
                "directories": [ { "path": "/data/movies" } ]
            }"#,
        )
        .expect("config with defaults parses");
        assert_eq!(config.api_port, default_api_port());
        assert!(config.api_tls);
        assert!(config.extensions.is_empty());
    }

    #[test]
    fn config_base_url_switches_scheme() {
        let mut config = parse_valid();
        assert_eq!(config.base_url(), "https://10.0.1.50:8443");
        config.api_tls = false;
        assert_eq!(config.base_url(), "http://10.0.1.50:8443");
    }

    #[test]
    fn config_rejects_missing_required_fields() {
        for field in ["api_ip", "origin", "username", "password"] {
            let raw = VALID_CONFIG.replace(
                if field == "api_ip" {
                    r#""api_ip": "10.0.1.50","#
                } else if field == "origin" {
                    r#""origin": "https://mk.example.com","#
                } else if field == "username" {
                    r#""username": "remote_inotify","#
                } else {
                    r#""password": "secret","#
                },
                "",
            );
            assert!(
                serde_json::from_str::<Config>(&raw).is_err(),
                "missing {field} must be rejected"
            );
        }
    }

    #[test]
    fn config_extensions_normalize_and_default() {
        let config = parse_valid();
        let extensions = config.watched_extensions();
        // Lowercase, dotless, in order.
        assert_eq!(extensions, vec!["mkv", "mp4"]);

        let mut defaulted = parse_valid();
        defaulted.extensions.clear();
        let extensions = defaulted.watched_extensions();
        assert_eq!(extensions.len(), DEFAULT_EXTENSIONS.len());
        assert!(extensions.iter().any(|ext| ext == "mkv"));
        assert!(extensions.iter().any(|ext| ext == "srt"));
    }

    #[test]
    fn media_path_built_from_root_prefix_and_file() {
        let root = Path::new("/mnt/nas/movies");
        // No prefix: the watched directory is the share export root.
        assert_eq!(
            media_path_for(root, "", &root.join("Movie.mkv")),
            Some("/Movie.mkv".to_string())
        );
        assert_eq!(
            media_path_for(root, "", &root.join("Season 01/E01.mkv")),
            Some("/Season 01/E01.mkv".to_string())
        );
        // With a prefix, normalized regardless of the slashes used in config.
        assert_eq!(
            media_path_for(root, "movies", &root.join("Movie.mkv")),
            Some("/movies/Movie.mkv".to_string())
        );
        assert_eq!(
            media_path_for(root, "/movies/", &root.join("Movie.mkv")),
            Some("/movies/Movie.mkv".to_string())
        );
        // A file outside the root is not reportable.
        assert_eq!(
            media_path_for(root, "movies", Path::new("/elsewhere/Movie.mkv")),
            None
        );
    }

    #[test]
    fn extension_filter_is_case_insensitive_and_dotless() {
        let extensions = vec!["mkv".to_string(), "mp4".to_string()];
        assert!(is_watched_extension(Path::new("/a/Movie.MKV"), &extensions));
        assert!(is_watched_extension(Path::new("/a/movie.mp4"), &extensions));
        assert!(!is_watched_extension(
            Path::new("/a/notes.txt"),
            &extensions
        ));
        assert!(!is_watched_extension(
            Path::new("/a/noextension"),
            &extensions
        ));
    }

    #[test]
    fn location_path_extracts_path_from_relative_and_absolute() {
        assert_eq!(location_path("/user/home"), "/user/home");
        assert_eq!(
            location_path("https://mk.example.com/user/home"),
            "/user/home"
        );
        assert_eq!(
            location_path("http://10.0.1.50:8443/user/home"),
            "/user/home"
        );
        assert_eq!(location_path("/public/login"), "/public/login");
        assert_eq!(location_path("no-slash"), "");
    }

    #[test]
    fn hash_file_matches_known_blake3_digest() {
        let dir = std::env::temp_dir().join("remote_inotify_hash_test");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("digest.txt");
        std::fs::write(&path, b"hello world").expect("write test file");
        // blake3 of "hello world" (verified against the blake3 CLI).
        assert_eq!(
            hash_file(&path).expect("hash"),
            "d74981efa70a0c880b8d8c1985d075dbcbf679b99a5f9914e5aaf96b831a9e24"
        );
        std::fs::remove_file(&path).ok();
    }
}
