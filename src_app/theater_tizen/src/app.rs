//! The widget state machine, ported from theater_roku's HomeScene.brs:
//! the same five view states (login / categories / movies / detail /
//! playing) plus the modal dialog, the same endpoints and the same flow
//! rules (resume position before the transcode start, chapters fetched
//! alongside it, position reported every 15 s, ended-playback marks the
//! movie watched, any 401 returns to sign-in).
//!
//! Where the Roku channel used Task threads + a message port, this is the
//! usual single-threaded WASM event loop: user keys and fetch/video/timer
//! callbacks arrive as exported functions (see [`crate::interop`]) and
//! mutate one global [`App`]. Stale async results are dropped by the same
//! guid/category checks the Roku scene used.

use crate::api::{self, CatalogItem, Chapter};
use crate::interop;
use crate::render;

/// Tiles per row in the categories grid (navigation math only; the CSS
/// grid in style.css lays them out).
pub const CATEGORY_COLUMNS: usize = 4;
/// Poster tiles per row in the movies grid.
pub const MOVIE_COLUMNS: usize = 5;
/// Positions at or below this are ignored on resume (a few seconds in is
/// not worth seeking for; Roku's `resumeMinSeconds`).
pub const RESUME_MIN_SECONDS: f64 = 30.0;
/// Playback position report interval (Roku's PositionTask `intervalMs`).
pub const POSITION_INTERVAL_MS: i64 = 15_000;
/// A menu-key press shorter than this skips to the next chapter; a longer
/// hold opens the chapter overlay (Roku's `chapterLongPressMs`).
pub const CHAPTER_LONG_PRESS_MS: i64 = 600;
/// Seeking to a chapter start lands on the segment boundary before it, so
/// a position within one segment of a chapter start still counts as being
/// inside that chapter (Roku's `chapterBoundaryToleranceSecs`).
pub const CHAPTER_BOUNDARY_TOLERANCE_SECS: f64 = 5.0;
/// How often the HLS readiness poll re-checks the playlists (Roku's
/// `mkSleep(500)` loop).
pub const HLS_POLL_INTERVAL_MS: i64 = 500;
/// Overall deadline for the transcode to produce playable playlists.
pub const HLS_START_TIMEOUT_SECS: i64 = 60;

// Remote-control key codes as the TV webview reports them (the shim
// forwards every keydown/keyup; see web/shim.js and the README table).
const KEY_OK: i32 = 13;
const KEY_SPACE: i32 = 32;
const KEY_LEFT: i32 = 37;
const KEY_UP: i32 = 38;
const KEY_RIGHT: i32 = 39;
const KEY_DOWN: i32 = 40;
/// Tizen's Back key (plus the usual browser fallbacks).
const KEY_BACK: i32 = 461;
const KEY_BACKSPACE: i32 = 8;
const KEY_ESCAPE: i32 = 27;
const KEY_BACK_ANDROID: i32 = 10009;
/// Tizen media play/pause and the Chromium-standard equivalent.
const KEY_PLAY_PAUSE: i32 = 415;
const KEY_PLAY_PAUSE_STD: i32 = 179;
const KEY_STOP: i32 = 413;
const KEY_STOP_STD: i32 = 178;
const KEY_REWIND: i32 = 412;
const KEY_FAST_FORWARD: i32 = 416;
/// The Tizen tools/menu key: server settings away from playback, the
/// chapter key during it (the Roku channel's `*` / options / info).
const KEY_MENU: i32 = 457;

/// Video element event kinds passed to [`on_video_event`] by the shim.
pub const VIDEO_PLAY: i32 = 1;
pub const VIDEO_PAUSE: i32 = 2;
pub const VIDEO_WAITING: i32 = 3;
pub const VIDEO_ENDED: i32 = 4;
pub const VIDEO_ERROR: i32 = 5;
pub const VIDEO_TIMEUPDATE: i32 = 6;
pub const VIDEO_METADATA: i32 = 7;
pub const VIDEO_PLAYING: i32 = 8;

/// One category tile (the Roku channel's static category list; only
/// "movie" has a server endpoint in v1, the other tiles explain
/// themselves).
#[derive(Clone, Copy, Debug)]
pub struct Category {
    pub title: &'static str,
    pub slug: &'static str,
    pub available: bool,
}

