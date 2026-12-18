use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs,
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const HTTP_BIND_ADDR: &str = "127.0.0.1:7878";
const ALLOWED_HOSTS: &[&str] = &["127.0.0.1", "127.0.0.1:7878", "localhost", "localhost:7878"];
const REQUEST_HEADER_LIMIT: usize = 8 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MPV_READY_TIMEOUT: Duration = Duration::from_secs(10);
const MPV_SOCKET_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const STACK_CHECK_INTERVAL: Duration = Duration::from_secs(5);
const MEDIA_ROOT_ENV: &str = "THEATER_THIN_MEDIA_ROOT";
const AUTH_TOKEN_ENV: &str = "THEATER_THIN_TOKEN";
const SWAY_CONFIG_PREFIX: &str = "theater_thin_sway";
const SWAY_READY_TIMEOUT: Duration = Duration::from_secs(10);
/// DRM connector names for the two Pi panels: the 4K TV/receiver on HDMI and
/// the official 7" ribbon-cable DSI screen (800x480).
const HDMI_OUTPUT: &str = "HDMI-A-1";
const DSI_OUTPUT: &str = "DSI-1";
/// mpv's Wayland app id (`--wayland-app-id`); sway pins this window to HDMI.
const MPV_APP_ID: &str = "theater-video";
/// Window title of the metadata client; must match theater_thin_meta's
/// WINDOW_TITLE_MARKER (sway pins that window to the DSI panel by title).
const META_WINDOW_TITLE: &str = "theater-meta";
const META_BIN_ENV: &str = "THEATER_THIN_META_BIN";
const META_BIN_NAME: &str = "theater_thin_meta";
/// Idle-screen image shown on both panels while nothing plays. Resolved from
/// this env var first, then from next to this binary, then from the
/// compiled-in copy of src/art/K3.png; the metadata client resolves it the
/// same way, so no file has to be deployed beside the binaries.
const IDLE_IMAGE_ENV: &str = "THEATER_THIN_IDLE_IMAGE";
const IDLE_IMAGE_NAME: &str = "K3.png";
const EMBEDDED_IDLE_IMAGE: &[u8] = include_bytes!("../../../src/art/K3.png");
/// How often the display supervisor polls mpv for playback state.
const DISPLAY_TICK_INTERVAL: Duration = Duration::from_secs(1);
/// Timeout for reading replies off the mpv IPC socket.
const MPV_IPC_REPLY_TIMEOUT: Duration = Duration::from_secs(2);
/// Window after a /api/play loadfile during which the supervisor does not
/// assume mpv went idle; a slow-opening file would otherwise be clobbered by
/// the idle image load.
const MEDIA_LOAD_GRACE: Duration = Duration::from_secs(5);
/// Give up loading the idle image after this many failed attempts so a
/// missing file does not spam loadfile commands every second.
const IDLE_IMAGE_MAX_ATTEMPTS: u32 = 3;

#[derive(Debug, Clone)]
struct NowPlaying {
    state: String,
    title: String,
    path: String,
    /// Playback position in seconds; `None` while idle or unknown.
    position: Option<f64>,
    /// Total duration in seconds; `None` while idle or unknown.
    duration: Option<f64>,
}

impl Default for NowPlaying {
    fn default() -> Self {
        Self {
            state: "idle".to_string(),
            title: String::new(),
            path: String::new(),
            position: None,
            duration: None,
        }
    }
}

struct MpvController {
    child: Mutex<Option<Child>>,
    socket_path: PathBuf,
}

impl MpvController {
    fn spawn(socket_path: PathBuf, wayland_display: &str) -> std::io::Result<Self> {
        let _ = fs::remove_file(&socket_path);
        // sway composites both Pi panels; mpv renders into the window pinned to
        // HDMI via the dmabuf-wayland vo (zero-copy, no X11). --wayland-app-id
        // gives sway a stable identifier to match the video window against.
        let child = Command::new("mpv")
            .arg("--vo=dmabuf-wayland")
            .arg(format!("--wayland-app-id={MPV_APP_ID}"))
            .arg("--fs")
            .arg("--idle=yes")
            // Hold the idle-screen image on screen indefinitely instead of
            // ending playback after mpv's default image display duration.
            .arg("--image-display-duration=inf")
            .arg(format!("--input-ipc-server={}", socket_path.display()))
            .env("WAYLAND_DISPLAY", wayland_display)
            .spawn()?;
        Ok(Self {
            child: Mutex::new(Some(child)),
            socket_path,
        })
    }

