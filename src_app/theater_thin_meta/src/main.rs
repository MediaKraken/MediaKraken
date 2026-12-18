use crossbeam_channel::unbounded;
use fltk::{
    app,
    enums::{Align, Color, FrameType},
    frame::Frame,
    image::{PngImage, SharedImage},
    prelude::*,
    widget::Widget,
    window::Window,
};
use serde_json::Value;
use std::{
    env,
    error::Error,
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    time::Duration,
};

const DEFAULT_API_ADDR: &str = "127.0.0.1:7878";
const API_ADDR_ENV: &str = "THEATER_THIN_API_ADDR";
/// Window title matched by theater_thin's sway rule
/// `assign [title="^theater-meta$"] output DSI-1`, which pins this window to
/// the 7" DSI panel. The undecorated FLTK Wayland backend sets the xdg-shell
/// title from the window label, so keep this string in sync with the daemon.
const WINDOW_TITLE_MARKER: &str = "theater-meta";
const NOWPLAYING_PATH: &str = "/api/nowplaying";
const POLL_INTERVAL_SECONDS: f64 = 1.0;
const HTTP_TIMEOUT: Duration = Duration::from_secs(2);

const SCREEN_WIDTH: i32 = 800;
const SCREEN_HEIGHT: i32 = 480;
/// Idle-screen image. The daemon passes its resolved path through this env
/// var; otherwise a K3.png next to this binary is used; otherwise the
/// compiled-in copy of src/art/K3.png is decoded from memory.
const IDLE_IMAGE_ENV: &str = "THEATER_THIN_IDLE_IMAGE";
const IDLE_IMAGE_NAME: &str = "K3.png";
const EMBEDDED_IDLE_IMAGE: &[u8] = include_bytes!("../../../src/art/K3.png");

/// Progress bar geometry: a dark track with an inset colored fill.
const TRACK_X: i32 = 40;
const TRACK_Y: i32 = 264;
const TRACK_WIDTH: i32 = 720;
const TRACK_HEIGHT: i32 = 20;
const FILL_INSET: i32 = 1;
const FILL_WIDTH: i32 = TRACK_WIDTH - 2 * FILL_INSET;
const FILL_HEIGHT: i32 = TRACK_HEIGHT - 2 * FILL_INSET;

#[derive(Debug, Clone, Default, PartialEq)]
struct NowPlaying {
    state: String,
    title: String,
    path: String,
    /// Playback position in seconds; `None` while idle or unknown.
    position: Option<f64>,
    /// Total duration in seconds; `None` while idle or unknown.
    duration: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum MetaMsg {
    Poll,
}

/// Every widget the metadata screen draws with, plus the mode the screen is
/// currently showing so idle/playback switches only fire on change.
struct Ui {
    idle_image: Option<Widget>,
    title: Frame,
    status: Frame,
    track: Frame,
    fill: Frame,
    clock: Frame,
    path: Frame,
    showing_idle_image: Option<bool>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let api_addr = env::var(API_ADDR_ENV).unwrap_or_else(|_| DEFAULT_API_ADDR.to_string());

    let app = app::App::default();

    let mut window = Window::default().with_size(SCREEN_WIDTH, SCREEN_HEIGHT);
    window.set_label(WINDOW_TITLE_MARKER);
    // Undecorated on purpose: FLTK's Wayland backend only sets the xdg-shell
    // title reliably for unframed windows (app_id would need libdecor), and
    // sway matches this window by title.
    window.set_border(false);
    window.set_color(Color::Black);

    // Idle image sits behind the metadata widgets; created after the window
    // so it becomes its child, and custom-drawn so it stays aspect-correct
    // and centered instead of relying on widget image scaling.
    let mut idle_image = load_idle_image();
    if let Some(image) = idle_image.as_mut() {
        image.hide();
    }

    let mut frame_title = Frame::new(20, 24, 760, 176, "");
    frame_title.set_frame(FrameType::FlatBox);
    frame_title.set_color(Color::Black);
    frame_title.set_label_size(40);
    frame_title.set_label_color(Color::White);
    frame_title.set_align(Align::Center | Align::Wrap);

    let mut frame_status = Frame::new(20, 208, 760, 44, "");
    frame_status.set_frame(FrameType::FlatBox);
    frame_status.set_color(Color::Black);
    frame_status.set_label_size(24);
    frame_status.set_label_color(Color::Light2);
    frame_status.set_align(Align::Center);