pub const CATEGORIES: &[Category] = &[
    Category {
        title: "Movies",
        slug: "movie",
        available: true,
    },
    Category {
        title: "Music",
        slug: "music",
        available: false,
    },
    Category {
        title: "TV",
        slug: "tv",
        available: false,
    },
    Category {
        title: "Sports",
        slug: "sports",
        available: false,
    },
    Category {
        title: "Live TV",
        slug: "livetv",
        available: false,
    },
    Category {
        title: "Image Gallery",
        slug: "imagegallery",
        available: false,
    },
    Category {
        title: "Games",
        slug: "games",
        available: false,
    },
    Category {
        title: "Books",
        slug: "books",
        available: false,
    },
    Category {
        title: "iRadio",
        slug: "iradio",
        available: false,
    },
    Category {
        title: "Home Movies",
        slug: "home_media",
        available: false,
    },
    Category {
        title: "3D",
        slug: "3D",
        available: false,
    },
    Category {
        title: "Internet",
        slug: "internet",
        available: false,
    },
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Login,
    LoginServer,
    Categories,
    Movies,
    Detail,
    Playing,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlayerState {
    Idle,
    Playing,
    Buffering,
    Paused,
    Ended,
    Error,
}

/// What a dialog's dismiss does next (the Roku channel's dialog actions).
#[derive(Clone, Copy, Debug)]
pub enum DialogAction {
    Dismiss,
    Relogin,
    BackToMovies,
}

#[derive(Debug)]
pub struct Dialog {
    pub title: String,
    pub message: String,
    pub action: DialogAction,
}

/// Why a request is in flight; completions are matched back to it so a
/// result the user navigated away from is dropped (the Roku tasks'
/// category/guid checks).
#[derive(Debug)]
pub enum RequestPurpose {
    Login { remember: bool },
    SessionProbe,
    Catalog { slug: String },
    Detail { guid: String },
    Chapters { guid: String },
    Resume { guid: String },
    HlsStart { guid: String },
    PlaylistMaster { guid: String },
    PlaylistVariant { guid: String },
    Position,
    Watched,
    HlsStop,
}

/// The HLS readiness poll state (Roku's HlsStartTask poll loop): wait for
/// the master playlist, then the first variant playlist, before handing a
/// URL to the player.
#[derive(Clone, Debug)]
pub struct HlsPoll {
    pub guid: String,
    pub playlist_url: String,
    pub variant_url: Option<String>,
    pub deadline_ms: i64,
    pub last_poll_ms: i64,
}

/// Saved sign-in for one-tap startup (the Roku channel's remembered
/// login; per-widget localStorage, the same trust model as the registry).
#[derive(Clone, Debug)]
pub struct RememberedLogin {
    pub url: String,
    pub user: String,
    pub pass: String,
}

#[derive(Debug)]
struct PendingLogin {
    user: String,
    pass: String,
    remember: bool,
}

#[derive(Debug)]
pub struct App {
    pub view: View,
    pub server_url: String,
    /// `location.origin` of the widget page (the shim reports it): shown
    /// on the server-settings view so an admin can paste it into
    /// MKWEBAPP_ALLOWED_ORIGINS.
    page_origin: String,
    pub remembered: Option<RememberedLogin>,
    pending_login: Option<PendingLogin>,
    login_in_flight: bool,
    pub login_status: String,
    pub category_index: usize,
    pub current_category: Option<Category>,
    pub movie_items: Vec<CatalogItem>,
    pub movie_index: usize,
    pub movies_status: String,
    catalog_loading: bool,
    pub detail_guid: String,
    pub detail: Option<serde_json::Value>,
    pub detail_status: String,
    pub playing_guid: String,
    pub playback_status: String,
    pub player_state: PlayerState,
    pub last_position: f64,
    resume_position: f64,
    pending_seek: f64,
    last_report_ms: i64,
    pub chapters: Vec<Chapter>,
    chapters_loading: bool,
    pub chapter_overlay_open: bool,
    pub chapter_index: usize,
    chapter_hold_start: Option<i64>,
    hls_poll: Option<HlsPoll>,
    pub dialog: Option<Dialog>,
    next_request_id: i32,
    pending: Vec<(i32, RequestPurpose)>,
    pub now_ms: i64,
}

impl App {
    fn new(server_url: String, remembered: Option<RememberedLogin>, page_origin: String) -> Self {
        Self {
            view: View::Login,
            server_url,
            page_origin,
            remembered,
            pending_login: None,
            login_in_flight: false,
            login_status: String::new(),
            category_index: 0,
            current_category: None,
            movie_items: Vec::new(),
            movie_index: 0,
            movies_status: String::new(),
            catalog_loading: false,
            detail_guid: String::new(),
            detail: None,
            detail_status: String::new(),
            playing_guid: String::new(),
            playback_status: String::new(),
            player_state: PlayerState::Idle,
            last_position: 0.0,
            resume_position: 0.0,
            pending_seek: 0.0,
            last_report_ms: 0,
            chapters: Vec::new(),
            chapters_loading: false,
            chapter_overlay_open: false,
            chapter_index: 0,
            chapter_hold_start: None,
            hls_poll: None,
            dialog: None,
            next_request_id: 0,
            pending: Vec::new(),
            now_ms: 0,
        }
    }

    pub fn page_origin(&self) -> &str {
        &self.page_origin
    }

    // ------------------------------------------------------------ requests

    fn request(
        &mut self,
        method: &str,
        url: &str,
        body: &str,
        timeout_ms: u64,
        purpose: RequestPurpose,
    ) {
        self.next_request_id += 1;
        let id = self.next_request_id;
        self.pending.push((id, purpose));
        interop::fetch_start(id, method, url, body, timeout_ms);
    }

    fn take_purpose(&mut self, id: i32) -> Option<RequestPurpose> {
        let position = self
            .pending
            .iter()
            .position(|(pending_id, _)| *pending_id == id)?;
        Some(self.pending.remove(position).1)
    }

    // -------------------------------------------------------------- views

    fn render(&self) {
        interop::render(&render::stage_html(self));
    }

    fn show_login(&mut self) {
        self.view = View::Login;
        self.login_status = "Press OK to sign in. Press Menu to change the server.".to_string();
        self.render();
    }

    fn show_server(&mut self) {
        self.view = View::LoginServer;
        self.render();
    }

    fn show_categories(&mut self) {
        self.view = View::Categories;
        if self.category_index >= CATEGORIES.len() {
            self.category_index = 0;
        }
        self.render();
    }

    fn show_movies(&mut self) {
        self.view = View::Movies;
        self.movies_status = if self.catalog_loading {
            "Loading titles...".to_string()
        } else if self.movie_items.is_empty() {
            "No titles    OK: details    Back: categories".to_string()
        } else {
            let noun = if self.movie_items.len() == 1 {
                "title"
            } else {
                "titles"
            };
            format!(
                "{} {}    OK: details    Back: categories",
                self.movie_items.len(),
                noun
            )
        };
        self.render();
    }

    fn show_dialog(&mut self, title: &str, message: &str, action: DialogAction) {
        self.dialog = Some(Dialog {
            title: title.to_string(),
            message: message.to_string(),
            action,
        });
        self.render();
    }

    fn dismiss_dialog(&mut self) {
        let action = self
            .dialog
            .take()
            .map(|dialog| dialog.action)
            .unwrap_or(DialogAction::Dismiss);
        match action {
            DialogAction::Dismiss => self.render(),
            DialogAction::Relogin => {
                self.show_login();
                // A remembered login for this server signs in again without
                // the form (mirrors the Roku channel's startup auto-login).
                if let Some(remembered) = self.remembered.clone()
                    && remembered.url == self.server_url
                {
                    let (user, pass) = (remembered.user, remembered.pass);
                    self.submit_login(&user, &pass, false);
                }
            }
            DialogAction::BackToMovies => self.show_movies(),
        }
    }

    // ---------------------------------------------------------- categories

    fn open_category(&mut self, index: usize) {
        let Some(category) = CATEGORIES.get(index).copied() else {
            return;
        };
        if !category.available {
            self.show_dialog(
                "Not available",
                &format!("{} is not available on this client yet.", category.title),
                DialogAction::Dismiss,
            );
            return;
        }
        self.current_category = Some(category);
        self.movie_items = Vec::new();
        self.movie_index = 0;
        self.catalog_loading = true;
        self.show_movies();
        let origin = api::server_origin(&self.server_url);
        let url = format!("{origin}/api/catalog/{}", api::url_escape(category.slug));
        self.request(
            "GET",
            &url,
            "",
            15_000,
            RequestPurpose::Catalog {
                slug: category.slug.to_string(),
            },
        );
    }

    fn on_catalog_result(&mut self, slug: &str, status: i32, body: &str) {
        // Drop results of a fetch the user has navigated away from.
        let Some(category) = self.current_category else {
            return;
        };
        if category.slug != slug {
            return;
        }
        self.catalog_loading = false;
        if status == 200 {
            self.movie_items = api::parse_catalog_items(body);
            self.movie_index = 0;
            self.show_movies();
            return;
        }
        if status == 401 || status == 403 {
            self.show_movies();
            self.show_dialog(
                "Sign-in required",
                "Your session has expired. Please sign in again.",
                DialogAction::Relogin,
            );
            return;
        }
        self.show_movies();
        self.show_dialog(
            "Could not load titles",
            &error_detail(status, body),
            DialogAction::Dismiss,
        );
    }

    // -------------------------------------------------------------- detail

    fn open_detail(&mut self, guid: &str) {
        if guid.is_empty() {
            return;
        }
        self.detail_guid = guid.to_string();
        self.detail = None;
        self.detail_status = "Loading details...".to_string();
        self.view = View::Detail;
        self.render();
        let origin = api::server_origin(&self.server_url);
        let url = format!("{origin}/api/catalog/movie/{}", api::url_escape(guid));
        self.request(
            "GET",
            &url,
            "",
            15_000,
            RequestPurpose::Detail {
                guid: guid.to_string(),
            },
        );
    }

    fn on_detail_result(&mut self, guid: &str, status: i32, body: &str) {
        // Drop results of a fetch the user navigated away from (or that a
        // newer fetch superseded).
        if self.view != View::Detail || self.detail_guid != guid {
            return;
        }
        if status == 200 {
            match serde_json::from_str::<serde_json::Value>(body) {
                Ok(parsed) => {
                    self.detail = Some(parsed);
                    self.render();
                }
                Err(_) => self.show_dialog(
                    "Could not load details",
                    "detail response did not parse",
                    DialogAction::Dismiss,
                ),
            }
            return;
        }
        if status == 401 || status == 403 {
            self.show_dialog(
                "Sign-in required",
                "Your session has expired. Please sign in again.",
                DialogAction::Relogin,
            );
            return;
        }
        // Keep the view usable after the dialog: Back still works, and OK
        // still plays (the guid came from the grid, not the fetch).
        self.detail_status = "OK: play    Back: movies".to_string();
        self.show_dialog(
            "Could not load details",
            &error_detail(status, body),
            DialogAction::Dismiss,
        );
    }

    // ----------------------------------------------------------- playback

    fn start_playback(&mut self, guid: &str) {
        if guid.is_empty() {
            return;
        }
        self.playing_guid = guid.to_string();
        self.resume_position = 0.0;
        self.pending_seek = 0.0;
        self.last_position = 0.0;
        self.player_state = PlayerState::Idle;
        self.reset_chapter_state();
        self.hls_poll = None;
        self.view = View::Playing;
        self.playback_status = "Starting playback...".to_string();
        self.render();
        interop::video_command("show");
        // Fetch the saved resume position first (best effort, short
        // timeout): the transcode start follows in on_resume_result so the
        // player can seek to the saved position before the first frames.
        let origin = api::server_origin(&self.server_url);
        let url = format!(
            "{origin}/user/playback/position?media={}",
            api::url_escape(guid)
        );
        self.request(
            "GET",
            &url,
            "",
            3_000,
            RequestPurpose::Resume {
                guid: guid.to_string(),
            },
        );
    }

    fn on_resume_result(&mut self, guid: &str, status: i32, body: &str) {
        // Drop a stale result: the user left playback or a newer playback
        // superseded this one.
        if self.playing_guid.is_empty() || self.playing_guid != guid {
            return;
        }
        if status == 200
            && let Some(position) = api::parse_resume_position(body)
            && position > RESUME_MIN_SECONDS
        {
            self.resume_position = position;
        }
        self.start_hls_playback(guid);
    }

    fn start_hls_playback(&mut self, guid: &str) {
        if self.playing_guid != guid {
            return;
        }
        // The position reporter starts quiet until the player plays; the
        // timestamp base keeps the first report one full interval out.
        self.last_report_ms = self.now_ms;
        let origin = api::server_origin(&self.server_url);
        // Same audio capability declaration as the Roku channel: the
        // player decodes AAC stereo, so the transcode downmixes 5.1/7.1
        // sources.
        let url = format!(
            "{origin}/user/playback/hls/start?media={}&acodec=aac&achannels=2",
            api::url_escape(guid)
        );
        self.request(
            "POST",
            &url,
            "",
            15_000,
            RequestPurpose::HlsStart {
                guid: guid.to_string(),
            },
        );
        // Fetch the chapter markers alongside the transcode start (the
        // chapter key must not wait on the network mid-playback).
        self.chapters_loading = true;
        let chapters_url = format!(
            "{origin}/api/catalog/movie/{}/chapters",
            api::url_escape(guid)
        );
        self.request(
            "GET",
            &chapters_url,
            "",
            10_000,
            RequestPurpose::Chapters {
                guid: guid.to_string(),
            },
        );
    }

    fn on_hls_start_result(&mut self, guid: &str, status: i32, body: &str) {
        if self.playing_guid.is_empty() || self.playing_guid != guid {
            return;
        }
        if status == 200 {
            match api::parse_playlist_url(body) {
                Some(playlist_url) => {
                    self.hls_poll = Some(HlsPoll {
                        guid: guid.to_string(),
                        playlist_url,
                        variant_url: None,
                        deadline_ms: self.now_ms + HLS_START_TIMEOUT_SECS * 1000,
                        last_poll_ms: 0,
                    });
                    self.playback_status = "Waiting for transcode...".to_string();
                    self.render();
                }
                None => {
                    // The server only signs playlist URLs when
                    // MKWEBAPP_SIGNING_KEY is set.
                    self.finish_playback();
                    self.show_dialog(
                        "Playback failed",
                        "server has no playlist URL (set MKWEBAPP_SIGNING_KEY)",
                        DialogAction::BackToMovies,
                    );
                }
            }
            return;
        }
        let detail = error_detail(status, body);
        self.finish_playback();
        if status == 401 || status == 403 {
            self.show_dialog(
                "Sign-in required",
                "Your session has expired. Please sign in again.",
                DialogAction::Relogin,
            );
        } else {
            self.show_dialog("Playback failed", &detail, DialogAction::BackToMovies);
        }
    }

    fn poll_playlist(&mut self, poll: &HlsPoll) {
        let origin = api::server_origin(&self.server_url);
        let guid = poll.guid.clone();
        match &poll.variant_url {
            None => {
                let url = format!("{origin}{}", poll.playlist_url);
                self.request(
                    "GET",
                    &url,
                    "",
                    5_000,
                    RequestPurpose::PlaylistMaster { guid },
                );
            }
            Some(variant_url) => {
                let url = variant_url.clone();
                self.request(
                    "GET",
                    &url,
                    "",
                    5_000,
                    RequestPurpose::PlaylistVariant { guid },
                );
            }
        }
    }

    fn on_playlist_master(&mut self, guid: &str, status: i32, body: &str) {
        let Some(poll) = self.hls_poll.as_ref() else {
            return;
        };
        if poll.guid != guid || self.playing_guid != guid {
            return;
        }
        if status == 200 {
            let origin = api::server_origin(&self.server_url);
            let master_url = format!("{origin}{}", poll.playlist_url);
            let variant = api::first_variant_url(body, &master_url);
            if !variant.is_empty()
                && let Some(poll) = self.hls_poll.as_mut()
            {
                poll.variant_url = Some(variant);
            }
        }
        // A non-200 (yet) just retries on the next tick.
    }

    fn on_playlist_variant(&mut self, guid: &str, status: i32, body: &str) {
        let Some(poll) = self.hls_poll.clone() else {
            return;
        };
        if poll.guid != guid || self.playing_guid != guid {
            return;
        }
        // A 200 alone is not "ready": only a body carrying the #EXTM3U
        // header counts (a truncated body means the read caught ffmpeg
        // mid-rewrite). Not ready retries on the next tick.
        if status == 200 && api::playlist_is_ready(body) {
            self.hls_poll = None;
            self.playback_status = String::new();
            self.render();
            let origin = api::server_origin(&self.server_url);
            let source = format!("{origin}{}", poll.playlist_url);
            interop::video_command(&format!("src\0{source}"));
            // Arm the resume seek: on_video_event applies it once the
            // player actually reaches its first frames.
            if self.resume_position > 0.0 {
                self.pending_seek = self.resume_position;
            }
            interop::video_command("play");
        }
    }

    fn finish_playback(&mut self) {
        let guid = self.playing_guid.clone();
        if guid.is_empty() {
            return;
        }
        self.playing_guid = String::new();
        self.player_state = PlayerState::Idle;
        self.last_position = 0.0;
        self.pending_seek = 0.0;
        self.reset_chapter_state();
        self.hls_poll = None;
        interop::video_command("stop");
        interop::video_command("hide");
        // Best-effort session teardown: the server sweeps stale transcode
        // sessions by age, so a failed stop only delays cleanup.
        let origin = api::server_origin(&self.server_url);
        let url = format!(
            "{origin}/user/playback/hls/stop?media={}",
            api::url_escape(&guid)
        );
        self.request("POST", &url, "", 10_000, RequestPurpose::HlsStop);
        self.show_movies();
    }

    /// Fire-and-forget "mark watched" for a playback that ran to its end
    /// (the 100%-viewed rule); a failed call only leaves the flag unset.
    fn mark_watched(&mut self, guid: &str) {
        if guid.is_empty() {
            return;
        }
        let origin = api::server_origin(&self.server_url);
        let url = format!(
            "{origin}/api/catalog/movie/{}/watched",
            api::url_escape(guid)
        );
        self.request("POST", &url, "", 10_000, RequestPurpose::Watched);
    }

    fn report_position(&mut self, guid: &str, position: i64) {
        let origin = api::server_origin(&self.server_url);
        let url = format!(
            "{origin}/user/playback/position?media={}&position={position}",
            api::url_escape(guid)
        );
        self.request("POST", &url, "", 5_000, RequestPurpose::Position);
    }

    // ------------------------------------------------------------ chapters

    fn reset_chapter_state(&mut self) {
        self.chapters = Vec::new();
        self.chapters_loading = false;
        self.chapter_overlay_open = false;
        self.chapter_index = 0;
        self.chapter_hold_start = None;
    }

    fn on_chapters_result(&mut self, guid: &str, status: i32, body: &str) {
        if self.playing_guid.is_empty() || self.playing_guid != guid {
            return;
        }
        self.chapters_loading = false;
        self.chapters = if status == 200 {
            api::parse_chapters(body)
        } else {
            Vec::new()
        };
        // A long press before the fetch finished opened the overlay on a
        // loading list: refresh it now that the markers arrived.
        if self.chapter_overlay_open {
            self.render();
        }
    }

    /// Index of the chapter playing at the given position: the last
    /// chapter whose start is at or before the position (within the
    /// boundary tolerance), or -1 when the position precedes every chapter
    /// start. The markers arrive sorted, so the scan stops at the first
    /// later chapter.
    pub fn chapter_index_at(&self, position: f64) -> isize {
        let mut current: isize = -1;
        for (index, chapter) in self.chapters.iter().enumerate() {
            if chapter.position <= position + CHAPTER_BOUNDARY_TOLERANCE_SECS {
                current = index as isize;
            } else {
                break;
            }
        }
        current
    }

    /// Skip to the next chapter from the current position. Before the
    /// first chapter's start the first chapter is the target; on the last
    /// chapter nothing happens (the stream runs to its end and marks the
    /// movie watched).
    fn seek_next_chapter(&mut self) {
        if self.chapters.is_empty() {
            return;
        }
        let current = self.chapter_index_at(self.last_position);
        let next_index = if current < 0 {
            0
        } else {
            (current + 1) as usize
        };
        if next_index >= self.chapters.len() {
            return;
        }
        let target = self.chapters[next_index].position;
        interop::console(&format!(
            "chapter next {current} -> {next_index} seek {target}"
        ));
        interop::video_command(&format!("seek\0{target}"));
    }

    fn open_chapter_overlay(&mut self) {
        // No markers at all: say so instead of showing an empty list.
        if self.chapters.is_empty() && !self.chapters_loading {
            self.show_dialog(
                "No chapters",
                "This title has no chapter markers.",
                DialogAction::Dismiss,
            );
            return;
        }
        self.chapter_overlay_open = true;
        self.chapter_index = 0;
        self.render();
    }

    fn close_chapter_overlay(&mut self) {
        self.chapter_overlay_open = false;
        self.chapter_index = 0;
        self.render();
    }

    /// OK on a chapter row: jump there and close the overlay.
    fn chapter_jump_selected(&mut self) {
        if self.chapter_index < self.chapters.len() {
            let target = self.chapters[self.chapter_index].position;
            interop::console(&format!(
                "chapter jump index {} seek {target}",
                self.chapter_index
            ));
            interop::video_command(&format!("seek\0{target}"));
        }
        self.close_chapter_overlay();
    }

    /// The Roku `onChapterKey` semantics: while the overlay is open any
    /// release closes it; otherwise a press starts the hold clock (a
    /// repeat does not restart it) and the release decides — a short press
    /// skips to the next chapter, a hold opens the overlay.
    fn chapter_key(&mut self, press: bool, now_ms: i64) {
        if self.chapter_overlay_open {
            if press {
                return;
            }
            self.close_chapter_overlay();
            return;
        }
        if press {
            if self.chapter_hold_start.is_none() {
                self.chapter_hold_start = Some(now_ms);
            }
            return;
        }
        let held_ms = self.chapter_hold_start.map_or(0, |start| now_ms - start);
        self.chapter_hold_start = None;
        if held_ms < CHAPTER_LONG_PRESS_MS {
            self.seek_next_chapter();
        } else {
            self.open_chapter_overlay();
        }
    }

    pub fn chapter_status(&self) -> String {
        if self.chapters.is_empty() {
            if self.chapters_loading {
                "Loading chapters...".to_string()
            } else {
                "No chapters".to_string()
            }
        } else {
            format!("{} chapters", self.chapters.len())
        }
    }

    // --------------------------------------------------------------- login

    fn submit_login(&mut self, user: &str, pass: &str, remember: bool) {
        // A sign-in is already in flight (the silent re-login after "session
        // expired"): a second submit must not pile onto the running one.
        if self.login_in_flight {
            return;
        }
        let origin = api::server_origin(&self.server_url);
        if origin.is_empty() {
            self.show_dialog(
                "Sign-in failed",
                "server URL is empty",
                DialogAction::Dismiss,
            );
            return;
        }
        if user.is_empty() {
            self.show_dialog("Sign-in failed", "username is empty", DialogAction::Dismiss);
            return;
        }
        self.pending_login = Some(PendingLogin {
            user: user.to_string(),
            pass: pass.to_string(),
            remember,
        });
        self.login_in_flight = true;
        self.login_status = "Signing in...".to_string();
        self.render();
        let body = format!(
            r#"{{"username":"{}","password":"{}"}}"#,
            api::json_escape(user),
            api::json_escape(pass)
        );
        let url = format!("{origin}/api/login");
        self.request(
            "POST",
            &url,
            &body,
            15_000,
            RequestPurpose::Login { remember },
        );
    }

    fn on_login_result(&mut self, status: i32, body: &str) {
        self.login_in_flight = false;
        let pending = self.pending_login.take();
        if status == 200 {
            if let Some(user_id) = api::parse_login_user_id(body) {
                interop::console(&format!("signed in (user_id={user_id})"));
            }
            // The credentials are stored only after a successful sign-in,
            // and cleared when the user did not ask for it.
            if let Some(pending) = &pending {
                if pending.remember {
                    let url = self.server_url.clone();
                    interop::storage_set(&[
                        ("RememberUrl", &url),
                        ("RememberUser", &pending.user),
                        ("RememberPass", &pending.pass),
                    ]);
                    self.remembered = Some(RememberedLogin {
                        url,
                        user: pending.user.clone(),
                        pass: pending.pass.clone(),
                    });
                } else {
                    interop::storage_set(&[
                        ("RememberUrl", ""),
                        ("RememberUser", ""),
                        ("RememberPass", ""),
                    ]);
                    self.remembered = None;
                }
            }
            self.show_categories();
            return;
        }
        self.show_dialog(
            "Sign-in failed",
            &error_detail(status, body),
            DialogAction::Dismiss,
        );
    }

    fn probe_session(&mut self) {
        // The session cookie lives in the webview's jar (the widget cannot
        // read it), so ask the server: 200 means the stored session is
        // alive, anything else falls through to the sign-in form.
        self.login_status = "Checking saved session...".to_string();
        self.render();
        let origin = api::server_origin(&self.server_url);
        let url = format!("{origin}/api/catalog/movie");
        self.request("GET", &url, "", 15_000, RequestPurpose::SessionProbe);
    }

    fn on_session_probe(&mut self, status: i32) {
        if status == 200 {
            self.show_categories();
        } else {
            self.show_login();
        }
    }

    fn save_server_url(&mut self, url: &str) {
        if url.is_empty() {
            return;
        }
        interop::storage_set(&[("ServerUrl", url)]);
        self.server_url = url.to_string();
        self.show_login();
    }
}

/// "HTTP nnn from server", or the server's own JSON "error" message when
/// the body carries one (the Roku tasks' shared failure shape). A status
/// of 0 means the request itself failed or timed out.
fn error_detail(status: i32, body: &str) -> String {
    let message = api::json_error_text(body);
    if !message.is_empty() {
        return message;
    }
    if status > 0 {
        format!("HTTP {status} from server")
    } else {
        "request failed".to_string()
    }
}

fn is_back(code: i32) -> bool {
    matches!(
        code,
        KEY_BACK | KEY_BACKSPACE | KEY_ESCAPE | KEY_BACK_ANDROID
    )
}

fn is_play_pause(code: i32) -> bool {
    matches!(code, KEY_PLAY_PAUSE | KEY_PLAY_PAUSE_STD | KEY_SPACE)
}

fn is_stop(code: i32) -> bool {
    matches!(code, KEY_STOP | KEY_STOP_STD)
}

/// Clamp a grid navigation target into `0..count`.
fn grid_move(index: usize, count: usize, delta: isize) -> usize {
    if count == 0 {
        return 0;
    }
    (index as isize + delta).clamp(0, count as isize - 1) as usize
}

// ------------------------------------------------------- the one global App

thread_local! {
    static APP: std::cell::RefCell<Option<App>> = const { std::cell::RefCell::new(None) };
}

/// Run `f` against the global App. Single-threaded WASM and the shim only
/// ever calls an export from a JS top level (never re-entrantly from
/// inside another import call), so the RefCell never aliases.
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> R {
    APP.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let app = borrow.as_mut().expect("theater_tizen app not initialized");
        f(app)
    })
}

