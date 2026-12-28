//! Read-only JSON catalog for non-browser clients (the Roku channel).
//!
//! `GET /api/catalog/{category}` returns the titles of one media category
//! that have local media, as JSON:
//!
//! ```json
//! {
//!   "category": "movie",
//!   "items": [
//!     {
//!       "type": "movie",
//!       "guid": "<mm_media_guid>",
//!       "title": "The Movie",
//!       "subtitle": "2020",
//!       "poster": "/thumbs/512/image/Movie/x.jpg"
//!     }
//!   ]
//! }
//! ```
//!
//! `guid` is the `mm_media_guid` the playback endpoints take; `poster` is a
//! server-relative URL the client resolves against its configured server
//! base — a device-sized variant under the `/thumbs` resize mount (see
//! [`super::bp_api_image`]), or the `/static` placeholder icon.
//!
//! v1 supports only `movie`: TV and music have no media-level read that
//! returns the media guids the player needs, so any other category answers
//! 404 JSON until that exists. Like the other `/api/*` endpoints this
//! requires an authenticated session (the cookie from `POST /api/login`)
//! and the `User::View` right.
//!
//! `GET /api/catalog/movie/{guid}` returns the detail document of one
//! catalog item for the Roku detail page (see
//! [`api_catalog_movie_detail`]).
//!
//! `GET /api/catalog/movie/{guid}/chapters` returns the chapter markers of
//! one catalog item's media file for chapter skipping — the Roku channel's
//! `*`-key skip and the web playback page's chapter toolbar both read it
//! (see [`api_catalog_movie_chapters`]).
//!
//! `POST /api/catalog/movie/{guid}/watched` is the one state-changing
//! Roku endpoint: the channel calls it when a playback runs to its end,
//! and the server marks the movie watched for the session user (see
//! [`api_catalog_movie_watched`]).

use super::bp_api_image::{BACKDROP_THUMB_WIDTH, POSTER_THUMB_WIDTH};
use crate::AppState;
use crate::mk_lib_database;
use axum::extract::{Path, Query, State};
use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use mk_lib_common::mk_lib_common_enum_media_type::DLMediaType;
use serde_json::{Value, json};
use sqlx::postgres::PgPool;

/// Upper bound on one catalog page. The Roku grid virtualizes and pages
/// lazily (a short page — fewer items than the requested limit — ends the
/// walk), so no single response has to cover the whole library; this cap
/// keeps a hand-edited `limit` from asking for an unbounded page.
const CATALOG_LIMIT: i64 = 1000;
/// Default page size when a client asks for no `limit`.
const CATALOG_DEFAULT_LIMIT: i64 = 1000;

/// How many top-billed cast members the detail document carries.
const DETAIL_CAST_LIMIT: usize = 10;

/// The placeholder the web UI shows for a title without artwork; served
/// from the unauthenticated `/static` mount like the web card does.
const DEFAULT_MOVIE_POSTER: &str = "/static/image/Movie-icon.png";

/// The four-digit release year of a `release_date` string, or empty when it
/// is missing or does not begin with a year.
fn movie_year(release_date: &str) -> &str {
    release_date
        .get(..4)
        .filter(|year| year.bytes().all(|byte| byte.is_ascii_digit()))
        .unwrap_or("")
}

/// Query parameters of one catalog page. All optional: absent values fall
/// back to the whole-library default (what the channel's first build asked
/// for). A page returning fewer items than its `limit` is the last one —
/// the client walks forward until that happens, so no total is reported.
#[derive(Debug, serde::Deserialize)]
pub struct CatalogQuery {
    offset: Option<i64>,
    limit: Option<i64>,
    /// Watch-status filter for the listing: absent/empty lists everything,
    /// `unwatched`/`watched` filter on the user's status flag. Allow-listed
    /// below — the query does a JSON key lookup, so only known keys pass.
    status: Option<String>,
}