    fn exited(&self) -> bool {
        if let Ok(mut guard) = self.child.lock()
            && guard
                .as_mut()
                .and_then(|child| child.try_wait().ok().flatten())
                .is_some()
        {
            return true;
        }
        false
    }

    fn wait_ready(&self) -> Result<(), String> {
        let deadline = Instant::now() + MPV_READY_TIMEOUT;
        loop {
            if self.socket_path.exists() && UnixStream::connect(&self.socket_path).is_ok() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("mpv IPC socket did not become ready".to_string());
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn send(&self, command: &str) -> Result<(), String> {
        if matches!(self.child.lock(), Ok(guard) if guard.is_none()) {
            return Err("mpv is not running".to_string());
        }
        let mut stream =
            UnixStream::connect(&self.socket_path).map_err(|e| format!("connect: {e}"))?;
        let _ = stream.set_write_timeout(Some(MPV_SOCKET_WRITE_TIMEOUT));
        stream
            .write_all(command.as_bytes())
            .map_err(|e| format!("write: {e}"))?;
        Ok(())
    }

    /// Query several properties in a single IPC round trip. Returns one `data`
    /// value per requested property, in order; entries stay `None` when the
    /// reply is missing, malformed, or the socket times out.
    fn query_properties(&self, names: &[&str]) -> Vec<Option<Value>> {
        let mut replies = vec![None; names.len()];
        let Ok(mut stream) = UnixStream::connect(&self.socket_path) else {
            return replies;
        };
        let _ = stream.set_write_timeout(Some(MPV_SOCKET_WRITE_TIMEOUT));
        let _ = stream.set_read_timeout(Some(MPV_IPC_REPLY_TIMEOUT));
        for (index, name) in names.iter().enumerate() {
            let request = json!({"command": ["get_property", name], "request_id": index + 1})
                .to_string()
                + "\n";
            if stream.write_all(request.as_bytes()).is_err() {
                return replies;
            }
        }
        let deadline = Instant::now() + MPV_IPC_REPLY_TIMEOUT;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        while replies.iter().any(Option::is_none) && Instant::now() < deadline {
            let Ok(read) = stream.read(&mut chunk) else {
                break;
            };
            if read == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..read]);
            while let Some(position) = buf.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = buf.drain(..=position).collect();
                let Ok(value) = serde_json::from_slice::<Value>(&line) else {
                    continue;
                };
                let Some(request_id) = value.get("request_id").and_then(Value::as_u64) else {
                    continue;
                };
                let index = request_id.saturating_sub(1) as usize;
                if index < replies.len() && replies[index].is_none() {
                    replies[index] = value.get("data").cloned();
                }
            }
        }
        replies
    }

    fn shutdown(&self) {
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_file(&self.socket_path);
    }
}

impl Drop for MpvController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// sway replaces cage: unlike cage (one client, no placement control), sway can
/// pin each window to a specific output via `assign`/`for_window` rules in a
/// generated config. The daemon discovers sway's Wayland socket by diffing
/// `$XDG_RUNTIME_DIR` before/after launch and exports `WAYLAND_DISPLAY` to the
/// clients it spawns itself.
struct SwayController {
    child: Mutex<Option<Child>>,
    config_path: PathBuf,
    wayland_display: String,
}

impl SwayController {
    fn spawn() -> std::io::Result<Self> {
        let config_path = sway_config_path();
        write_sway_config(&config_path)?;
        let sockets_before = runtime_wayland_sockets();
        let child = Command::new("sway").arg("-c").arg(&config_path).spawn()?;
        let wayland_display = wait_for_wayland_socket(&sockets_before).ok_or_else(|| {
            std::io::Error::new(
                ErrorKind::NotFound,
                "sway did not create a wayland socket in time",
            )
        })?;
        Ok(Self {
            child: Mutex::new(Some(child)),
            config_path,
            wayland_display,
        })
    }