/// Widget launch (exported): parse the startup blob and run the first
/// flow step. Blob: `SERVER_URL\0REMEMBER_URL\0REMEMBER_USER\0REMEMBER_PASS\0PAGE_ORIGIN`.
pub fn startup(blob: &str) {
    let mut fields = blob.split('\0');
    let server_url = fields.next().unwrap_or("").trim();
    let remember_url = fields.next().unwrap_or("").trim();
    let remember_user = fields.next().unwrap_or("").trim();
    let remember_pass = fields.next().unwrap_or("").trim();
    let page_origin = fields.next().unwrap_or("").trim();
    let server_url = if server_url.is_empty() {
        api::default_server_url().to_string()
    } else {
        server_url.to_string()
    };
    let remembered =
        if !remember_url.is_empty() && !remember_user.is_empty() && !remember_pass.is_empty() {
            Some(RememberedLogin {
                url: remember_url.to_string(),
                user: remember_user.to_string(),
                pass: remember_pass.to_string(),
            })
        } else {
            None
        };
    APP.with(|cell| {
        *cell.borrow_mut() = Some(App::new(server_url, remembered, page_origin.to_string()))
    });
    with_app(|app| {
        interop::console(&format!(
            "theater_tizen starting; server={} widget origin={}",
            app.server_url, app.page_origin
        ));
        if let Some(remembered) = app.remembered.clone()
            && remembered.url == app.server_url
        {
            // Saved login for this server: sign in without the form.
            app.login_status = "Signing in with saved login...".to_string();
            app.render();
            let (user, pass) = (remembered.user.clone(), remembered.pass.clone());
            app.submit_login(&user, &pass, false);
            return;
        }
        app.probe_session();
    })
}

