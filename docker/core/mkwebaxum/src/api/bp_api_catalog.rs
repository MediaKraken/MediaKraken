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
//!       "poster": "/metadata/image/Movie/x.jpg"
//!     }
//!   ]
//! }
//! ```
//!
//! `guid` is the `mm_media_guid` the playback endpoints take; `poster` is a
//! server-relative URL the client resolves against its configured server
//! base (the `/metadata` image mount, or the `/static` placeholder icon).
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
//! `POST /api/catalog/movie/{guid}/watched` is the one state-changing
//! Roku endpoint: the channel calls it when a playback runs to its end,
//! and the server marks the movie watched for the session user (see
//! [`api_catalog_movie_watched`]).

use crate::AppState;
use crate::mk_lib_database;
use axum::extract::{Path, State};
use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use mk_lib_common::mk_lib_common_enum_media_type::DLMediaType;
use serde_json::{Value, json};
use sqlx::postgres::PgPool;

/// How many titles one catalog call returns. The Roku grid virtualizes, so
/// a single page covering the whole library is enough for v1.
const CATALOG_LIMIT: i64 = 1000;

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

pub async fn api_catalog(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(category): Path<String>,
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

    let rows = match mk_lib_database::database_media::mk_lib_database_media_movie::
        mk_lib_database_media_movie_filter_read(
            &state.sqlx_pool_ro,
            DLMediaType::MOVIE,
            current_user.id,
            "",
            "",
            "",
            "",
            0,
            CATALOG_LIMIT,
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
            // The web cards render the stored poster against the /metadata
            // image mount; mirror that so the client only prepends its
            // server base. An empty poster falls back to the placeholder.
            let poster = if row.mm_poster.is_empty() {
                DEFAULT_MOVIE_POSTER.to_string()
            } else {
                format!("/metadata{}", row.mm_poster)
            };
            json!({
                "type": "movie",
                "guid": row.mm_media_guid,
                "title": row.mm_metadata_movie_name,
                "subtitle": movie_year(&row.mm_date),
                "poster": poster,
            })
        })
        .collect();

    (
        StatusCode::OK,
        axum::Json(json!({"category": "movie", "items": items})),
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
///   "poster": "/metadata/image/Movie/x.jpg",
///   "backdrop": "/metadata/image/Movie/x.jpg"
/// }
/// ```
///
/// `poster`/`backdrop` follow the catalog's image convention (server-relative
/// against the `/metadata` mount; `backdrop` stays empty when the movie has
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

    // Images follow the catalog convention: the web cards render the stored
    // poster against the /metadata image mount, and an empty poster falls
    // back to the placeholder. An empty backdrop stays empty so the client
    // can hide it.
    let poster = if movie.mm_poster.is_empty() {
        DEFAULT_MOVIE_POSTER.to_string()
    } else {
        format!("/metadata{}", movie.mm_poster)
    };
    let backdrop = match movie.mm_backrop.as_deref() {
        Some(backdrop) if !backdrop.is_empty() => format!("/metadata{}", backdrop),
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
}