    let mut frame_track = Frame::new(TRACK_X, TRACK_Y, TRACK_WIDTH, TRACK_HEIGHT, "");
    frame_track.set_frame(FrameType::FlatBox);
    frame_track.set_color(Color::Dark3);

    let mut frame_fill = Frame::new(
        TRACK_X + FILL_INSET,
        TRACK_Y + FILL_INSET,
        0,
        FILL_HEIGHT,
        "",
    );
    frame_fill.set_frame(FrameType::FlatBox);
    frame_fill.set_color(Color::Green);

    let mut frame_clock = Frame::new(20, 292, 760, 30, "");
    frame_clock.set_frame(FrameType::FlatBox);
    frame_clock.set_color(Color::Black);
    frame_clock.set_label_size(18);
    frame_clock.set_label_color(Color::Light2);
    frame_clock.set_align(Align::Center);

    let mut frame_path = Frame::new(20, 330, 760, 130, "");
    frame_path.set_frame(FrameType::FlatBox);
    frame_path.set_color(Color::Black);
    frame_path.set_label_size(16);
    frame_path.set_label_color(Color::Light2);
    frame_path.set_align(Align::Center | Align::Wrap);

    window.end();
    window.fullscreen(true);
    window.show();

    let mut ui = Ui {
        idle_image,
        title: frame_title,
        status: frame_status,
        track: frame_track,
        fill: frame_fill,
        clock: frame_clock,
        path: frame_path,
        showing_idle_image: None,
    };

    let (sender, receiver) = unbounded::<MetaMsg>();
    app::add_timeout3(POLL_INTERVAL_SECONDS, move |handle: app::TimeoutHandle| {
        let _ = sender.send(MetaMsg::Poll);
        // add_timeout3 is one-shot; re-arm from inside the callback.
        app::repeat_timeout3(POLL_INTERVAL_SECONDS, handle);
    });

    let mut error_logged = false;
    render(&mut ui, &api_addr, &mut error_logged);

    while app.wait() {
        if receiver.try_recv().is_ok() {
            render(&mut ui, &api_addr, &mut error_logged);
        }
    }

    Ok(())
}

/// Idle-screen image widget: prefers a file (env var, then K3.png next to
/// this binary) and falls back to the compiled-in copy of src/art/K3.png, so
/// the panel works even when no file was deployed beside the binary.
fn load_idle_image() -> Option<Widget> {
    if let Some(path) = idle_image_path()
        && let Ok(image) = SharedImage::load(&path)
    {
        return Some(idle_image_widget(image));
    }
    let image = PngImage::from_data(EMBEDDED_IDLE_IMAGE).ok()?;
    Some(idle_image_widget(image))
}

/// Build the full-screen widget that blits the image aspect-correct and
/// centered; scales it once up front so draws are plain blits.
fn idle_image_widget<I: ImageExt + 'static>(image: I) -> Widget {
    let (width, height) = fit_inside(image.w(), image.h(), SCREEN_WIDTH, SCREEN_HEIGHT);
    let mut image = image.copy_sized(width, height);
    let x = (SCREEN_WIDTH - width) / 2;
    let y = (SCREEN_HEIGHT - height) / 2;
    let mut widget = Widget::new(0, 0, SCREEN_WIDTH, SCREEN_HEIGHT, "");
    widget.draw(move |_w: &mut Widget| {
        image.draw(x, y, width, height);
    });
    widget
}

fn idle_image_path() -> Option<PathBuf> {
    let candidate = env::var_os(IDLE_IMAGE_ENV).map(PathBuf::from).or_else(|| {
        env::current_exe()
            .ok()?
            .parent()
            .map(|dir| dir.join(IDLE_IMAGE_NAME))
    })?;
    candidate.is_file().then_some(candidate)
}

/// Scale (src_w, src_h) down to fit inside (max_w, max_h) without upscaling.
fn fit_inside(src_w: i32, src_h: i32, max_w: i32, max_h: i32) -> (i32, i32) {
    let scale = (max_w as f64 / src_w as f64)
        .min(max_h as f64 / src_h as f64)
        .min(1.0);
    (
        (src_w as f64 * scale).round() as i32,
        (src_h as f64 * scale).round() as i32,
    )
}