    fn wayland_display(&self) -> &str {
        &self.wayland_display
    }

    fn exited(&self) -> bool {
        if let Ok(mut guard) = self.child.lock()
            && guard
                .as_mut()
                .and_then(|child| child.try_wait().ok().flatten())
                .is_some()
        {
            return true;
        }
        false
    }
}

impl Drop for SwayController {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_file(&self.config_path);
    }
}

fn sway_config_path() -> PathBuf {
    let dir = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    dir.join(format!("{SWAY_CONFIG_PREFIX}_{}.conf", std::process::id()))
}

fn write_sway_config(path: &Path) -> std::io::Result<()> {
    // sway criteria values are unanchored PCRE2 regexes, so anchor them.
    // `assign` pins each window to its output at map time; `for_window`
    // fullscreen keeps both panels edge-to-edge.
    let config = format!(
        r#"# Generated by theater_thin; do not edit.
output {HDMI_OUTPUT} background #000000 solid_color
output {DSI_OUTPUT} background #000000 solid_color

# Video surface (mpv --wayland-app-id={MPV_APP_ID}) goes to the HDMI/TV output.
assign [app_id="^{MPV_APP_ID}$"] output {HDMI_OUTPUT}
for_window [app_id="^{MPV_APP_ID}$"] fullscreen enable

# Metadata window (theater_thin_meta, matched by xdg title) goes to the DSI panel.
assign [title="^{META_WINDOW_TITLE}$"] output {DSI_OUTPUT}
for_window [title="^{META_WINDOW_TITLE}$"] fullscreen enable

default_border none
default_floating_border none
"#
    );
    fs::write(path, config)
}

fn runtime_wayland_sockets() -> Vec<PathBuf> {
    let Some(dir) = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().starts_with("wayland-"))
                .unwrap_or(false)
        })
        .collect()
}