/// The watch-status values a catalog page accepts, mirroring the media
/// movie filter's status values (`unwatched` is the special negation,
/// `in_progress` the saved-resume-position match; the rest are
/// `mm_status_user_json` keys). Anything else falls back to "no filter".
fn catalog_status_filter(status: Option<&str>) -> &'static str {
    match status {
        Some("unwatched") => "unwatched",
        Some("watched") => "watched",
        Some("in_progress") => "in_progress",
        _ => "",
    }
}

pub async fn api_catalog(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(category): Path<String>,
    Query(query): Query<CatalogQuery>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::GET],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": "authentication required"})),
        )
            .into_response();
    }

    // v1: movies only. Any other category is a 404 until a media-level read
    // that returns media guids exists for it.
    if category != "movie" {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"error": "unknown category", "category": category})),
        )
            .into_response();
    }

    // Clamp the page window: offset counts from zero, limit from one title
    // up to the whole-library cap. Garbage values fall back to the defaults
    // rather than failing the page.
    let offset = query.offset.filter(|value| *value >= 0).unwrap_or(0);
    let limit = query
        .limit
        .filter(|value| (1..=CATALOG_LIMIT).contains(value))
        .unwrap_or(CATALOG_DEFAULT_LIMIT);

    let rows = match mk_lib_database::database_media::mk_lib_database_media_movie::
        mk_lib_database_media_movie_filter_read(
            &state.sqlx_pool_ro,
            DLMediaType::MOVIE,
            current_user.id,
            "",
            "",
            "",
            catalog_status_filter(query.status.as_deref()),
            offset,
            limit,
        )
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, "api_catalog: movie filter read failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": "unable to read the catalog"})),
            )
                .into_response();
        }
    };

    let items: Vec<Value> = rows
        .iter()
        .map(|row| {
            // Hand out the grid-sized resize variant (the Roku grid renders
            // 240-340px posters; decoding TMDB originals on-device is too
            // heavy) so the client only prepends its server base. An empty
            // poster falls back to the placeholder.
            let poster = if row.mm_poster.is_empty() {
                DEFAULT_MOVIE_POSTER.to_string()
            } else {
                format!("/thumbs/{}{}", POSTER_THUMB_WIDTH, row.mm_poster)
            };
            json!({
                "type": "movie",
                "guid": row.mm_media_guid,
                "title": row.mm_metadata_movie_name,
                "subtitle": movie_year(&row.mm_date),
                "poster": poster,
                // The representative media file's path: clients that play
                // the file directly (theater_thin via the Pi controller)
                // resolve it without a second query. The Roku channel
                // ignores it (it plays through hls/start by guid).
                "media_path": row.mm_media_path,
            })
        })
        .collect();

    (
        StatusCode::OK,
        axum::Json(json!({
            "category": "movie",
            "items": items,
            "offset": offset,
            "limit": limit,
        })),
    )
        .into_response()
}