fn render(ui: &mut Ui, api_addr: &str, error_logged: &mut bool) {
    match fetch_now_playing(api_addr) {
        Ok(np) => {
            *error_logged = false;
            set_mode(ui, np.state != "idle");
            let (title_text, status_text, status_color) = match np.state.as_str() {
                "playing" => (display_title(&np), "PLAYING", Color::Green),
                "paused" => (display_title(&np), "PAUSED", Color::Yellow),
                _ => ("MediaKraken Theater".to_string(), "NO MEDIA", Color::Light2),
            };
            ui.title.set_label(&title_text);
            ui.status.set_label(status_text);
            ui.status.set_label_color(status_color);
            ui.path.set_label(&np.path);
            set_progress(ui, &np);
        }
        Err(error) => {
            if !*error_logged {
                eprintln!("nowplaying poll failed: {error}");
                *error_logged = true;
            }
            // Keep the text widgets up on a connection error so the panel
            // says why it changed instead of going to the idle image.
            set_mode(ui, true);
            ui.title.set_label("MediaKraken Theater");
            ui.status.set_label("CONNECTING...");
            ui.status.set_label_color(Color::Light2);
            ui.path.set_label("");
            set_progress(ui, &NowPlaying::default());
        }
    }
}

/// Swap between the idle image and the metadata widgets; only touches widget
/// visibility when the mode actually changes.
fn set_mode(ui: &mut Ui, metadata: bool) {
    let want_image = !metadata && ui.idle_image.is_some();
    if ui.showing_idle_image == Some(want_image) {
        return;
    }
    ui.showing_idle_image = Some(want_image);
    if let Some(image) = ui.idle_image.as_mut() {
        if want_image {
            image.show();
        } else {
            image.hide();
        }
    }
    for frame in [
        &mut ui.title,
        &mut ui.status,
        &mut ui.track,
        &mut ui.fill,
        &mut ui.clock,
        &mut ui.path,
    ] {
        if want_image {
            frame.hide();
        } else {
            frame.show();
        }
    }
}

fn set_progress(ui: &mut Ui, np: &NowPlaying) {
    let fraction = match (np.position, np.duration) {
        (Some(position), Some(duration)) if duration > 0.0 => {
            Some((position / duration).clamp(0.0, 1.0))
        }
        _ => None,
    };
    let fill_width = fraction
        .map(|fraction| (fraction * FILL_WIDTH as f64).round() as i32)
        .unwrap_or(0)
        .max(0);
    ui.fill.set_size(fill_width, FILL_HEIGHT);
    ui.fill.set_color(match np.state.as_str() {
        "paused" => Color::Yellow,
        _ => Color::Green,
    });
    ui.clock.set_label(&format!(
        "{} / {}",
        format_clock(np.position),
        format_clock(np.duration)
    ));
}