fn wait_for_wayland_socket(before: &[PathBuf]) -> Option<String> {
    let deadline = Instant::now() + SWAY_READY_TIMEOUT;
    loop {
        for path in runtime_wayland_sockets() {
            if !before.contains(&path)
                && let Some(name) = path.file_name().and_then(|name| name.to_str())
            {
                return Some(name.to_string());
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn meta_client_bin() -> Option<PathBuf> {
    if let Some(bin) = env::var_os(META_BIN_ENV) {
        return Some(PathBuf::from(bin));
    }
    env::current_exe()
        .ok()?
        .parent()
        .map(|dir| dir.join(META_BIN_NAME))
}

fn spawn_meta_client(
    bin: &Path,
    wayland_display: &str,
    idle_image: Option<&Path>,
) -> std::io::Result<Child> {
    let mut command = Command::new(bin);
    command
        .env("WAYLAND_DISPLAY", wayland_display)
        // Force FLTK's native Wayland backend: sway only sets XWayland's
        // DISPLAY in its own environment, so daemon-spawned children cannot
        // use an X11 client.
        .env("FLTK_BACKEND", "wayland")
        .env("THEATER_THIN_API_ADDR", HTTP_BIND_ADDR);
    if let Some(image) = idle_image {
        command.env(IDLE_IMAGE_ENV, image);
    }
    command.spawn()
}

/// Idle-screen image: env var first, then K3.png next to this binary, then
/// the compiled-in copy materialized under $XDG_RUNTIME_DIR so mpv has a
/// real file to load.
fn idle_image_path() -> Option<PathBuf> {
    let candidate = env::var_os(IDLE_IMAGE_ENV)
        .map(PathBuf::from)
        .or_else(|| {
            env::current_exe()
                .ok()?
                .parent()
                .map(|dir| dir.join(IDLE_IMAGE_NAME))
        })
        .filter(|path| path.is_file());
    if let Some(candidate) = candidate {
        return Some(candidate);
    }
    let dir = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let embedded = dir.join("theater_thin_idle.png");
    match fs::write(&embedded, EMBEDDED_IDLE_IMAGE) {
        Ok(()) => Some(embedded),
        Err(e) => {
            eprintln!(
                "warning: failed to write embedded idle image to {}: {e}",
                embedded.display()
            );
            None
        }
    }
}

/// Whether mpv's current file is the idle image (exact match on the path we
/// passed to loadfile, or a canonicalized match).
fn is_idle_image_file(filename: &str, idle_image: &Path) -> bool {
    if filename.is_empty() {
        return false;
    }
    filename == idle_image.to_string_lossy().as_ref()
        || Path::new(filename)
            .canonicalize()
            .is_ok_and(|path| path == idle_image)
}

fn file_stem_of(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or_default()
}

fn finite_number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

/// Keeps both idle screens and the now-playing metadata in sync with what mpv
/// is actually doing: loads the idle image onto the HDMI panel whenever mpv
/// goes idle (startup, stop, natural end of playback) and publishes
/// position/duration while real media plays. The metadata client on the DSI
/// panel renders the LCD side from the same now-playing state.
fn spawn_display_supervisor(
    controller: Arc<MpvController>,
    now_playing: Arc<Mutex<NowPlaying>>,
    idle_image: Option<PathBuf>,
    last_load: Arc<AtomicU64>,
) {
    thread::spawn(move || {
        let mut image_attempts = 0u32;
        loop {
            thread::sleep(DISPLAY_TICK_INTERVAL);
            let replies = controller.query_properties(&[
                "idle-active",
                "filename",
                "time-pos",
                "duration",
                "eof-reached",
            ]);
            let idle_active = replies
                .first()
                .and_then(|reply| reply.as_ref())
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let filename = replies
                .get(1)
                .and_then(|reply| reply.as_ref())
                .and_then(Value::as_str)
                .unwrap_or_default();
            let idle_image_shown = idle_image
                .as_deref()
                .is_some_and(|image| is_idle_image_file(filename, image));

            let mut guard = match now_playing.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };

            if !idle_active && !idle_image_shown {
                // Real media is loaded: publish its playback metadata.
                image_attempts = 0;
                if guard.state == "idle" {
                    guard.state = "playing".to_string();
                }
                if guard.title.is_empty() && !filename.is_empty() {
                    guard.title = file_stem_of(filename);
                    guard.path = filename.to_string();
                }
                guard.position = finite_number(replies.get(2).and_then(|r| r.as_ref()));
                guard.duration = finite_number(replies.get(3).and_then(|r| r.as_ref()));
            } else if idle_active {
                // mpv holds nothing right now. Right after /api/play the file
                // may still be opening, so only fall back to the idle screen
                // once the load grace window has passed or playback ended.
                let last = last_load.load(Ordering::Relaxed);
                let still_loading = last != 0
                    && now_millis().saturating_sub(last)
                        < MEDIA_LOAD_GRACE.as_millis().try_into().unwrap_or(u64::MAX);
                let ended = replies
                    .get(4)
                    .and_then(|reply| reply.as_ref())
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if ended || !still_loading {
                    if !idle_image_shown
                        && image_attempts < IDLE_IMAGE_MAX_ATTEMPTS
                        && let Some(image) = &idle_image
                    {
                        image_attempts += 1;
                        let command =
                            json!({"command": ["loadfile", image.to_string_lossy(), "replace"]})
                                .to_string()
                                + "\n";
                        if controller.send(&command).is_err() {
                            eprintln!("failed to send idle image loadfile to mpv");
                        }
                    }
                    guard.state = "idle".to_string();
                    guard.title.clear();
                    guard.path.clear();
                    guard.position = None;
                    guard.duration = None;
                }
            } else {
                // The idle image itself is the current file: stay idle.
                guard.state = "idle".to_string();
                guard.title.clear();
                guard.path.clear();
                guard.position = None;
                guard.duration = None;
            }
        }
    });
}

fn runtime_socket_path() -> PathBuf {
    let dir = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    dir.join(format!("theater_thin_mpv_{}.sock", std::process::id()))
}

fn media_root() -> Option<PathBuf> {
    env::var_os(MEDIA_ROOT_ENV)
        .map(PathBuf::from)
        .and_then(|p| p.canonicalize().ok())
}

fn auth_token() -> Option<String> {
    env::var(AUTH_TOKEN_ENV).ok().filter(|s| !s.is_empty())
}

fn main() {
    check_drm_device();

    if env::var_os("XDG_RUNTIME_DIR").is_none() {
        eprintln!("error: XDG_RUNTIME_DIR is not set; sway needs it for its Wayland/IPC sockets");
        return;
    }

    let runtime = match tokio::runtime::Builder::new_current_thread().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("failed to build tokio runtime: {e}");
            return;
        }
    };
    let _server = runtime.block_on(
        mk_lib_network::mk_lib_network_mediakraken::mk_lib_network_find_mediakraken_server(),
    );

    let sway = match SwayController::spawn() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Failed to launch sway: {e}");
            return;
        }
    };

    let socket_path = runtime_socket_path();
    let controller = match MpvController::spawn(socket_path, sway.wayland_display()) {
        Ok(c) => Arc::new(c),
        Err(e) => {
            eprintln!("Failed to launch mpv: {e}");
            return;
        }
    };

    if let Err(e) = controller.wait_ready() {
        eprintln!("mpv readiness check failed: {e}");
    }

    let idle_image = idle_image_path();
    if idle_image.is_none() {
        eprintln!(
            "warning: {IDLE_IMAGE_NAME} not found (set {IDLE_IMAGE_ENV} to override); idle screens stay blank"
        );
    }

    // Metadata client on the DSI panel: a side display, so a missing or
    // crashed instance only costs the metadata screen, never the video stack.
    let meta_bin = meta_client_bin();
    let mut meta_child = None;
    match meta_bin.as_deref() {
        Some(bin) if bin.is_file() => {
            match spawn_meta_client(bin, sway.wayland_display(), idle_image.as_deref()) {
                Ok(child) => meta_child = Some(child),
                Err(e) => eprintln!("Failed to launch metadata client: {e}"),
            }
        }
        Some(bin) => eprintln!(
            "warning: metadata client {} is not a file; DSI metadata screen disabled",
            bin.display()
        ),
        None => {
            eprintln!("warning: metadata client binary not found; DSI metadata screen disabled")
        }
    }

    let token = auth_token();
    let media_root = media_root();
    if media_root.is_none() {
        eprintln!("warning: {MEDIA_ROOT_ENV} not set; /api/play will be rejected");
    }
    if token.is_none() {
        eprintln!("warning: {AUTH_TOKEN_ENV} not set; control endpoints will be rejected");
    }

    let now_playing = Arc::new(Mutex::new(NowPlaying::default()));
    let last_load = Arc::new(AtomicU64::new(0));
    run_http_api(
        Arc::clone(&controller),
        token,
        media_root,
        Arc::clone(&now_playing),
        Arc::clone(&last_load),
    );
    spawn_display_supervisor(
        Arc::clone(&controller),
        now_playing,
        idle_image.clone(),
        last_load,
    );

    // Only supervise the meta client if its binary exists; a missing binary is
    // a deployment problem respawn cannot fix, and retrying would spam logs.
    let meta_bin = meta_bin.filter(|bin| bin.is_file());
    supervise_stack(
        &sway,
        &controller,
        meta_bin.as_deref(),
        idle_image.as_deref(),
        &mut meta_child,
    );
}