/// `GET /api/catalog/movie/{guid}`: the detail document of one movie for
/// the Roku detail page (the web app's movie detail page, reduced to JSON).
///
/// `guid` is the `mm_media_guid` the catalog lists and the playback
/// endpoints take; the response resolves it to the movie metadata:
///
/// ```json
/// {
///   "type": "movie",
///   "guid": "<mm_media_guid>",
///   "title": "The Movie",
///   "tagline": "...",
///   "year": "2010",
///   "plot": "...",
///   "runtime": 148,
///   "rating": 7.8,
///   "genres": ["Action"],
///   "cast": [{"name": "...", "character": "..."}],
///   "poster": "/thumbs/512/image/Movie/x.jpg",
///   "backdrop": "/thumbs/1920/image/Movie/x.jpg"
/// }
/// ```
///
/// `poster`/`backdrop` follow the catalog's image convention (server-relative
/// resize variants under `/thumbs`; `backdrop` stays empty when the movie has
/// none). Same session auth as the catalog.
pub async fn api_catalog_movie_detail(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(guid): Path<uuid::Uuid>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::GET],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": "authentication required"})),
        )
            .into_response();
    }

    // The guid is a media guid: resolve the movie metadata it belongs to,
    // exactly like the web media detail page.
    let metadata_guid =
        match mk_lib_database::database_media::mk_lib_database_media_movie::
            mk_lib_database_media_metadata_guid_by_media_guid(&state.sqlx_pool_ro, guid).await
        {
            Ok(Some(metadata_guid)) => metadata_guid,
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({"error": "movie not found", "guid": guid})),
                )
                    .into_response();
            }
            Err(error) => {
                tracing::error!(%error, guid = ?guid, "api_catalog_movie_detail: metadata guid lookup failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "unable to read the movie"})),
                )
                    .into_response();
            }
        };
    let movie = match mk_lib_database::database_metadata::mk_lib_database_metadata_movie::
        mk_lib_database_metadata_movie_detail_by_guid(
            &state.sqlx_pool_ro,
            metadata_guid,
            current_user.id,
        )
        .await
    {
        Ok(row) => row,
        Err(sqlx::Error::RowNotFound) => {
            return (
                StatusCode::NOT_FOUND,
                axum::Json(json!({"error": "movie not found", "guid": guid})),
            )
                .into_response();
        }
        Err(error) => {
            tracing::error!(%error, metadata_guid = ?metadata_guid, "api_catalog_movie_detail: detail query failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": "unable to read the movie"})),
            )
                .into_response();
        }
    };

    // Images follow the catalog convention: device-sized resize variants
    // under /thumbs (the detail view renders the poster at 300px and the
    // backdrop at 1920px), and an empty poster falls back to the
    // placeholder. An empty backdrop stays empty so the client can hide it.
    let poster = if movie.mm_poster.is_empty() {
        DEFAULT_MOVIE_POSTER.to_string()
    } else {
        format!("/thumbs/{}{}", POSTER_THUMB_WIDTH, movie.mm_poster)
    };
    let backdrop = match movie.mm_backrop.as_deref() {
        Some(backdrop) if !backdrop.is_empty() => {
            format!("/thumbs/{}{}", BACKDROP_THUMB_WIDTH, backdrop)
        }
        _ => String::new(),
    };

    let genres: Vec<Value> = movie
        .mm_genre
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|genre| genre.get("name").and_then(|name| name.as_str()))
        .map(|name| json!(name))
        .collect();

    // Top-billed cast only (TMDB billing order): the Roku detail line has
    // no room for the full credits, and person links need the metadata
    // person pages the Roku client does not have.
    let cast: Vec<Value> = movie.mm_metadata_movie_json["credits"]["cast"]
        .as_array()
        .into_iter()
        .flatten()
        .take(DETAIL_CAST_LIMIT)
        .filter_map(|member| {
            let name = member.get("name").and_then(|name| name.as_str())?;
            Some(json!({
                "name": name,
                "character": member
                    .get("character")
                    .and_then(|character| character.as_str())
                    .unwrap_or(""),
            }))
        })
        .collect();

    (
        StatusCode::OK,
        axum::Json(json!({
            "type": "movie",
            "guid": guid,
            "title": movie.mm_metadata_movie_name,
            "tagline": movie.mm_metadata_tagline.unwrap_or_default(),
            "year": movie_year(&movie.mm_date),
            "plot": movie.mm_metadata_movie_json
                .get("overview")
                .and_then(|overview| overview.as_str())
                .unwrap_or(""),
            "runtime": movie.mm_metadata_runtime,
            "rating": movie.mm_metadata_vote_average,
            "genres": genres,
            "cast": cast,
            "poster": poster,
            "backdrop": backdrop,
        })),
    )
        .into_response()
}

