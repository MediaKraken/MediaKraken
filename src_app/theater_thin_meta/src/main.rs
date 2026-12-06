use crossbeam_channel::unbounded;
use fltk::{
    app,
    enums::{Align, Color, FrameType},
    frame::Frame,
    prelude::*,
    window::Window,
};
use serde_json::Value;
use std::{
    env,
    error::Error,
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    path::Path,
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

#[derive(Debug, Clone, Default, PartialEq)]
struct NowPlaying {
    state: String,
    title: String,
    path: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum MetaMsg {
    Poll,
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

    let mut frame_title = Frame::new(20, 60, 760, 230, "");
    frame_title.set_frame(FrameType::FlatBox);
    frame_title.set_color(Color::Black);
    frame_title.set_label_size(44);
    frame_title.set_label_color(Color::White);
    frame_title.set_align(Align::Center | Align::Wrap);

    let mut frame_status = Frame::new(20, 310, 760, 56, "");
    frame_status.set_frame(FrameType::FlatBox);
    frame_status.set_color(Color::Black);
    frame_status.set_label_size(26);
    frame_status.set_label_color(Color::Light2);
    frame_status.set_align(Align::Center);

    let mut frame_path = Frame::new(20, 386, 760, 74, "");
    frame_path.set_frame(FrameType::FlatBox);
    frame_path.set_color(Color::Black);
    frame_path.set_label_size(16);
    frame_path.set_label_color(Color::Light2);
    frame_path.set_align(Align::Center | Align::Wrap);

    window.end();
    window.fullscreen(true);
    window.show();

    let (sender, receiver) = unbounded::<MetaMsg>();
    app::add_timeout3(POLL_INTERVAL_SECONDS, move |handle: app::TimeoutHandle| {
        let _ = sender.send(MetaMsg::Poll);
        // add_timeout3 is one-shot; re-arm from inside the callback.
        app::repeat_timeout3(POLL_INTERVAL_SECONDS, handle);
    });

    let mut error_logged = false;
    render_now_playing(
        &api_addr,
        &mut frame_title,
        &mut frame_status,
        &mut frame_path,
        &mut error_logged,
    );

    while app.wait() {
        if receiver.try_recv().is_ok() {
            render_now_playing(
                &api_addr,
                &mut frame_title,
                &mut frame_status,
                &mut frame_path,
                &mut error_logged,
            );
        }
    }

    Ok(())
}

fn render_now_playing(
    api_addr: &str,
    title: &mut Frame,
    status: &mut Frame,
    path: &mut Frame,
    error_logged: &mut bool,
) {
    match fetch_now_playing(api_addr) {
        Ok(np) => {
            *error_logged = false;
            let (title_text, status_text, status_color) = match np.state.as_str() {
                "playing" => (display_title(&np), "PLAYING", Color::Green),
                "paused" => (display_title(&np), "PAUSED", Color::Yellow),
                _ => ("MediaKraken Theater".to_string(), "NO MEDIA", Color::Light2),
            };
            title.set_label(&title_text);
            status.set_label(status_text);
            status.set_label_color(status_color);
            path.set_label(&np.path);
        }
        Err(error) => {
            if !*error_logged {
                eprintln!("nowplaying poll failed: {error}");
                *error_logged = true;
            }
            title.set_label("MediaKraken Theater");
            status.set_label("CONNECTING...");
            status.set_label_color(Color::Light2);
            path.set_label("");
        }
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
    })
}

fn json_string(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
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
    fn display_title_prefers_title_then_path_stem() {
        let np = NowPlaying {
            state: "playing".to_string(),
            title: "Alien".to_string(),
            path: "/mediakraken/movies/alien.mkv".to_string(),
        };
        assert_eq!(display_title(&np), "Alien");

        let np_no_title = NowPlaying {
            state: "playing".to_string(),
            title: String::new(),
            path: "/mediakraken/movies/alien.mkv".to_string(),
        };
        assert_eq!(display_title(&np_no_title), "alien");

        let np_empty = NowPlaying::default();
        assert_eq!(display_title(&np_empty), "Unknown title");
    }
}