/// One remote-control key event (exported).
pub fn on_key(code: i32, press: bool, repeat: bool, now_ms: i64) {
    with_app(|app| {
        app.now_ms = now_ms;
        // The modal dialog swallows everything: OK/Back/Menu dismiss it.
        if app.dialog.is_some() {
            if press && !repeat && (code == KEY_OK || is_back(code) || code == KEY_MENU) {
                app.dismiss_dialog();
            }
            return;
        }
        if app.view == View::Playing {
            // Chapter keys run before the key-up filter: a long press must
            // observe the release. (A key-repeat event arrives with
            // press=true; chapter_key's is_none check keeps the hold clock
            // from restarting.)
            if code == KEY_MENU {
                app.chapter_key(press, now_ms);
                return;
            }
            if app.chapter_overlay_open {
                if !press || repeat {
                    return;
                }
                match code {
                    KEY_BACK | KEY_ESCAPE => app.close_chapter_overlay(),
                    KEY_UP => app.chapter_index = app.chapter_index.saturating_sub(1),
                    KEY_DOWN => {
                        app.chapter_index = grid_move(app.chapter_index, app.chapters.len(), 1);
                    }
                    KEY_OK => app.chapter_jump_selected(),
                    _ => {}
                }
                app.render();
                return;
            }
            if !press || repeat {
                return;
            }
            match code {
                _ if is_back(code) => app.finish_playback(),
                _ if is_play_pause(code) => interop::video_command("toggle"),
                _ if is_stop(code) => app.finish_playback(),
                KEY_REWIND => interop::video_command("seekdelta\0-10"),
                KEY_FAST_FORWARD => interop::video_command("seekdelta\x0010"),
                _ => {}
            }
            return;
        }
        if !press || repeat {
            return;
        }
        match app.view {
            // Handled by the early-return block above.
            View::Playing => {}
            View::Detail => match code {
                KEY_OK => {
                    let guid = app.detail_guid.clone();
                    app.start_playback(&guid);
                }
                _ if is_back(code) => app.show_movies(),
                KEY_MENU => app.show_server(),
                _ => {}
            },
            View::Movies => match code {
                KEY_LEFT => {
                    app.movie_index = grid_move(app.movie_index, app.movie_items.len(), -1);
                    app.render();
                }
                KEY_RIGHT => {
                    app.movie_index = grid_move(app.movie_index, app.movie_items.len(), 1);
                    app.render();
                }
                KEY_UP => {
                    app.movie_index = grid_move(
                        app.movie_index,
                        app.movie_items.len(),
                        -(MOVIE_COLUMNS as isize),
                    );
                    app.render();
                }
                KEY_DOWN => {
                    app.movie_index = grid_move(
                        app.movie_index,
                        app.movie_items.len(),
                        MOVIE_COLUMNS as isize,
                    );
                    app.render();
                }
                KEY_OK => {
                    if let Some(item) = app.movie_items.get(app.movie_index) {
                        let guid = item.guid.clone();
                        app.open_detail(&guid);
                    }
                }
                _ if is_back(code) => app.show_categories(),
                KEY_MENU => app.show_server(),
                _ => {}
            },
            View::Categories => match code {
                KEY_LEFT => {
                    app.category_index = grid_move(app.category_index, CATEGORIES.len(), -1);
                    app.render();
                }
                KEY_RIGHT => {
                    app.category_index = grid_move(app.category_index, CATEGORIES.len(), 1);
                    app.render();
                }
                KEY_UP => {
                    app.category_index = grid_move(
                        app.category_index,
                        CATEGORIES.len(),
                        -(CATEGORY_COLUMNS as isize),
                    );
                    app.render();
                }
                KEY_DOWN => {
                    app.category_index = grid_move(
                        app.category_index,
                        CATEGORIES.len(),
                        CATEGORY_COLUMNS as isize,
                    );
                    app.render();
                }
                KEY_OK => app.open_category(app.category_index),
                // Categories and login views leave the app on Back, like
                // the Roku channel exiting on Back.
                _ if is_back(code) => interop::exit(),
                KEY_MENU => app.show_server(),
                _ => {}
            },
            View::Login => match code {
                // The form fields are shim-managed (the TV soft keyboard
                // owns typing and Enter submits); Rust only takes the
                // global keys here.
                KEY_MENU => app.show_server(),
                _ if is_back(code) => interop::exit(),
                _ => {}
            },
            View::LoginServer => match code {
                _ if is_back(code) => app.show_login(),
                _ => {}
            },
        }
    })
}