/// `GET /api/catalog/movie/{guid}/chapters`: the chapter markers of one
/// catalog item's media file, for chapter skipping — the Roku channel (a
/// short `*` press skips to the next chapter, a held `*` opens the chapter
/// list) and the web playback page (previous/next buttons and the `[` / `]`
/// keys). Both fetch them alongside the transcode start so the skip never
/// waits on the network mid-playback.
///
/// `guid` is the `mm_media_guid` the catalog lists; the markers come from the
/// media file's stored ffprobe document (`mm_media_ffprobe_json`, probed with
/// `-show_chapters` at scan time):
///
/// ```json
/// {
///   "type": "movie",
///   "guid": "<mm_media_guid>",
///   "chapters": [
///     { "position": 0.0, "title": "Chapter 1" },
///     { "position": 1234.5, "title": "" }
///   ]
/// }
/// ```
///
/// `position` is the chapter start in seconds from the beginning of the media
/// (the same unit the Roku player's `seek` field takes), in ascending order;
/// `title` is ffprobe's `tags.title`, empty when the chapter has none. Media
/// without chapters (LD rips and the like) answer an empty list — the normal
/// case, not an error. Same session auth as the rest of the catalog.
pub async fn api_catalog_movie_chapters(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(guid): Path<uuid::Uuid>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::GET],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": "authentication required"})),
        )
            .into_response();
    }

    // The markers live on the media row itself (the scanner's ffprobe pass
    // stores the document there); no metadata join is needed.
    let row: Option<(Option<serde_json::Value>,)> = match sqlx::query_as(
        r#"select mm_media_ffprobe_json from mm_media where mm_media_guid = $1"#,
    )
    .bind(guid)
    .fetch_optional(&state.sqlx_pool_ro)
    .await
    {
        Ok(row) => row,
        Err(error) => {
            tracing::error!(%error, guid = ?guid, "api_catalog_movie_chapters: ffprobe read failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": "unable to read the chapters"})),
            )
                .into_response();
        }
    };
    let Some((ffprobe,)) = row else {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"error": "movie not found", "guid": guid})),
        )
            .into_response();
    };
    // The column is nullable: an unprobed file simply has no chapters.
    let ffprobe = ffprobe.unwrap_or(Value::Null);

    let chapters: Vec<Value> = chapters_from_ffprobe(&ffprobe)
        .iter()
        .map(|marker| json!({"position": marker.position, "title": marker.title}))
        .collect();

    (
        StatusCode::OK,
        axum::Json(json!({
            "type": "movie",
            "guid": guid,
            "chapters": chapters,
        })),
    )
        .into_response()
}

/// One chapter marker as served to the client.
#[derive(Debug, PartialEq)]
struct ChapterMarker {
    /// Chapter start, in seconds from the beginning of the media.
    position: f64,
    /// Chapter title from ffprobe's `tags.title`; empty when absent.
    title: String,
}