/// Format seconds as m:ss (or h:mm:ss past an hour), or a dash placeholder.
fn format_clock(seconds: Option<f64>) -> String {
    let Some(seconds) = seconds.filter(|seconds| seconds.is_finite() && *seconds >= 0.0) else {
        return "--:--".to_string();
    };
    let total = seconds as u64;
    let (hours, minutes, secs) = (total / 3600, (total % 3600) / 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

fn display_title(np: &NowPlaying) -> String {
    if !np.title.is_empty() {
        return np.title.clone();
    }
    if !np.path.is_empty() {
        let stem = Path::new(&np.path)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !stem.is_empty() {
            return stem;
        }
    }
    "Unknown title".to_string()
}

fn fetch_now_playing(api_addr: &str) -> Result<NowPlaying, String> {
    let mut stream = connect_with_timeout(api_addr)?;
    stream
        .set_read_timeout(Some(HTTP_TIMEOUT))
        .map_err(|error| format!("set read timeout failed: {error}"))?;
    stream
        .set_write_timeout(Some(HTTP_TIMEOUT))
        .map_err(|error| format!("set write timeout failed: {error}"))?;

    let request = format!(
        "GET {NOWPLAYING_PATH} HTTP/1.1\r\nHost: {api_addr}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );

    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("write request failed: {error}"))?;

    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|error| format!("read response failed: {error}"))?;

    let (code, body) = parse_http_response(&response)?;
    if code != 200 {
        return Err(format!("GET {NOWPLAYING_PATH} returned HTTP {code}"));
    }
    let value: Value =
        serde_json::from_str(&body).map_err(|error| format!("invalid JSON body: {error}"))?;
    Ok(NowPlaying {
        state: json_string(&value, "state"),
        title: json_string(&value, "title"),
        path: json_string(&value, "path"),
        position: json_f64(&value, "position"),
        duration: json_f64(&value, "duration"),
    })
}

fn json_string(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn json_f64(value: &Value, key: &str) -> Option<f64> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

fn connect_with_timeout(api_addr: &str) -> Result<TcpStream, String> {
    let addrs = api_addr
        .to_socket_addrs()
        .map_err(|error| format!("resolve {api_addr} failed: {error}"))?;

    let mut last_error: Option<String> = None;
    let mut tried = 0;

    for socket_addr in addrs {
        tried += 1;
        match TcpStream::connect_timeout(&socket_addr, HTTP_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(error) => {
                last_error = Some(format!("{socket_addr}: {error}"));
            }
        }
    }

    if tried == 0 {
        Err(format!("no addresses resolved for {api_addr}"))
    } else {
        Err(format!(
            "connect {api_addr} failed: {}",
            last_error.unwrap_or_else(|| "unknown error".to_string())
        ))
    }
}

fn parse_http_response(response: &str) -> Result<(u16, String), String> {
    let mut sections = response.splitn(2, "\r\n\r\n");
    let header = sections.next().unwrap_or_default();
    let body = sections.next().unwrap_or_default().to_string();
    let status_line = header
        .lines()
        .next()
        .ok_or_else(|| "empty response".to_string())?;
    let code_str = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| format!("malformed status line: {status_line}"))?;
    let code: u16 = code_str
        .parse()
        .map_err(|_| format!("invalid status code: {code_str}"))?;
    Ok((code, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_http_response_extracts_code_and_body() {
        let raw = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true}";
        let (code, body) = parse_http_response(raw).expect("parse");
        assert_eq!(code, 200);
        assert_eq!(body, "{\"ok\":true}");
    }

    #[test]
    fn parse_http_response_rejects_malformed_status() {
        assert!(parse_http_response("").is_err());
        assert!(parse_http_response("HTTP/1.1\r\n\r\n").is_err());
        assert!(parse_http_response("HTTP/1.1 NOPE OK\r\n\r\n").is_err());
    }

    #[test]
    fn json_string_extracts_or_defaults() {
        let value = serde_json::json!({"state": "playing", "title": "Alien"});
        assert_eq!(json_string(&value, "state"), "playing");
        assert_eq!(json_string(&value, "title"), "Alien");
        assert_eq!(json_string(&value, "missing"), "");
        assert_eq!(json_string(&serde_json::json!({"title": 42}), "title"), "");
    }

    #[test]
    fn json_f64_extracts_or_defaults() {
        let value = serde_json::json!({"position": 12.5, "duration": null});
        assert_eq!(json_f64(&value, "position"), Some(12.5));
        assert_eq!(json_f64(&value, "duration"), None);
        assert_eq!(json_f64(&value, "missing"), None);
        assert_eq!(
            json_f64(&serde_json::json!({"position": "x"}), "position"),
            None
        );
    }

    #[test]
    fn display_title_prefers_title_then_path_stem() {
        let np = NowPlaying {
            state: "playing".to_string(),
            title: "Alien".to_string(),
            ..NowPlaying::default()
        };
        assert_eq!(display_title(&np), "Alien");

        let np_no_title = NowPlaying {
            state: "playing".to_string(),
            path: "/mediakraken/movies/alien.mkv".to_string(),
            ..NowPlaying::default()
        };
        assert_eq!(display_title(&np_no_title), "alien");

        let np_empty = NowPlaying::default();
        assert_eq!(display_title(&np_empty), "Unknown title");
    }

    #[test]
    fn format_clock_handles_missing_and_long_values() {
        assert_eq!(format_clock(None), "--:--");
        assert_eq!(format_clock(Some(f64::NAN)), "--:--");
        assert_eq!(format_clock(Some(0.0)), "0:00");
        assert_eq!(format_clock(Some(65.0)), "1:05");
        assert_eq!(format_clock(Some(3671.0)), "1:01:11");
    }

    #[test]
    fn fit_inside_scales_down_without_upscaling() {
        assert_eq!(fit_inside(1484, 1484, 800, 480), (480, 480));
        assert_eq!(fit_inside(800, 480, 800, 480), (800, 480));
        assert_eq!(fit_inside(400, 200, 800, 480), (400, 200));
    }
}
