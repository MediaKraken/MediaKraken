use crossbeam_channel::{Sender, unbounded};
use fltk::{
    app,
    browser::Browser,
    button::Button,
    dialog::{FileDialogType, NativeFileChooser, alert_default, message_default},
    prelude::*,
    window::Window,
};
use fltk_theme::{SchemeType, WidgetScheme};
use serde_json::Value;
use std::{
    env,
    error::Error,
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    path::Path,
    time::Duration,
};

const DEFAULT_THEATER_THIN_API_ADDR: &str = "127.0.0.1:7878";
const THEATER_THIN_API_ADDR_ENV: &str = "THEATER_THIN_API_ADDR";
/// The mkwebaxum API for catalog browsing: a full origin (the Pi reaches
/// it over HTTPS only; the origin is an entry of MKWEBAPP_ALLOWED_ORIGINS,
/// so the login POST's Origin header matches it). THEATER_API_ADDR may
/// carry a scheme or be a bare host[:port] — a bare value assumes https.
const DEFAULT_WEBAPP_API_ADDR: &str = "https://mk.mediakraken.media";
const WEBAPP_API_ADDR_ENV: &str = "THEATER_API_ADDR";
/// Credentials for the mkwebaxum API login (POST /api/login, the same
/// endpoint the Roku channel uses).
const WEBAPP_API_USER_ENV: &str = "THEATER_API_USER";
const WEBAPP_API_PASS_ENV: &str = "THEATER_API_PASS";
/// Library media paths are absolute on the media server (mm_media_path,
/// e.g. /Media/movie/...). The Pi mounts the share under
/// THEATER_THIN_MEDIA_ROOT, so the controller strips this prefix and sends
/// theater_thin a root-relative path — which resolves under any mount
/// point. An empty value disables the mapping (absolute paths pass
/// through; a media root of / then accepts them).
const DEFAULT_MEDIA_PREFIX: &str = "/Media";
const MEDIA_PREFIX_ENV: &str = "THEATER_MEDIA_PREFIX";
/// One catalog page: the server's per-page cap, enough for the Pi list.
const CATALOG_PAGE_LIMIT: i64 = 1000;
const TCP_TIMEOUT: Duration = Duration::from_secs(5);

const FILTER_VIDEO: &str = "Videos\t*.{mp4,mkv,avi,mov,webm,m4v,ts,wmv,flv,mpg,mpeg}";
const FILTER_AUDIO: &str = "Audio\t*.{mp3,flac,ogg,wav,m4a,aac,opus,wma}";
const FILTER_IMAGE: &str = "Images\t*.{png,jpg,jpeg,gif,bmp,webp,tiff}";
const FILTER_ANY: &str = "All files\t*";

#[derive(Debug, Clone, Copy)]
enum MediaCategory {
    New,
    Tv,
    Game,
    Theater,
    Music,
    LiveTv,
    HomeVideo,
    Internet,
    MusicVideo,
    Pictures,
    Radio,
    Books,
}

