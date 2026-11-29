//! Inotify events posted by the `remote_inotify` program that runs on the
//! share hosts. The program logs in through the normal `/public/login`
//! endpoint (username/password from its JSON config), keeps the session
//! cookie, and posts one event per changed file:
//!
//! ```json
//! { "Path": "/movies/The.Movie.2020.mkv", "Blake3": "<64 lowercase hex chars>" }
//! ```
//!
//! `Path` is the share-root-relative path exactly as stored in
//! `mm_media.mm_media_path` (leading slash); `Blake3` is the file's blake3
//! digest (lowercase hex, as produced by
//! `mk_lib_hash::mk_lib_hash_blake3`). Behavior:
//!
//! - known path: the received hash is stored in `mm_media_blake3`. The
//!   scanner skips files it already knows (path-based dedup) and would
//!   never re-hash them, so this is the only path that updates a changed
//!   file's digest without downloading it.
//! - unknown path: a wake-up is published to the `mkmediascanner` queue so
//!   the scanner's next run lists the share tree and picks the file up.
//!   The scanner reads its path list from the DB, so the message content
//!   is only there to make the trigger traceable in the queue.
//!
//! Like every state-changing request in this app, the client must send an
//! `Origin` (or `Referer`) header that matches `MKWEBAPP_ALLOWED_ORIGINS`,
//! or the same-origin middleware answers 403 before this handler runs.
//! Sessions expire after one hour of inactivity, so the program must be
//! prepared to re-login.

use crate::AppState;
use crate::mk_lib_database;
use axum::extract::State;
use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use serde::Deserialize;
use serde_json::json;
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// One inotify event from a remote share host. The `PascalCase` keys
/// follow the existing `mk_inotify` payload convention (`Type`, `Path`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct InotifyEvent {
    path: String,
    blake3: String,
}

/// A valid event path: non-empty and share-root-relative (leading slash),
/// the same shape `mm_media.mm_media_path` stores.
fn valid_inotify_path(path: &str) -> bool {
    !path.is_empty() && path.starts_with('/')
}

/// A valid blake3 digest: exactly 64 lowercase hex characters, matching
/// what `mk_lib_hash::mk_lib_hash_blake3` produces.
fn valid_blake3_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub async fn api_inotify(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    axum::Json(event): axum::Json<InotifyEvent>,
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

    if !valid_inotify_path(&event.path) {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({
                "error": "path must be a non-empty share-relative path starting with '/'"
            })),
        )
            .into_response();
    }
    if !valid_blake3_hash(&event.blake3) {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": "blake3 must be 64 lowercase hex characters"})),
        )
            .into_response();
    }

    let known_media: Option<(Uuid, Option<String>)> = match sqlx::query_as(
        r#"select mm_media_guid, mm_media_blake3
        from mm_media
        where mm_media_path = $1 limit 1"#,
    )
    .bind(&event.path)
    .fetch_optional(&state.sqlx_pool_ro)
    .await
    {
        Ok(row) => row,
        Err(error) => {
            tracing::error!(path = %event.path, "api_inotify: media lookup failed: {error}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": "unable to look up the media record"})),
            )
                .into_response();
        }
    };

    // Unknown file: wake the scanner so its next run lists the share tree
    // and picks the file up. The wake-up content is not read by the
    // scanner; the path is only there to make the trigger traceable.
    let Some((media_guid, existing_hash)) = known_media else {
        // Collapse each Result before the next await: the rabbitmq error
        // type (Box<dyn std::error::Error>) is not Send and must not stay
        // alive across an await point (same constraint noted in
        // admin::bp_library::admin_library_media_scan).
        let (rabbit_connection, rabbit_channel) =
            match mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_connect("mkwebapp").await {
                Ok(pair) => pair,
                Err(error) => {
                    tracing::error!(
                        path = %event.path,
                        "api_inotify: rabbitmq connect failed: {error}"
                    );
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        axum::Json(json!({"error": "unable to queue the media scan"})),
                    )
                        .into_response();
                }
            };
        let publish_ok = matches!(
            mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_publish_with_retry(
                &rabbit_connection,
                "mkmediascanner",
                json!({
                    "Type": "Remote Inotify",
                    "Path": event.path,
                })
                .to_string(),
            )
            .await,
            Ok(())
        );
        let _ = mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_close(rabbit_channel, rabbit_connection)
            .await;
        if !publish_ok {
            tracing::error!(path = %event.path, "api_inotify: scan wake-up publish failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": "unable to queue the media scan"})),
            )
                .into_response();
        }
        return (
            StatusCode::OK,
            axum::Json(json!({
                "status": "ok",
                "media_known": false,
                "hash_updated": false,
                "scan_queued": true,
            })),
        )
            .into_response();
    };

    // Known file: store the digest the share host computed (skip the write
    // when it is unchanged so repeated events stay no-ops).
    let hash_updated = match &existing_hash {
        Some(current) if *current == event.blake3 => false,
        _ => match mk_lib_database::database_media::mk_lib_database_media::
            mk_lib_database_media_blake3_update(&state.sqlx_pool_rw, media_guid, &event.blake3)
            .await
        {
            Ok(()) => true,
            Err(error) => {
                tracing::error!(
                    guid = %media_guid,
                    path = %event.path,
                    "api_inotify: blake3 update failed: {error}"
                );
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "unable to store the blake3 hash"})),
                )
                    .into_response();
            }
        },
    };
    (
        StatusCode::OK,
        axum::Json(json!({
            "status": "ok",
            "media_known": true,
            "hash_updated": hash_updated,
            "scan_queued": false,
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inotify_path_validation() {
        assert!(valid_inotify_path("/movies/The.Movie.2020.mkv"));
        assert!(valid_inotify_path("/"));
        assert!(!valid_inotify_path("movies/The.Movie.2020.mkv"));
        assert!(!valid_inotify_path(""));
        assert!(!valid_inotify_path("C:\\movies\\a.mkv"));
        assert!(!valid_inotify_path("smb://192.168.1.10/movies/a.mkv"));
    }

    #[test]
    fn blake3_hash_validation() {
        let valid = "4674a9721c1c1e57e8ac4a8a4c10f7cc439a8b11ef4aa469a28e709772b6b62e";
        assert_eq!(valid.len(), 64);
        assert!(valid_blake3_hash(valid));
        assert!(!valid_blake3_hash(&valid[..63]));
        assert!(!valid_blake3_hash(&format!("{valid}0")));
        // Uppercase is rejected: the blake3 tooling in this stack emits
        // lowercase hex, so a case difference means a different producer.
        assert!(!valid_blake3_hash(&valid.to_uppercase()));
        // A non-hex character at the last position.
        assert!(!valid_blake3_hash(&format!("{}g", &valid[..63])));
        assert!(!valid_blake3_hash(""));
    }
}