fn supervise_stack(
    sway: &SwayController,
    mpv: &MpvController,
    meta_bin: Option<&Path>,
    idle_image: Option<&Path>,
    meta_child: &mut Option<Child>,
) {
    // The HTTP API runs on background threads; this loop only supervises the
    // display stack. If sway or mpv dies, exit so the service supervisor
    // (systemd Restart=) restarts the whole stack. The metadata client is a
    // side display and gets respawned in place instead.
    loop {
        thread::sleep(STACK_CHECK_INTERVAL);
        if sway.exited() {
            eprintln!("sway exited; exiting for restart");
            break;
        }
        if mpv.exited() {
            eprintln!("mpv exited; exiting for restart");
            break;
        }

        let meta_died = meta_child
            .as_mut()
            .map(|child| child.try_wait().ok().flatten().is_some())
            .unwrap_or(true);
        if meta_died && let Some(bin) = meta_bin {
            if let Some(mut dead) = meta_child.take() {
                let _ = dead.wait();
            }
            match spawn_meta_client(bin, sway.wayland_display(), idle_image) {
                Ok(child) => *meta_child = Some(child),
                Err(e) => eprintln!("metadata client respawn failed: {e}"),
            }
        }
    }

    if let Some(mut child) = meta_child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn check_drm_device() {
    let has_card = fs::read_dir("/dev/dri")
        .map(|entries| {
            entries
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with("card"))
        })
        .unwrap_or(false);
    if !has_card {
        eprintln!(
            "warning: no /dev/dri/card* device found; the sway/DRM display stack will not start without one"
        );
    }
}