/// The chapter markers of an ffprobe document, in ascending start-time order.
///
/// Mirrors mktranscode's `chapter_images::parse_chapters` (the scanner's
/// ffprobe pass stores the document in `mm_media_ffprobe_json`): entries
/// without a usable, non-negative `start_time` are skipped (ffprobe reports
/// `start_time` as a string, but tolerate numbers too). Media without
/// chapters simply have no `chapters` key — an empty list is the normal
/// answer for them.
fn chapters_from_ffprobe(ffprobe: &serde_json::Value) -> Vec<ChapterMarker> {
    let Some(chapters) = ffprobe.get("chapters").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut markers: Vec<ChapterMarker> = chapters
        .iter()
        .filter_map(|chapter| {
            let position = chapter["start_time"]
                .as_str()
                .and_then(|raw| raw.parse::<f64>().ok())
                .or_else(|| chapter["start_time"].as_f64())
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)?;
            let title = chapter["tags"]["title"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            Some(ChapterMarker { position, title })
        })
        .collect();
    // ffprobe lists chapters in media order; sort anyway so the client can
    // rely on ascending positions without re-checking the document.
    markers.sort_by(|left, right| {
        left.position
            .partial_cmp(&right.position)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    markers
}

/// `POST /api/catalog/movie/{guid}/watched`: mark the movie watched for
/// the session user.
///
/// `guid` is the `mm_media_guid` (the catalog/playback identifier) the
/// Roku channel reports when a playback runs to its end. The server
/// resolves the movie's metadata and merges `watched: true` into the
/// user's status document, preserving the other flags. Answers
/// `{"ok": true}` on success, 404 JSON when the media guid has no linked
/// movie metadata, and 500 JSON on a query failure.
pub async fn api_catalog_movie_watched(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(guid): Path<uuid::Uuid>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": "authentication required"})),
        )
            .into_response();
    }
    match mk_lib_database::database_metadata::mk_lib_database_metadata_movie::
        mk_lib_database_metadata_movie_mark_watched(
            &state.sqlx_pool_rw,
            guid,
            current_user.id,
        )
        .await
    {
        Ok(true) => (StatusCode::OK, axum::Json(json!({"ok": true}))).into_response(),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"error": "movie not found", "guid": guid})),
        )
            .into_response(),
        Err(error) => {
            tracing::error!(%error, guid = ?guid, "api_catalog_movie_watched: mark watched failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": "unable to mark watched"})),
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movie_year_extracts_leading_year() {
        assert_eq!(movie_year("2020-11-05"), "2020");
        assert_eq!(movie_year("1999"), "1999");
        // Missing, too short, or non-numeric leading characters.
        assert_eq!(movie_year(""), "");
        assert_eq!(movie_year("20"), "");
        assert_eq!(movie_year("unknown"), "");
        assert_eq!(movie_year("-2020"), "");
    }

    #[test]
    fn chapters_from_ffprobe_parses_and_sorts_markers() {
        // ffprobe reports start_time as a string; tolerate numbers too. The
        // document is deliberately out of order to pin the sort.
        let ffprobe = json!({
            "chapters": [
                {"start_time": "60.0", "tags": {"title": "Third"}},
                {"start_time": "0.000", "tags": {"title": "Chapter 1"}},
                {"start_time": 1234.5}
            ]
        });
        let chapters = chapters_from_ffprobe(&ffprobe);
        assert_eq!(chapters.len(), 3);
        assert_eq!(chapters[0].position, 0.0);
        assert_eq!(chapters[0].title, "Chapter 1");
        assert_eq!(chapters[1].position, 60.0);
        assert_eq!(chapters[1].title, "Third");
        assert_eq!(chapters[2].position, 1234.5);
        assert_eq!(chapters[2].title, "");
    }

    #[test]
    fn chapters_from_ffprobe_skips_unusable_entries() {
        let ffprobe = json!({
            "chapters": [
                {"start_time": "-5.0", "tags": {"title": "negative"}},
                {"start_time": "garbage", "tags": {"title": "unparseable"}},
                {"tags": {"title": "no start time"}},
                {"start_time": "10.0", "tags": {"title": "good"}}
            ]
        });
        let chapters = chapters_from_ffprobe(&ffprobe);
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].position, 10.0);
        assert_eq!(chapters[0].title, "good");
    }

    #[test]
    fn chapters_from_ffprobe_missing_key_yields_empty_list() {
        assert!(chapters_from_ffprobe(&json!({})).is_empty());
        assert!(chapters_from_ffprobe(&json!({"chapters": "nope"})).is_empty());
    }

    #[test]
    fn catalog_status_filter_allow_lists_known_values() {
        // Absent = no filter (the whole-library default).
        assert_eq!(catalog_status_filter(None), "");
        assert_eq!(catalog_status_filter(Some("unwatched")), "unwatched");
        assert_eq!(catalog_status_filter(Some("watched")), "watched");
        assert_eq!(catalog_status_filter(Some("in_progress")), "in_progress");
        // The query does a JSON key lookup, so unknown keys fall back to
        // "no filter" rather than reaching the database.
        assert_eq!(catalog_status_filter(Some("")), "");
        assert_eq!(catalog_status_filter(Some("garbage")), "");
    }
}
