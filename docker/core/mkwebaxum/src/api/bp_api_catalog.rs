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
