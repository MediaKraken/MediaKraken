//! HTML builders for the widget views. Every dynamic string goes through
//! [`esc`]; the layout mirrors theater_roku's HomeScene view groups
//! (login / categories / movies / detail / playing, plus the modal error
//! dialog), styled for a 10-foot TV UI in web/style.css.

use crate::api::server_origin;
use crate::app::{self, App, View};

/// Placeholder poster for records without artwork (the same fallback the
/// Roku channel used).
pub const PLACEHOLDER_POSTER: &str = "/static/image/Movie-icon.png";

/// Escape a string for HTML text content and quoted attributes.
pub fn esc(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// "h:mm:ss" (or "mm:ss" under an hour) for a chapter's start time (port
/// of the Roku `formatChapterTime`).
pub fn format_chapter_time(seconds: f64) -> String {
    let mut total = seconds as i64;
    if total < 0 {
        total = 0;
    }
    let hours = total / 3600;
    let minutes = (total - hours * 3600) / 60;
    let secs = total - hours * 3600 - minutes * 60;
    if hours > 0 {
        format!("{hours}:{}:{}", pad2(minutes), pad2(secs))
    } else {
        format!("{}:{}", pad2(minutes), pad2(secs))
    }
}

/// Two-digit zero padding (port of the Roku `pad2`).
pub fn pad2(value: i64) -> String {
    if value < 10 {
        format!("0{value}")
    } else {
        format!("{value}")
    }
}

/// Chapter titles run long enough to overflow a row: cap them so every row
/// stays on one line (port of the Roku `truncateChapterTitle`, measured in
/// characters like BrightScript's Len()).
pub fn truncate_chapter_title(title: &str) -> String {
    let count = title.chars().count();
    if count <= 55 {
        return title.to_string();
    }
    let mut truncated: String = title.chars().take(54).collect();
    truncated.push_str("...");
    truncated
}

/// The whole `#stage` content for the current state (the modal dialog,
/// when open, renders on top of whatever view is showing).
pub fn stage_html(app: &App) -> String {
    let mut html = match app.view {
        View::Login => login_view(app),
        View::LoginServer => server_view(app),
        View::Categories => categories_view(app),
        View::Movies => movies_view(app),
        View::Detail => detail_view(app),
        View::Playing => playing_view(app),
    };
    if let Some(dialog) = &app.dialog {
        html.push_str(&dialog_html(&dialog.title, &dialog.message));
    }
    html
}

fn login_view(app: &App) -> String {
    format!(
        r#"<div class="view login">
  <h1>MediaKraken</h1>
  <p class="hint">Sign in to {origin}</p>
  <form id="login-form">
    <label>Username
      <input id="login-user" type="text" autocomplete="username" class="focused">
    </label>
    <label>Password
      <input id="login-pass" type="password" autocomplete="current-password">
    </label>
    <label class="check-row"><input id="login-remember" type="checkbox"> Remember me</label>
    <button type="submit">Sign in</button>
  </form>
  <p class="status">{status}</p>
</div>"#,
        origin = esc(&server_origin(&app.server_url)),
        status = esc(&app.login_status),
    )
}

fn server_view(app: &App) -> String {
    format!(
        r#"<div class="view server">
  <h1>Server</h1>
  <form id="server-form">
    <label>Server URL
      <input id="server-url" type="text" value="{server}" class="focused">
    </label>
    <div class="button-row">
      <button type="submit">Save</button>
      <button type="button" id="server-cancel">Cancel</button>
    </div>
  </form>
  <p class="status">Widget origin: {page_origin}</p>
  <p class="status hint">Add the widget origin to MKWEBAPP_ALLOWED_ORIGINS and
    set MKWEBAPP_CORS_ORIGINS=* plus MKWEBAPP_SESSION_COOKIE_SAME_SITE=None on the server.</p>
</div>"#,
        server = esc(&app.server_url),
        page_origin = esc(app.page_origin()),
    )
}

fn categories_view(app: &App) -> String {
    let mut tiles = String::new();
    for (index, category) in app::CATEGORIES.iter().enumerate() {
        tiles.push_str(&format!(
            r#"<div class="tile{}">{}</div>"#,
            if index == app.category_index {
                " focused"
            } else {
                ""
            },
            esc(category.title),
        ));
    }
    format!(
        r#"<div class="view categories">
  <div class="topbar"><span class="server">Server: {server}</span></div>
  <div class="grid category-grid">{tiles}</div>
  <p class="status">OK: open    Menu: server settings    Back: exit</p>
</div>"#,
        server = esc(&app.server_url),
        tiles = tiles,
    )
}

fn movies_view(app: &App) -> String {
    let mut tiles = String::new();
    for (index, item) in app.movie_items.iter().enumerate() {
        let poster = if item.poster.is_empty() {
            PLACEHOLDER_POSTER
        } else {
            &item.poster
        };
        tiles.push_str(&format!(
            r#"<div class="tile poster-tile{}"><img src="{origin}{poster}" alt="" loading="lazy"><span class="tile-title">{title}</span></div>"#,
            if index == app.movie_index { " focused" } else { "" },
            origin = esc(&server_origin(&app.server_url)),
            poster = esc(poster),
            title = esc(&item.title),
        ));
    }
    let title = app
        .current_category
        .map(|category| category.title)
        .unwrap_or("");
    format!(
        r#"<div class="view movies">
  <div class="topbar"><span class="title">{title}</span></div>
  <div class="grid movie-grid">{tiles}</div>
  <p class="status">{status}</p>
</div>"#,
        title = esc(title),
        tiles = tiles,
        status = esc(&app.movies_status),
    )
}

fn detail_view(app: &App) -> String {
    let document = app.detail.clone();
    let (title, meta, tagline, plot, cast, poster, backdrop) = match &document {
        Some(movie) => (
            json_str(movie, "title"),
            detail_meta(movie),
            json_str(movie, "tagline"),
            json_str(movie, "plot"),
            detail_cast(movie),
            json_str(movie, "poster"),
            json_str(movie, "backdrop"),
        ),
        None => (
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ),
    };
    let origin = server_origin(&app.server_url);
    let poster_url = if poster.is_empty() {
        format!("{origin}{PLACEHOLDER_POSTER}")
    } else {
        format!("{origin}{poster}")
    };
    let backdrop_style = if backdrop.is_empty() {
        String::new()
    } else {
        format!(
            r#" style="background-image:url('{}')""#,
            esc(&format!("{origin}{backdrop}"))
        )
    };
    format!(
        r#"<div class="view detail">
  <div class="detail-backdrop"{backdrop_style}></div>
  <div class="detail-body">
    <img class="detail-poster" src="{poster_url}" alt="">
    <div class="detail-info">
      <h1>{title}</h1>
      <p class="meta">{meta}</p>
      {tagline_html}{plot_html}{cast_html}
    </div>
  </div>
  <p class="status">{status}</p>
</div>"#,
        backdrop_style = backdrop_style,
        poster_url = esc(&poster_url),
        title = esc(&title),
        meta = esc(&meta),
        tagline_html = if tagline.is_empty() {
            String::new()
        } else {
            format!(r#"<p class="tagline">{}</p>"#, esc(&tagline))
        },
        plot_html = if plot.is_empty() {
            String::new()
        } else {
            format!(r#"<p class="plot">{}</p>"#, esc(&plot))
        },
        cast_html = if cast.is_empty() {
            String::new()
        } else {
            format!(r#"<p class="cast">Cast: {}</p>"#, esc(&cast))
        },
        status = esc(&app.detail_status),
    )
}

fn playing_view(app: &App) -> String {
    let mut html = String::from(r#"<div class="view playing">"#);
    if !app.playback_status.is_empty() {
        html.push_str(&format!(
            r#"<div class="playback-busy"><p>{}</p></div>"#,
            esc(&app.playback_status)
        ));
    }
    if app.chapter_overlay_open {
        let mut rows = String::new();
        let current = app.chapter_index_at(app.last_position);
        for (index, chapter) in app.chapters.iter().enumerate() {
            let marker = if index as isize == current { "> " } else { "" };
            let mut title = chapter.title.clone();
            if title.is_empty() {
                title = format!("Chapter {}", index + 1);
            }
            rows.push_str(&format!(
                r#"<div class="chapter-row{}">{}{}  {}</div>"#,
                if index == app.chapter_index {
                    " focused"
                } else {
                    ""
                },
                marker,
                format_chapter_time(chapter.position),
                esc(&truncate_chapter_title(&title)),
            ));
        }
        html.push_str(&format!(
            r#"<div class="chapter-overlay">
  <h2>Chapters</h2>
  <div class="chapter-list">{rows}</div>
  <p class="status">{status}</p>
</div>"#,
            rows = rows,
            status = esc(&app.chapter_status()),
        ));
    }
    html.push_str("</div>");
    html
}

fn dialog_html(title: &str, message: &str) -> String {
    format!(
        r#"<div class="dialog-backdrop">
  <div class="dialog">
    <h2>{title}</h2>
    <p>{message}</p>
    <p class="status">OK: continue</p>
  </div>
</div>"#,
        title = esc(title),
        message = esc(message),
    )
}

/// A string field of the detail document, "" when absent or not a string.
fn json_str(document: &serde_json::Value, key: &str) -> String {
    document
        .get(key)
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string()
}

/// The detail meta line: year, runtime, rating and genres, joined with the
/// same separators the Roku detail view used (port of `onDetailResult`).
fn detail_meta(movie: &serde_json::Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    let year = json_str(movie, "year");
    if !year.is_empty() {
        parts.push(year);
    }
    if let Some(runtime) = movie.get("runtime").and_then(|value| value.as_i64())
        && runtime > 0
    {
        parts.push(format!("{runtime} min"));
    }
    if let Some(rating) = movie.get("rating").and_then(|value| value.as_f64()) {
        // Whole-number ratings read better without the decimal.
        if rating.fract() == 0.0 {
            parts.push(format!("Rating {}", rating as i64));
        } else {
            parts.push(format!("Rating {rating}"));
        }
    }
    if let Some(genres) = movie.get("genres").and_then(|value| value.as_array()) {
        let names: Vec<&str> = genres
            .iter()
            .filter_map(|genre| genre.as_str())
            .filter(|name| !name.is_empty())
            .collect();
        if !names.is_empty() {
            parts.push(names.join(", "));
        }
    }
    parts.join("   |   ")
}

/// The cast line: names of the cast members, comma-joined.
fn detail_cast(movie: &serde_json::Value) -> String {
    let Some(cast) = movie.get("cast").and_then(|value| value.as_array()) else {
        return String::new();
    };
    let names: Vec<&str> = cast
        .iter()
        .filter_map(|member| member.get("name").and_then(|value| value.as_str()))
        .filter(|name| !name.is_empty())
        .collect();
    names.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{CATEGORY_COLUMNS, MOVIE_COLUMNS};

    #[test]
    fn esc_covers_html_specials() {
        assert_eq!(esc(r#"a<b>&"c'"#), "a&lt;b&gt;&amp;&quot;c&#39;");
        assert_eq!(esc("plain"), "plain");
    }

    #[test]
    fn format_chapter_time_matches_roku_format() {
        assert_eq!(format_chapter_time(0.0), "00:00");
        assert_eq!(format_chapter_time(65.0), "01:05");
        assert_eq!(format_chapter_time(3661.0), "1:01:01");
        assert_eq!(format_chapter_time(-5.0), "00:00");
    }

    #[test]
    fn truncate_chapter_title_caps_at_55_chars() {
        assert_eq!(truncate_chapter_title("short"), "short");
        let long = "x".repeat(80);
        let truncated = truncate_chapter_title(&long);
        assert_eq!(truncated.chars().count(), 57); // 54 + "..."
        assert!(truncated.ends_with("..."));
    }

    #[test]
    fn detail_meta_joins_present_fields() {
        let movie = serde_json::json!({
            "title": "Test",
            "year": "1999",
            "runtime": 136,
            "rating": 8.7,
            "genres": ["Action", "Sci-Fi"],
            "tagline": "Nothing real",
            "plot": "A story.",
            "cast": [{"name": "Neo"}, {"name": ""}, {}],
        });
        assert_eq!(
            detail_meta(&movie),
            "1999   |   136 min   |   Rating 8.7   |   Action, Sci-Fi"
        );
        assert_eq!(detail_cast(&movie), "Neo");
        let empty = serde_json::json!({});
        assert_eq!(detail_meta(&empty), "");
        assert_eq!(detail_cast(&empty), "");
    }

    #[test]
    fn grid_column_counts() {
        assert_eq!(CATEGORY_COLUMNS, 4);
        assert_eq!(MOVIE_COLUMNS, 5);
    }
}