fn run_http_api(
    controller: Arc<MpvController>,
    token: Option<String>,
    media_root: Option<PathBuf>,
    now_playing: Arc<Mutex<NowPlaying>>,
    last_load: Arc<AtomicU64>,
) {
    thread::spawn(move || {
        let listener = match TcpListener::bind(HTTP_BIND_ADDR) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("Failed to bind HTTP API at {HTTP_BIND_ADDR}: {e}");
                return;
            }
        };

        for stream_result in listener.incoming() {
            match stream_result {
                Ok(stream) => {
                    let controller = Arc::clone(&controller);
                    let token = token.clone();
                    let media_root = media_root.clone();
                    let now_playing = Arc::clone(&now_playing);
                    let last_load = Arc::clone(&last_load);
                    thread::spawn(move || {
                        if let Err(e) = handle_client(
                            stream,
                            &controller,
                            token.as_deref(),
                            media_root.as_deref(),
                            &now_playing,
                            &last_load,
                        ) {
                            eprintln!("HTTP API request failed: {e}");
                        }
                    });
                }
                Err(e) => eprintln!("Failed to accept HTTP client: {e}"),
            }
        }
    });
}

fn handle_client(
    mut stream: TcpStream,
    controller: &MpvController,
    token: Option<&str>,
    media_root: Option<&Path>,
    now_playing: &Mutex<NowPlaying>,
    last_load: &AtomicU64,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(REQUEST_TIMEOUT))?;
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;

    let raw = read_request_head(&mut stream)?;
    if raw.is_empty() {
        return Ok(());
    }
    let head = String::from_utf8_lossy(&raw);
    let mut lines = head.lines();
    let Some(request_line) = lines.next() else {
        return Ok(());
    };

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();

    let mut host_ok = false;
    let mut auth_header: Option<String> = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "host" if ALLOWED_HOSTS.iter().any(|h| h.eq_ignore_ascii_case(value)) => {
                host_ok = true;
            }
            "authorization" => auth_header = Some(value.to_string()),
            _ => {}
        }
    }

    if !host_ok {
        return write_response(
            &mut stream,
            "400 Bad Request",
            &json!({"error": "invalid or missing Host header"}).to_string(),
        );
    }

    let (path, query) = split_target(target);
    let query_map = parse_query(query);

    let (status, body) = route_request(
        method,
        path,
        &query_map,
        controller,
        token,
        auth_header.as_deref(),
        media_root,
        now_playing,
        last_load,
    );
    write_response(&mut stream, status, &body)
}

fn read_request_head(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        if buf.len() > REQUEST_HEADER_LIMIT {
            return Err(std::io::Error::new(
                ErrorKind::InvalidData,
                "request headers exceed limit",
            ));
        }
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    Ok(buf)
}

fn write_response(stream: &mut TcpStream, status: &str, body: &str) -> std::io::Result<()> {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes())?;
    stream.flush()
}