/// Timer tick (exported): the position reporter and the HLS readiness
/// poll — WASM has no timer of its own.
pub fn on_tick(now_ms: i64) {
    with_app(|app| {
        app.now_ms = now_ms;
        // Position reporting (the Roku PositionTask): report the current
        // position on the interval boundary while the player is active;
        // 0 means nothing has played yet — skip those ticks.
        if app.view == View::Playing && !app.playing_guid.is_empty() {
            let active = matches!(
                app.player_state,
                PlayerState::Playing | PlayerState::Buffering | PlayerState::Paused
            );
            if active
                && app.last_position > 0.0
                && now_ms - app.last_report_ms >= POSITION_INTERVAL_MS
            {
                app.last_report_ms = now_ms;
                let guid = app.playing_guid.clone();
                // Int() truncation, like the Roku reporter.
                app.report_position(&guid, app.last_position as i64);
            }
        }
        // HLS readiness poll (the Roku HlsStartTask loop).
        if let Some(poll) = app.hls_poll.clone()
            && now_ms - poll.last_poll_ms >= HLS_POLL_INTERVAL_MS
        {
            if now_ms >= poll.deadline_ms {
                app.hls_poll = None;
                app.finish_playback();
                app.show_dialog(
                    "Playback failed",
                    "the transcode did not start in time",
                    DialogAction::BackToMovies,
                );
            } else {
                if let Some(poll) = app.hls_poll.as_mut() {
                    poll.last_poll_ms = now_ms;
                }
                app.poll_playlist(&poll);
            }
        }
    })
}