impl MediaCategory {
    fn label(self) -> &'static str {
        match self {
            Self::New => "New Additions",
            Self::Tv => "TV Shows",
            Self::Game => "Games",
            Self::Theater => "Any Media",
            Self::Music => "Music",
            Self::LiveTv => "Live TV",
            Self::HomeVideo => "Home Video",
            Self::Internet => "Internet",
            Self::MusicVideo => "Music Videos",
            Self::Pictures => "Pictures",
            Self::Radio => "Radio",
            Self::Books => "Books",
        }
    }

    fn filter(self) -> Option<&'static str> {
        match self {
            Self::New | Self::Tv | Self::HomeVideo | Self::MusicVideo => Some(FILTER_VIDEO),
            Self::Theater => Some(FILTER_ANY),
            Self::Music => Some(FILTER_AUDIO),
            Self::Pictures => Some(FILTER_IMAGE),
            Self::Game | Self::LiveTv | Self::Internet | Self::Radio | Self::Books => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum UiMsg {
    ShowSettings,
    ShowMenu,
    /// Fetch the movie catalog from the mkwebaxum API and show it. The
    /// payload is the watch-status filter ("": everything, "in_progress":
    /// titles with a saved resume position).
    ShowMovies(&'static str),
    /// Play the movie selected in the catalog list.
    PlaySelectedMovie,
    PlayCategory(MediaCategory),
    Pause,
    Resume,
    Stop,
}

/// One movie of the catalog listing.
#[derive(Debug, Clone)]
struct CatalogMovie {
    title: String,
    /// The year (the API's `subtitle` field).
    subtitle: String,
    /// The representative media file's path, absolute on the media server.
    media_path: String,
}

fn make_image_button(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    png_bytes: &[u8],
) -> Result<Button, Box<dyn Error>> {
    let mut button = Button::new(x, y, w, h, None);
    let mut image = fltk::image::PngImage::from_data(png_bytes)?;
    image.scale(w, h, true, true);
    button.set_image(Some(image));
    Ok(button)
}

fn wire_category(button: &mut Button, sender: &Sender<UiMsg>, category: MediaCategory) {
    button.set_tooltip(category.label());
    let sender = sender.clone();
    button.set_callback(move |_| {
        let _ = sender.send(UiMsg::PlayCategory(category));
    });
}

fn wire_msg(button: &mut Button, sender: &Sender<UiMsg>, msg: UiMsg) {
    let sender = sender.clone();
    button.set_callback(move |_| {
        let _ = sender.send(msg);
    });
}

fn main() -> Result<(), Box<dyn Error>> {
    let api_addr = env::var(THEATER_THIN_API_ADDR_ENV)
        .unwrap_or_else(|_| DEFAULT_THEATER_THIN_API_ADDR.to_string());
    let webapp_api_addr =
        env::var(WEBAPP_API_ADDR_ENV).unwrap_or_else(|_| DEFAULT_WEBAPP_API_ADDR.to_string());
    let webapp_base = normalize_webapp_base(&webapp_api_addr);
    let webapp_agent = webapp_agent();

    let bytes_image_rectangle =
        include_bytes!("../../../docker/core/mkwebaxum/static/image/rectangles_black.png");
    let bytes_image_new = include_bytes!("../../../docker/core/mkwebaxum/static/image/new.png");
    let bytes_image_movie_ticket =
        include_bytes!("../../../docker/core/mkwebaxum/static/image/movie_ticket.png");
    let bytes_image_television =
        include_bytes!("../../../docker/core/mkwebaxum/static/image/television.png");
    let bytes_image_vid_game =
        include_bytes!("../../../docker/core/mkwebaxum/static/image/vid_game.png");
    let bytes_image_theater =
        include_bytes!("../../../docker/core/mkwebaxum/static/image/theater.png");
    let bytes_image_headphone =
        include_bytes!("../../../docker/core/mkwebaxum/static/image/headphone.png");
    let bytes_image_television_live =
        include_bytes!("../../../docker/core/mkwebaxum/static/image/television_live.png");
    let bytes_image_vid_camera =
        include_bytes!("../../../docker/core/mkwebaxum/static/image/vid_camera.png");
    let bytes_image_earth = include_bytes!("../../../docker/core/mkwebaxum/static/image/earth.png");
    let bytes_image_music_video = include_bytes!(
        "../../../docker/core/mkwebaxum/static/image/listening-music-video-clip-with-auricular.png"
    );
    let bytes_image_photo = include_bytes!("../../../docker/core/mkwebaxum/static/image/photo.png");
    let bytes_image_radio = include_bytes!("../../../docker/core/mkwebaxum/static/image/radio.png");
    let bytes_image_books = include_bytes!("../../../docker/core/mkwebaxum/static/image/books.png");
    let bytes_image_settings =
        include_bytes!("../../../docker/core/mkwebaxum/static/image/settings.png");
    let bytes_image_return =
        include_bytes!("../../../docker/core/mkwebaxum/static/image/navigation/return.png");

    let app = app::App::default().with_scheme(app::Scheme::Gleam);

    let theme = WidgetScheme::new(SchemeType::Fluent);
    theme.apply();

    let (sender, receiver) = unbounded::<UiMsg>();

    let mut window_menu = Window::default().with_size(800, 480);

    let mut button_in_progress = make_image_button(0, 0, 133, 96, bytes_image_rectangle)?;
    let mut button_new = make_image_button(0, 96, 133, 96, bytes_image_new)?;
    let mut button_movie = make_image_button(0, 192, 133, 96, bytes_image_movie_ticket)?;
    let mut button_tv = make_image_button(0, 288, 133, 96, bytes_image_television)?;
    let mut button_game = make_image_button(0, 384, 133, 96, bytes_image_vid_game)?;

    let mut button_theater = make_image_button(133, 0, 532, 384, bytes_image_theater)?;

    let mut button_music = make_image_button(133, 384, 133, 96, bytes_image_headphone)?;
    let mut button_live_tv = make_image_button(266, 384, 133, 96, bytes_image_television_live)?;
    let mut button_home_video = make_image_button(399, 384, 133, 96, bytes_image_vid_camera)?;
    let mut button_internet = make_image_button(532, 384, 133, 96, bytes_image_earth)?;

    let mut button_music_video = make_image_button(666, 0, 133, 96, bytes_image_music_video)?;
    let mut button_pictures = make_image_button(666, 96, 133, 96, bytes_image_photo)?;
    let mut button_radio = make_image_button(666, 192, 133, 96, bytes_image_radio)?;
    let mut button_books = make_image_button(666, 288, 133, 96, bytes_image_books)?;
    let mut button_settings = make_image_button(666, 384, 133, 96, bytes_image_settings)?;

    window_menu.end();
    window_menu.make_resizable(true);
    window_menu.fullscreen(true);
    window_menu.show();

    let mut window_playback = Window::default().with_size(800, 480);
    let mut button_pause = Button::new(133, 96, 532, 64, "Pause");
    let mut button_resume = Button::new(133, 192, 532, 64, "Resume");
    let mut button_stop = Button::new(133, 288, 532, 64, "Stop");
    let mut button_playback_back = make_image_button(666, 384, 133, 96, bytes_image_return)?;

    button_pause.set_tooltip("Pause playback on theater_thin");
    button_resume.set_tooltip("Resume playback on theater_thin");
    button_stop.set_tooltip("Stop playback on theater_thin");
    button_playback_back.set_tooltip("Back to menu");

    window_playback.end();
    window_playback.make_resizable(true);
    window_playback.fullscreen(true);
    window_playback.hide();

    let mut window_movies = Window::default().with_size(800, 480);
    // The view title (Movies / In Progress): fltk 1.5 has no standalone
    // Label widget and no box styling on Button, so the title is a plain
    // (non-functional) button strip across the top.
    let mut movie_window_title = Button::new(0, 0, 656, 44, "Movies");
    let mut movie_list = Browser::new(0, 44, 656, 436, "");
    movie_list.set_tooltip("MediaKraken library titles");
    let mut button_movie_play = Button::new(666, 96, 133, 96, "Play");
    button_movie_play.set_tooltip("Play the selected movie in theater_thin");
    let mut button_movie_back = make_image_button(666, 192, 133, 96, bytes_image_return)?;
    button_movie_back.set_tooltip("Back to menu");
    window_movies.end();
    window_movies.make_resizable(true);
    window_movies.fullscreen(true);
    window_movies.hide();

    // In Progress and Movies list the library through the mkwebaxum API
    // (the in-progress view filters on the saved resume positions) instead
    // of opening a local file picker.
    wire_msg(
        &mut button_in_progress,
        &sender,
        UiMsg::ShowMovies("in_progress"),
    );
    wire_category(&mut button_new, &sender, MediaCategory::New);
    wire_msg(&mut button_movie, &sender, UiMsg::ShowMovies(""));
    wire_category(&mut button_tv, &sender, MediaCategory::Tv);
    wire_category(&mut button_game, &sender, MediaCategory::Game);
    wire_category(&mut button_theater, &sender, MediaCategory::Theater);
    wire_category(&mut button_music, &sender, MediaCategory::Music);
    wire_category(&mut button_live_tv, &sender, MediaCategory::LiveTv);
    wire_category(&mut button_home_video, &sender, MediaCategory::HomeVideo);
    wire_category(&mut button_internet, &sender, MediaCategory::Internet);
    wire_category(&mut button_music_video, &sender, MediaCategory::MusicVideo);
    wire_category(&mut button_pictures, &sender, MediaCategory::Pictures);
    wire_category(&mut button_radio, &sender, MediaCategory::Radio);
    wire_category(&mut button_books, &sender, MediaCategory::Books);

    button_settings.set_tooltip("Playback controls");
    wire_msg(&mut button_settings, &sender, UiMsg::ShowSettings);

    wire_msg(&mut button_pause, &sender, UiMsg::Pause);
    wire_msg(&mut button_resume, &sender, UiMsg::Resume);
    wire_msg(&mut button_stop, &sender, UiMsg::Stop);
    wire_msg(&mut button_playback_back, &sender, UiMsg::ShowMenu);

    wire_msg(&mut button_movie_play, &sender, UiMsg::PlaySelectedMovie);
    wire_msg(&mut button_movie_back, &sender, UiMsg::ShowMenu);

    // Catalog browsing state: the cached mkwebaxum session cookie (logged
    // in lazily on the first movie press, re-logged-in on a 401) and the
    // movie list the browser's 1-based selection indexes into.
    let mut api_cookie = String::new();
    let mut catalog_movies: Vec<CatalogMovie> = Vec::new();

    while app.wait() {
        if let Ok(msg) = receiver.try_recv() {
            match msg {
                UiMsg::ShowSettings => {
                    window_menu.hide();
                    window_playback.show();
                }
                UiMsg::ShowMenu => {
                    window_playback.hide();
                    window_movies.hide();
                    window_menu.show();
                }
                UiMsg::ShowMovies(status) => {
                    let title = if status.is_empty() {
                        "Movies"
                    } else {
                        "In Progress"
                    };
                    match load_movie_list(&webapp_agent, &webapp_base, status, &mut api_cookie) {
                        Ok(movies) if movies.is_empty() => {
                            alert_default(&format!("No titles to show for \"{title}\"."));
                        }
                        Ok(movies) => {
                            movie_list.clear();
                            for movie in &movies {
                                movie_list.add(&catalog_row(movie));
                            }
                            catalog_movies = movies;
                            movie_window_title.set_label(title);
                            window_menu.hide();
                            window_movies.show();
                        }
                        Err(error) => {
                            alert_default(&format!("Unable to load {title}:\n{error}"));
                        }
                    }
                }
                UiMsg::PlaySelectedMovie => {
                    handle_play_selected_movie(&movie_list, &catalog_movies, &api_addr);
                }
                UiMsg::PlayCategory(category) => handle_play_category(category, &api_addr),
                UiMsg::Pause => handle_simple_api(&api_addr, "/api/pause", "Paused", "pause"),
                UiMsg::Resume => handle_simple_api(&api_addr, "/api/resume", "Resumed", "resume"),
                UiMsg::Stop => handle_simple_api(&api_addr, "/api/stop", "Stopped", "stop"),
            }
        }
    }

    Ok(())
}

fn handle_play_category(category: MediaCategory, api_addr: &str) {
    let Some(filter) = category.filter() else {
        alert_default(&format!(
            "{} playback is not yet supported from theater_controller_pi.",
            category.label()
        ));
        return;
    };

    let Some(path) = pick_media_file(category.label(), filter) else {
        return;
    };

    if !Path::new(&path).exists() {
        alert_default("Selected file does not exist.");
        return;
    }

    let endpoint = format!("/api/play?path={}", url_encode(&path));
    match send_theater_thin_post(api_addr, &endpoint) {
        Ok((200, _)) => {
            message_default(&format!("theater_thin playing:\n{path}"));
        }
        Ok((code, body)) => {
            alert_default(&format!("theater_thin play failed:\nHTTP {code}\n{body}"));
        }
        Err(error) => {
            alert_default(&format!("Unable to reach theater_thin API:\n{error}"));
        }
    }
}

/// One browser row of the catalog list: "Title (Year)".
fn catalog_row(movie: &CatalogMovie) -> String {
    if movie.subtitle.is_empty() {
        movie.title.clone()
    } else {
        format!("{} ({})", movie.title, movie.subtitle)
    }
}

/// Play the movie selected in the catalog list through theater_thin. The
/// library path is mapped to a theater_thin-media-root-relative path (see
/// [`theater_media_path`]); the play endpoint resolves it under the
/// configured mount and hands it to mpv.
fn handle_play_selected_movie(movie_list: &Browser, movies: &[CatalogMovie], api_addr: &str) {
    // FLTK browser selection is 1-based; 0 means nothing is selected.
    let index = movie_list.value();
    let Some(movie) = index
        .checked_sub(1)
        .and_then(|offset| movies.get(offset as usize))
    else {
        alert_default("Select a movie first.");
        return;
    };
    if movie.media_path.is_empty() {
        alert_default(&format!(
            "The catalog entry for \"{}\" has no media path.",
            movie.title
        ));
        return;
    }
    let prefix = env::var(MEDIA_PREFIX_ENV).unwrap_or_else(|_| DEFAULT_MEDIA_PREFIX.to_string());
    let path = theater_media_path(&movie.media_path, &prefix);
    let endpoint = format!("/api/play?path={}", url_encode(&path));
    match send_theater_thin_post(api_addr, &endpoint) {
        Ok((200, _)) => {
            message_default(&format!("theater_thin playing:\n{}", movie.title));
        }
        Ok((code, body)) => {
            alert_default(&format!("theater_thin play failed:\nHTTP {code}\n{body}"));
        }
        Err(error) => {
            alert_default(&format!("Unable to reach theater_thin API:\n{error}"));
        }
    }
}

fn pick_media_file(category_label: &str, filter: &str) -> Option<String> {
    let mut chooser = NativeFileChooser::new(FileDialogType::BrowseFile);
    chooser.set_title(&format!(
        "Select {category_label} file to play in theater_thin"
    ));
    chooser.set_filter(filter);
    chooser.show();

    let selected = chooser.filename();
    if selected.as_os_str().is_empty() {
        None
    } else {
        Some(selected.to_string_lossy().into_owned())
    }
}

fn handle_simple_api(api_addr: &str, endpoint: &str, success_title: &str, action_name: &str) {
    match send_theater_thin_post(api_addr, endpoint) {
        Ok((200, _)) => {
            message_default(&format!("{success_title} theater_thin playback."));
        }
        Ok((code, body)) => {
            alert_default(&format!(
                "Failed to {action_name} on theater_thin:\nHTTP {code}\n{body}"
            ));
        }
        Err(error) => {
            alert_default(&format!("Unable to reach theater_thin API:\n{error}"));
        }
    }
}

fn connect_with_timeout(api_addr: &str) -> Result<TcpStream, String> {
    let addrs = api_addr
        .to_socket_addrs()
        .map_err(|error| format!("resolve {api_addr} failed: {error}"))?;

    let mut last_error: Option<String> = None;
    let mut tried = 0;

    for socket_addr in addrs {
        tried += 1;
        match TcpStream::connect_timeout(&socket_addr, TCP_TIMEOUT) {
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

fn send_theater_thin_post(api_addr: &str, endpoint: &str) -> Result<(u16, String), String> {
    let response = send_request(api_addr, "POST", endpoint, &[], "")?;
    Ok((response.code, response.body))
}

/// One plain-HTTP response: status code and body.
struct HttpResponse {
    code: u16,
    body: String,
}

/// One plain-HTTP request over a fresh TCP connection. Both peers are
/// HTTP-only on the theater LAN (the Pi-local theater_thin and the
/// mkwebaxum load balancer), so no TLS stack is needed. `extra_headers`
/// are (name, value) pairs sent after Host/Connection; `body` is sent
/// verbatim with an explicit Content-Length (including the empty-body case
/// the theater_thin POSTs have always used).
fn send_request(
    api_addr: &str,
    method: &str,
    target: &str,
    extra_headers: &[(&str, String)],
    body: &str,
) -> Result<HttpResponse, String> {
    let mut stream = connect_with_timeout(api_addr)?;
    stream
        .set_read_timeout(Some(TCP_TIMEOUT))
        .map_err(|error| format!("set read timeout failed: {error}"))?;
    stream
        .set_write_timeout(Some(TCP_TIMEOUT))
        .map_err(|error| format!("set write timeout failed: {error}"))?;

    let mut request = format!(
        "{method} {target} HTTP/1.1\r\nHost: {api_addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);

    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("write request failed: {error}"))?;

    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|error| format!("read response failed: {error}"))?;

    parse_http_response_full(&response)
}

fn parse_http_response_full(response: &str) -> Result<HttpResponse, String> {
    let mut sections = response.splitn(2, "\r\n\r\n");
    let header = sections.next().unwrap_or_default();
    let body = sections.next().unwrap_or_default().to_string();
    let mut lines = header.lines();
    let status_line = lines.next().ok_or_else(|| "empty response".to_string())?;
    let code_str = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| format!("malformed status line: {status_line}"))?;
    let code: u16 = code_str
        .parse()
        .map_err(|_| format!("invalid status code: {code_str}"))?;
    // The header lines are skipped: the theater_thin endpoints answer
    // without headers the controller acts on (the mkwebaxum API goes
    // through ureq, which parses headers itself).
    let _ = lines;
    Ok(HttpResponse { code, body })
}

/// The mkwebaxum API base URL: a full origin. THEATER_API_ADDR may carry
/// a scheme or be a bare host[:port]; the Pi reaches the API over HTTPS,
/// so a bare value assumes https.
fn normalize_webapp_base(addr: &str) -> String {
    let addr = addr.trim_end_matches('/');
    if addr.contains("://") {
        addr.to_string()
    } else {
        format!("https://{addr}")
    }
}

/// A ureq agent with bounded timeouts: the requests run inline in the FLTK
/// event loop, so a hung connection must not freeze the UI forever.
fn webapp_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into()
}

/// Map a ureq failure to a message; the status-code variant carries the
/// HTTP code (ureq surfaces non-2xx as `Err`, dropping the body), which
/// the 401-retry path keys on.
fn ureq_message(context: &str, error: ureq::Error) -> String {
    match error {
        ureq::Error::StatusCode(code) => format!("{context}: HTTP {code}"),
        other => format!("{context}: {other:?}"),
    }
}

/// Sign in against the mkwebaxum API (the same JSON endpoint the Roku
/// channel uses) and return the session cookie to echo back on later
/// requests.
fn api_login(
    agent: &ureq::Agent,
    base: &str,
    username: &str,
    password: &str,
) -> Result<String, String> {
    let body = serde_json::json!({ "username": username, "password": password }).to_string();
    let response = agent
        .post(&format!("{base}/api/login"))
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        // The same-origin middleware requires a state-changing POST to
        // carry an allowed Origin; the base URL is itself an entry of
        // MKWEBAPP_ALLOWED_ORIGINS.
        .header("Origin", base)
        .send(body)
        .map_err(|error| ureq_message("login failed", error))?;
    // 200 by construction: ureq surfaces non-2xx as Error::StatusCode. The
    // body carries a user_id the controller does not use; the session
    // cookie is what matters.
    for value in response.headers().get_all("set-cookie") {
        let Ok(text) = value.to_str() else {
            continue;
        };
        if let Some(pair) = set_cookie_pair(text) {
            return Ok(pair);
        }
    }
    Err("server returned no session cookie".to_string())
}

/// The "name=value" of one Set-Cookie header with a non-empty value,
/// attributes stripped. The session layer appends two Set-Cookie headers —
/// the session cookie plus an empty-valued removal for an unused store
/// boolean — so the empty one is skipped (mirrors the Roku channel's
/// capture).
fn set_cookie_pair(header_value: &str) -> Option<String> {
    let pair = header_value.split(';').next()?.trim();
    let (name, value) = pair.split_once('=')?;
    if name.is_empty() || value.is_empty() {
        return None;
    }
    Some(pair.to_string())
}

/// Fetch the movie catalog (one page — the server's per-page cap covers
/// the library) with the session cookie. `status` filters the listing by
/// watch status ("": everything).
fn fetch_catalog(
    agent: &ureq::Agent,
    base: &str,
    cookie: &str,
    status: &str,
) -> Result<Vec<CatalogMovie>, String> {
    let target =
        format!("{base}/api/catalog/movie?offset=0&limit={CATALOG_PAGE_LIMIT}&status={status}");
    let mut response = agent
        .get(&target)
        .header("Accept", "application/json")
        .header("Cookie", cookie)
        .call()
        .map_err(|error| ureq_message("catalog fetch failed", error))?;
    // 200 by construction: ureq surfaces non-2xx as Error::StatusCode.
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|error| format!("catalog response read failed: {error}"))?;
    let parsed: Value =
        serde_json::from_str(&body).map_err(|error| format!("catalog parse: {error}"))?;
    let mut movies = Vec::new();
    if let Some(items) = parsed.get("items").and_then(Value::as_array) {
        for item in items {
            movies.push(CatalogMovie {
                title: item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                subtitle: item
                    .get("subtitle")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                media_path: item
                    .get("media_path")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            });
        }
    }
    Ok(movies)
}

/// Load the catalog with a cached session: log in when no cookie is cached
/// yet, and log in again (once) when the server says the cached one
/// expired.
fn load_movie_list(
    agent: &ureq::Agent,
    base: &str,
    status: &str,
    cookie: &mut String,
) -> Result<Vec<CatalogMovie>, String> {
    let username = env::var(WEBAPP_API_USER_ENV).unwrap_or_default();
    let password = env::var(WEBAPP_API_PASS_ENV).unwrap_or_default();
    if cookie.is_empty() {
        if username.is_empty() || password.is_empty() {
            return Err(format!(
                "{WEBAPP_API_USER_ENV} / {WEBAPP_API_PASS_ENV} are not set"
            ));
        }
        *cookie = api_login(agent, base, &username, &password)?;
    }
    match fetch_catalog(agent, base, cookie, status) {
        Ok(movies) => Ok(movies),
        Err(error) if error.contains("HTTP 401") => {
            *cookie = api_login(agent, base, &username, &password)?;
            fetch_catalog(agent, base, cookie, status)
        }
        Err(error) => Err(error),
    }
}

/// Map a library media path (absolute on the media server, e.g.
/// /Media/movie/...) to the root-relative path theater_thin resolves under
/// THEATER_THIN_MEDIA_ROOT, so any mount point works. Paths that do not
/// carry the prefix pass through untouched.
fn theater_media_path(media_path: &str, prefix: &str) -> String {
    if prefix.is_empty() {
        return media_path.to_string();
    }
    media_path
        .strip_prefix(prefix)
        .map(|rest| rest.trim_start_matches('/').to_string())
        .unwrap_or_else(|| media_path.to_string())
}

fn url_encode(input: &str) -> String {
    let mut encoded = String::new();
    for byte in input.bytes() {
        let is_unreserved = matches!(
            byte,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~'
        );

        if is_unreserved {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_encode_leaves_unreserved_chars_alone() {
        assert_eq!(url_encode("abcXYZ-._~"), "abcXYZ-._~");
    }

    #[test]
    fn url_encode_percent_encodes_reserved_chars() {
        assert_eq!(url_encode("/path to/file"), "%2Fpath%20to%2Ffile");
        assert_eq!(url_encode("a+b&c=d"), "a%2Bb%26c%3Dd");
    }

    #[test]
    fn url_encode_handles_non_ascii() {
        // U+00E9 é -> UTF-8 bytes 0xC3 0xA9
        assert_eq!(url_encode("caf\u{00e9}"), "caf%C3%A9");
    }

    #[test]
    fn parse_http_response_extracts_code_and_body() {
        let raw = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true}";
        let response = parse_http_response_full(raw).expect("parse");
        assert_eq!(response.code, 200);
        assert_eq!(response.body, "{\"ok\":true}");
    }

    #[test]
    fn parse_http_response_handles_http_1_0() {
        let raw = "HTTP/1.0 404 Not Found\r\n\r\nnope";
        let response = parse_http_response_full(raw).expect("parse");
        assert_eq!(response.code, 404);
        assert_eq!(response.body, "nope");
    }

    #[test]
    fn parse_http_response_rejects_malformed_status() {
        assert!(parse_http_response_full("").is_err());
        assert!(parse_http_response_full("HTTP/1.1\r\n\r\n").is_err());
        assert!(parse_http_response_full("HTTP/1.1 NOPE OK\r\n\r\n").is_err());
    }

    #[test]
    fn normalize_webapp_base_assumes_https_for_bare_addresses() {
        assert_eq!(
            normalize_webapp_base("mk.mediakraken.media"),
            "https://mk.mediakraken.media"
        );
        assert_eq!(
            normalize_webapp_base("192.168.50.201:80"),
            "https://192.168.50.201:80"
        );
        // An explicit scheme passes through; a trailing slash never doubles.
        assert_eq!(
            normalize_webapp_base("https://mk.mediakraken.media/"),
            "https://mk.mediakraken.media"
        );
        assert_eq!(
            normalize_webapp_base("http://192.168.50.201:80"),
            "http://192.168.50.201:80"
        );
    }

    #[test]
    fn theater_media_path_strips_the_server_prefix() {
        assert_eq!(
            theater_media_path("/Media/movie/BluRay/a.mkv", "/Media"),
            "movie/BluRay/a.mkv"
        );
        // A path without the prefix passes through (a theater_thin media
        // root of / then accepts the absolute path).
        assert_eq!(theater_media_path("/mnt/x.mkv", "/Media"), "/mnt/x.mkv");
        // An empty prefix disables the mapping.
        assert_eq!(
            theater_media_path("/Media/movie/a.mkv", ""),
            "/Media/movie/a.mkv"
        );
    }

    #[test]
    fn set_cookie_pair_keeps_the_non_empty_value() {
        // The session layer's two Set-Cookie headers: the removal cookie
        // (empty value) is skipped, the session cookie is kept verbatim
        // with attributes stripped.
        assert_eq!(set_cookie_pair("store="), None);
        assert_eq!(
            set_cookie_pair("session=abc123; Path=/; HttpOnly"),
            Some("session=abc123".to_string())
        );
        assert_eq!(set_cookie_pair("garbage"), None);
    }

    #[test]
    fn media_category_filters_are_consistent() {
        assert!(MediaCategory::Music.filter().is_some());
        assert!(MediaCategory::Pictures.filter().is_some());
        assert!(MediaCategory::Theater.filter().is_some());
        assert!(MediaCategory::Game.filter().is_none());
        assert!(MediaCategory::Radio.filter().is_none());
        assert!(MediaCategory::Books.filter().is_none());
        assert!(MediaCategory::Internet.filter().is_none());
        assert!(MediaCategory::LiveTv.filter().is_none());
    }
}