#[allow(clippy::too_many_arguments)]
fn route_request(
    method: &str,
    path: &str,
    query: &HashMap<String, String>,
    controller: &MpvController,
    token: Option<&str>,
    auth_header: Option<&str>,
    media_root: Option<&Path>,
    now_playing: &Mutex<NowPlaying>,
    last_load: &AtomicU64,
) -> (&'static str, String) {
    if method == "GET" && path == "/api/health" {
        return (
            "200 OK",
            json!({"status": "ok", "service": "theater_thin"}).to_string(),
        );
    }

    // Unauthenticated on purpose: theater_thin_meta polls this from the DSI
    // panel and carries no token (localhost-only binding, like /api/health).
    if method == "GET" && path == "/api/nowplaying" {
        let snapshot = match now_playing.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        return (
            "200 OK",
            json!({
                "state": snapshot.state,
                "title": snapshot.title,
                "path": snapshot.path,
                "position": snapshot.position,
                "duration": snapshot.duration,
            })
            .to_string(),
        );
    }

    if !is_authorized(token, auth_header) {
        return (
            "401 Unauthorized",
            json!({"error": "unauthorized"}).to_string(),
        );
    }

    match (method, path) {
        ("POST", "/api/play") => {
            let Some(path_param) = query.get("path") else {
                return (
                    "400 Bad Request",
                    json!({"error": "missing required query parameter: path"}).to_string(),
                );
            };
            let Some(root) = media_root else {
                return (
                    "503 Service Unavailable",
                    json!({"error": "media root not configured"}).to_string(),
                );
            };
            let resolved = match resolve_within(root, path_param) {
                Ok(p) => p,
                Err(e) => {
                    return (
                        "400 Bad Request",
                        json!({"error": "invalid path", "detail": e}).to_string(),
                    );
                }
            };
            let cmd = json!({
                "command": ["loadfile", resolved.to_string_lossy(), "replace"],
            })
            .to_string()
                + "\n";
            let result = send_with_status(
                controller,
                &cmd,
                "playing",
                json!({"path": resolved.to_string_lossy()}),
            );
            if result.0 == "200 OK" {
                last_load.store(now_millis(), Ordering::Relaxed);
                let title = resolved
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default();
                set_now_playing(now_playing, "playing", &title, &resolved.to_string_lossy());
            }
            result
        }
        ("POST", "/api/pause") => {
            let result = send_with_status(
                controller,
                &json!({"command": ["set_property", "pause", true]}).to_string(),
                "paused",
                Value::Null,
            );
            if result.0 == "200 OK" {
                set_now_playing_state(now_playing, "paused");
            }
            result
        }
        ("POST", "/api/resume") => {
            let result = send_with_status(
                controller,
                &json!({"command": ["set_property", "pause", false]}).to_string(),
                "resumed",
                Value::Null,
            );
            if result.0 == "200 OK" {
                set_now_playing_state(now_playing, "playing");
            }
            result
        }
        ("POST", "/api/stop") => {
            let result = send_with_status(
                controller,
                &json!({"command": ["stop"]}).to_string(),
                "stopped",
                Value::Null,
            );
            if result.0 == "200 OK" {
                set_now_playing(now_playing, "idle", "", "");
            }
            result
        }
        _ => (
            "404 Not Found",
            json!({
                "error": "not found",
                "supported": [
                    "GET /api/health",
                    "GET /api/nowplaying",
                    "POST /api/play?path=<file>",
                    "POST /api/pause",
                    "POST /api/resume",
                    "POST /api/stop",
                ],
            })
            .to_string(),
        ),
    }
}

fn set_now_playing(now_playing: &Mutex<NowPlaying>, state: &str, title: &str, path: &str) {
    if let Ok(mut guard) = now_playing.lock() {
        guard.state = state.to_string();
        guard.title = title.to_string();
        guard.path = path.to_string();
        guard.position = None;
        guard.duration = None;
    }
}

fn set_now_playing_state(now_playing: &Mutex<NowPlaying>, state: &str) {
    if let Ok(mut guard) = now_playing.lock() {
        guard.state = state.to_string();
    }
}

fn send_with_status(
    controller: &MpvController,
    command: &str,
    ok_status: &str,
    extra: Value,
) -> (&'static str, String) {
    let payload = if !command.ends_with('\n') {
        format!("{command}\n")
    } else {
        command.to_string()
    };
    match controller.send(&payload) {
        Ok(()) => {
            let mut value = json!({"status": ok_status});
            if let (Some(obj), Some(extra_obj)) = (value.as_object_mut(), extra.as_object()) {
                for (k, v) in extra_obj {
                    obj.insert(k.clone(), v.clone());
                }
            }
            ("200 OK", value.to_string())
        }
        Err(e) => (
            "500 Internal Server Error",
            json!({"error": "mpv command failed", "detail": e}).to_string(),
        ),
    }
}