/// A fetch finished (exported); status 0 with an empty body means the
/// request itself failed or timed out.
pub fn on_fetch_done(id: i32, status: i32, body: &str) {
    with_app(|app| {
        let Some(purpose) = app.take_purpose(id) else {
            return;
        };
        match purpose {
            RequestPurpose::Login { .. } => app.on_login_result(status, body),
            RequestPurpose::SessionProbe => app.on_session_probe(status),
            RequestPurpose::Catalog { slug } => app.on_catalog_result(&slug, status, body),
            RequestPurpose::Detail { guid } => app.on_detail_result(&guid, status, body),
            RequestPurpose::Chapters { guid } => app.on_chapters_result(&guid, status, body),
            RequestPurpose::Resume { guid } => app.on_resume_result(&guid, status, body),
            RequestPurpose::HlsStart { guid } => app.on_hls_start_result(&guid, status, body),
            RequestPurpose::PlaylistMaster { guid } => app.on_playlist_master(&guid, status, body),
            RequestPurpose::PlaylistVariant { guid } => {
                app.on_playlist_variant(&guid, status, body)
            }
            // Best-effort requests: the result is not actionable.
            RequestPurpose::Position | RequestPurpose::Watched | RequestPurpose::HlsStop => {}
        }
    })
}

/// A fetch failed (network error or the shim's timeout abort).
pub fn on_fetch_failed(id: i32) {
    on_fetch_done(id, 0, "")
}

/// One `<video>` element event (exported); see the `VIDEO_*` constants.
pub fn on_video_event(kind: i32, value: f64) {
    with_app(|app| {
        match kind {
            VIDEO_PLAY | VIDEO_PLAYING => {
                app.player_state = PlayerState::Playing;
                if kind == VIDEO_PLAYING && app.pending_seek > 0.0 {
                    // Resume: jump to the saved position now that the
                    // player actually renders (seeking before the first
                    // frames is unreliable on HLS).
                    interop::console(&format!("resume seek to {}", app.pending_seek));
                    interop::video_command(&format!("seek\0{}", app.pending_seek));
                    app.pending_seek = 0.0;
                }
            }
            VIDEO_PAUSE => app.player_state = PlayerState::Paused,
            VIDEO_WAITING => app.player_state = PlayerState::Buffering,
            VIDEO_ENDED => {
                app.player_state = PlayerState::Ended;
                if app.view == View::Playing && !app.playing_guid.is_empty() {
                    // The stream ran to its end: mark the movie watched for
                    // this user (fire-and-forget, like the transcode stop).
                    let guid = app.playing_guid.clone();
                    app.mark_watched(&guid);
                    app.finish_playback();
                }
            }
            VIDEO_ERROR => {
                app.player_state = PlayerState::Error;
                if app.view == View::Playing {
                    let message = if value > 0.0 {
                        format!("The video could not be played (error {value}).")
                    } else {
                        "The video could not be played.".to_string()
                    };
                    app.finish_playback();
                    app.show_dialog("Playback error", &message, DialogAction::BackToMovies);
                }
            }
            VIDEO_TIMEUPDATE => app.last_position = value,
            VIDEO_METADATA => {
                // Duration arrives here; nothing needs it yet.
            }
            _ => {}
        }
    })
}

/// The login form submitted (exported): `USER\0PASS\0REMEMBER`.
pub fn on_login_submit(blob: &str) {
    let mut fields = blob.split('\0');
    let user = fields.next().unwrap_or("").to_string();
    let pass = fields.next().unwrap_or("").to_string();
    let remember = fields.next().unwrap_or("") != "0";
    with_app(|app| {
        if app.view != View::Login {
            return;
        }
        app.submit_login(&user, &pass, remember);
    })
}

/// The server form submitted (exported): `SERVER_URL`.
pub fn on_server_submit(blob: &str) {
    let url = blob.split('\0').next().unwrap_or("").trim().to_string();
    with_app(|app| app.save_server_url(&url))
}