fn is_authorized(expected: Option<&str>, header: Option<&str>) -> bool {
    let Some(expected) = expected else {
        return false;
    };
    let Some(header) = header else {
        return false;
    };
    let provided = header.strip_prefix("Bearer ").unwrap_or(header).trim();
    constant_time_eq(expected.as_bytes(), provided.as_bytes())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn resolve_within(root: &Path, requested: &str) -> Result<PathBuf, String> {
    let candidate = Path::new(requested);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    let canonical = joined
        .canonicalize()
        .map_err(|e| format!("canonicalize: {e}"))?;
    if !canonical.starts_with(root) {
        return Err("path escapes media root".to_string());
    }
    if !canonical.is_file() {
        return Err("not a regular file".to_string());
    }
    Ok(canonical)
}

fn split_target(target: &str) -> (&str, &str) {
    target.split_once('?').unwrap_or((target, ""))
}

fn parse_query(query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(url_decode(key), url_decode(value));
    }
    map
}

fn url_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fake mpv IPC endpoint: answers every get_property, but writes the
    /// replies back out of order so reply matching by request_id is covered.
    fn fake_mpv(socket_path: &Path) -> thread::JoinHandle<()> {
        let listener =
            std::os::unix::net::UnixListener::bind(socket_path).expect("bind fake mpv socket");
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept fake mpv client");
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while buf.iter().filter(|byte| **byte == b'\n').count() < 5 {
                let read = stream.read(&mut chunk).expect("read commands");
                assert!(read > 0, "client closed early");
                buf.extend_from_slice(&chunk[..read]);
            }
            let mut replies = Vec::new();
            for line in buf.split(|byte| *byte == b'\n') {
                if line.is_empty() {
                    continue;
                }
                let value: Value = serde_json::from_slice(line).expect("command json");
                let name = value["command"][1].as_str().expect("property name");
                let request_id = value["request_id"].as_u64().expect("request id");
                let data = match name {
                    "idle-active" => json!(true),
                    "filename" => json!("/media/movie.mkv"),
                    "time-pos" => json!(42.5),
                    "duration" => json!(120.0),
                    "eof-reached" => json!(false),
                    other => panic!("unexpected property {other}"),
                };
                replies.push(json!({"request_id": request_id, "data": data}).to_string() + "\n");
            }
            for reply in replies.into_iter().rev() {
                stream.write_all(reply.as_bytes()).expect("write reply");
            }
        })
    }

    #[test]
    fn query_properties_returns_data_per_requested_property() {
        let socket_path =
            env::temp_dir().join(format!("theater_thin_ipc_test_{}.sock", std::process::id()));
        let _ = fs::remove_file(&socket_path);
        let server = fake_mpv(&socket_path);
        let controller = MpvController {
            child: Mutex::new(None),
            socket_path: socket_path.clone(),
        };
        let replies = controller.query_properties(&[
            "idle-active",
            "filename",
            "time-pos",
            "duration",
            "eof-reached",
        ]);
        server.join().expect("fake mpv thread");
        assert_eq!(replies[0].as_ref().and_then(Value::as_bool), Some(true));
        assert_eq!(
            replies[1].as_ref().and_then(Value::as_str),
            Some("/media/movie.mkv")
        );
        assert_eq!(replies[2].as_ref().and_then(Value::as_f64), Some(42.5));
        assert_eq!(replies[3].as_ref().and_then(Value::as_f64), Some(120.0));
        assert_eq!(replies[4].as_ref().and_then(Value::as_bool), Some(false));
        let _ = fs::remove_file(&socket_path);
    }

    #[test]
    fn finite_number_rejects_non_numeric_and_infinite_values() {
        assert_eq!(finite_number(Some(&json!(12.5))), Some(12.5));
        assert_eq!(finite_number(Some(&json!(null))), None);
        assert_eq!(finite_number(Some(&json!("42"))), None);
        assert_eq!(finite_number(None), None);
    }
}