/// The server form's Cancel button (exported).
pub fn on_server_cancel() {
    with_app(|app| app.show_login())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fresh app for one test (the host stubs make the host calls no-ops).
    fn test_app(server_url: &str) {
        APP.with(|cell| {
            *cell.borrow_mut() = Some(App::new(
                server_url.to_string(),
                None,
                "http://127.0.0.1:9".to_string(),
            ))
        });
    }

    fn pending_purposes() -> Vec<&'static str> {
        APP.with(|cell| {
            cell.borrow()
                .as_ref()
                .unwrap()
                .pending
                .iter()
                .map(|(_, purpose)| match purpose {
                    RequestPurpose::Login { .. } => "Login",
                    RequestPurpose::SessionProbe => "SessionProbe",
                    RequestPurpose::Catalog { .. } => "Catalog",
                    RequestPurpose::Detail { .. } => "Detail",
                    RequestPurpose::Chapters { .. } => "Chapters",
                    RequestPurpose::Resume { .. } => "Resume",
                    RequestPurpose::HlsStart { .. } => "HlsStart",
                    RequestPurpose::PlaylistMaster { .. } => "PlaylistMaster",
                    RequestPurpose::PlaylistVariant { .. } => "PlaylistVariant",
                    RequestPurpose::Position => "Position",
                    RequestPurpose::Watched => "Watched",
                    RequestPurpose::HlsStop => "HlsStop",
                })
                .collect()
        })
    }

    #[test]
    fn startup_without_remembered_login_probes_the_session() {
        startup("https://mk.example\0\0\0\0http://127.0.0.1:9");
        with_app(|app| {
            assert_eq!(app.view, View::Login);
            assert_eq!(app.login_status, "Checking saved session...");
        });
        assert_eq!(pending_purposes(), vec!["SessionProbe"]);
    }

    #[test]
    fn startup_with_matching_remembered_login_auto_signs_in() {
        startup("https://mk.example\0https://mk.example\0user\0pass\0http://127.0.0.1:9");
        assert_eq!(pending_purposes(), vec!["Login"]);
    }

    #[test]
    fn startup_with_mismatched_remembered_login_probes() {
        startup("https://other.example\0https://mk.example\0user\0pass\0http://127.0.0.1:9");
        assert_eq!(pending_purposes(), vec!["SessionProbe"]);
    }

    #[test]
    fn startup_falls_back_to_the_default_server_url() {
        startup("\0\0\0\0");
        with_app(|app| assert_eq!(app.server_url, api::default_server_url()));
    }

    #[test]
    fn probe_200_goes_to_categories_otherwise_to_the_form() {
        startup("https://mk.example\0\0\0\0http://127.0.0.1:9");
        let id = first_request_id();
        on_fetch_done(id, 200, "{}");
        with_app(|app| assert_eq!(app.view, View::Categories));

        startup("https://mk.example\0\0\0\0http://127.0.0.1:9");
        let id = first_request_id();
        on_fetch_done(id, 401, "");
        with_app(|app| {
            assert_eq!(app.view, View::Login);
            assert!(app.login_status.contains("Press OK"));
        });
    }

    #[test]
    fn category_navigation_and_open() {
        test_app("https://mk.example");
        with_app(|app| app.view = View::Categories);
        // Right three times -> index 3 (Sports, unavailable).
        for _ in 0..3 {
            on_key(KEY_RIGHT, true, false, 100);
        }
        with_app(|app| assert_eq!(app.category_index, 3));
        on_key(KEY_OK, true, false, 200);
        with_app(|app| {
            assert!(app.dialog.is_some());
            assert_eq!(app.dialog.as_ref().unwrap().title, "Not available");
        });
        // Dismiss, go back to Movies (index 0), open it.
        on_key(KEY_OK, true, false, 300);
        with_app(|app| assert!(app.dialog.is_none()));
        on_key(KEY_LEFT, true, false, 400);
        on_key(KEY_LEFT, true, false, 500);
        on_key(KEY_LEFT, true, false, 600);
        with_app(|app| assert_eq!(app.category_index, 0));
        on_key(KEY_OK, true, false, 700);
        with_app(|app| {
            assert_eq!(app.view, View::Movies);
            assert!(app.catalog_loading);
        });
        assert_eq!(pending_purposes(), vec!["Catalog"]);
    }

    #[test]
    fn catalog_result_populates_and_back_returns() {
        test_app("https://mk.example");
        with_app(|app| app.open_category(0));
        let body = r#"{"items":[{"guid":"g1","title":"One","poster":"/p.jpg"}]}"#;
        let id = first_request_id();
        on_fetch_done(id, 200, body);
        with_app(|app| {
            assert!(!app.catalog_loading);
            assert_eq!(app.movie_items.len(), 1);
            assert!(app.movies_status.contains("1 title"));
        });
        on_key(KEY_OK, true, false, 100);
        with_app(|app| {
            assert_eq!(app.view, View::Detail);
            assert_eq!(app.detail_guid, "g1");
        });
        on_key(461, true, false, 200); // Back: detail -> movies
        with_app(|app| assert_eq!(app.view, View::Movies));
        on_key(461, true, false, 300); // Back: movies -> categories
        with_app(|app| assert_eq!(app.view, View::Categories));
    }

    #[test]
    fn playback_flow_resumes_and_reports() {
        test_app("https://mk.example");
        with_app(|app| {
            app.detail_guid = "g1".to_string();
            app.view = View::Detail;
        });
        on_key(KEY_OK, true, false, 100); // play
        with_app(|app| {
            assert_eq!(app.view, View::Playing);
            assert_eq!(app.playing_guid, "g1");
        });
        // Resume position (3 s timeout in the real flow) then transcode start.
        assert_eq!(pending_purposes(), vec!["Resume"]);
        let resume_id = first_request_id();
        on_fetch_done(resume_id, 200, r#"{"ok":true,"position":120}"#);
        assert_eq!(pending_purposes(), vec!["HlsStart", "Chapters"]);
        let hls_id = first_request_id();
        on_fetch_done(
            hls_id,
            200,
            r#"{"ok":true,"playlist_url":"/hls/master.m3u8?t=1"}"#,
        );
        with_app(|app| {
            assert!(app.hls_poll.is_some());
            assert_eq!(app.playback_status, "Waiting for transcode...");
        });
        // The HlsStart request is consumed by its completion; the chapters
        // fetch is still in flight. Poll: master (no variant yet)...
        assert_eq!(pending_purposes(), vec!["Chapters"]);
        on_tick(1_000);
        assert_eq!(pending_purposes(), vec!["Chapters", "PlaylistMaster"]);
        let master_id = last_request_id();
        on_fetch_done(
            master_id,
            200,
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nvariant.m3u8?t=1\n",
        );
        on_tick(2_000);
        assert!(pending_purposes().contains(&"PlaylistVariant"));
        let variant_id = last_request_id();
        on_fetch_done(variant_id, 200, "#EXTM3U\n#EXT-X-TARGETDURATION:4\n");
        with_app(|app| {
            assert!(app.hls_poll.is_none());
            assert_eq!(app.pending_seek, 120.0);
            assert!(app.playback_status.is_empty());
        });
        // First frames: the resume seek fires.
        on_video_event(VIDEO_PLAYING, 0.0);
        with_app(|app| assert_eq!(app.pending_seek, 0.0));
        // Position reporting after the interval.
        on_video_event(VIDEO_TIMEUPDATE, 45.0);
        on_tick(20_000);
        assert!(pending_purposes().contains(&"Position"));
    }

    #[test]
    fn ended_playback_marks_watched_and_returns() {
        test_app("https://mk.example");
        with_app(|app| {
            app.playing_guid = "g1".to_string();
            app.view = View::Playing;
        });
        on_video_event(VIDEO_ENDED, 0.0);
        with_app(|app| assert_eq!(app.view, View::Movies));
        assert!(pending_purposes().contains(&"Watched"));
        assert!(pending_purposes().contains(&"HlsStop"));
    }

    #[test]
    fn short_menu_press_skips_chapter_long_press_opens_overlay() {
        test_app("https://mk.example");
        with_app(|app| {
            app.view = View::Playing;
            app.playing_guid = "g1".to_string();
            app.chapters = vec![
                Chapter {
                    position: 0.0,
                    title: "Start".into(),
                },
                Chapter {
                    position: 60.0,
                    title: "Middle".into(),
                },
                Chapter {
                    position: 120.0,
                    title: "End".into(),
                },
            ];
            app.last_position = 10.0;
        });
        // Short press: next chapter (index 1 at position 10).
        on_key(KEY_MENU, true, false, 1_000);
        on_key(KEY_MENU, false, false, 1_200);
        with_app(|app| assert!(!app.chapter_overlay_open));
        // Long press: the overlay opens; OK jumps and closes.
        on_key(KEY_MENU, true, false, 2_000);
        on_key(KEY_MENU, false, false, 2_800);
        with_app(|app| assert!(app.chapter_overlay_open));
        on_key(KEY_DOWN, true, false, 3_000);
        on_key(KEY_OK, true, false, 3_100);
        with_app(|app| assert!(!app.chapter_overlay_open));
    }

    #[test]
    fn back_during_playback_finishes_it() {
        test_app("https://mk.example");
        with_app(|app| {
            app.playing_guid = "g1".to_string();
            app.view = View::Playing;
        });
        on_key(461, true, false, 100);
        with_app(|app| {
            assert_eq!(app.view, View::Movies);
            assert!(app.playing_guid.is_empty());
        });
        assert!(pending_purposes().contains(&"HlsStop"));
    }

    #[test]
    fn login_submit_and_failure_dialog() {
        test_app("https://mk.example");
        on_login_submit("user\0pass\01");
        with_app(|app| assert!(app.login_in_flight));
        assert_eq!(pending_purposes(), vec!["Login"]);
        let id = first_request_id();
        on_fetch_done(id, 401, r#"{"error":"bad password"}"#);
        with_app(|app| {
            assert!(!app.login_in_flight);
            let dialog = app.dialog.as_ref().unwrap();
            assert_eq!(dialog.title, "Sign-in failed");
            assert_eq!(dialog.message, "bad password");
        });
    }

    #[test]
    fn login_success_goes_to_categories() {
        test_app("https://mk.example");
        on_login_submit("user\0pass\00");
        let id = first_request_id();
        on_fetch_done(id, 200, r#"{"user_id":7}"#);
        with_app(|app| assert_eq!(app.view, View::Categories));
    }

    #[test]
    fn catalog_401_offers_relogin() {
        test_app("https://mk.example");
        with_app(|app| app.open_category(0));
        let id = first_request_id();
        on_fetch_done(id, 401, "");
        with_app(|app| {
            let dialog = app.dialog.as_ref().unwrap();
            assert_eq!(dialog.title, "Sign-in required");
        });
        // Dismissing the dialog returns to sign-in.
        on_key(KEY_OK, true, false, 100);
        with_app(|app| {
            assert!(app.dialog.is_none());
            assert_eq!(app.view, View::Login);
        });
    }

    #[test]
    fn server_settings_round_trip() {
        test_app("https://mk.example");
        on_key(KEY_MENU, true, false, 100); // from Login view
        with_app(|app| assert_eq!(app.view, View::LoginServer));
        on_server_submit("https://mk2.example/");
        with_app(|app| {
            assert_eq!(app.server_url, "https://mk2.example/");
            assert_eq!(app.view, View::Login);
        });
        on_server_cancel();
        with_app(|app| assert_eq!(app.view, View::Login));
    }

    #[test]
    fn stale_results_are_dropped() {
        test_app("https://mk.example");
        with_app(|app| app.open_category(0));
        let id = first_request_id();
        // Navigate to a different category while the fetch is in flight:
        // the result carries the old slug and must be dropped.
        with_app(|app| app.current_category = Some(CATEGORIES[2]));
        on_fetch_done(id, 200, r#"{"items":[{"guid":"g","title":"t"}]}"#);
        with_app(|app| assert!(app.movie_items.is_empty()));
    }

    fn first_request_id() -> i32 {
        APP.with(|cell| cell.borrow().as_ref().unwrap().pending[0].0)
    }

    fn last_request_id() -> i32 {
        APP.with(|cell| {
            let guard = cell.borrow();
            let pending = &guard.as_ref().unwrap().pending;
            pending[pending.len() - 1].0
        })
    }
}
