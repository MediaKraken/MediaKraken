use crate::AppState;
use crate::mk_lib_database;
use askama::Template;
use axum::{
    extract::{Path, State},
    http::{Method, StatusCode},
    response::{Html, IntoResponse, Redirect},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use mk_lib_common::mk_lib_common_enum_media_type::DLMediaType;
use sqlx::postgres::PgPool;
use sqlx::types::chrono::{DateTime, Utc};

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
}

/// One row of the admin summary: every request for a single
/// (type, metadata) title, most-requested titles first.
struct MediaRequestRow {
    movie_name: Option<String>,
    type_metadata_guid: uuid::Uuid,
    /// Raw `mm_media_type_enum` value; the template needs it for the
    /// per-row delete form's path.
    media_type_enum: i32,
    /// Metadata detail page for the requested title, when the app has one
    /// for that type (see `metadata_detail_url`); `None` keeps the plain
    /// guid display.
    metadata_url: Option<String>,
    type_label: &'static str,
    request_count: i64,
    requested_by: String,
    first_requested: DateTime<Utc>,
    last_requested: DateTime<Utc>,
}

/// Metadata detail URL for a requested title, or `None` when the app has
/// no detail page mapping for that type. The request feature only creates
/// MOVIE requests today (`user_metadata_movie_request`), so only that
/// type maps; other types fall back to the plain guid display rather
/// than guessing at a page that may not fit the subtype.
fn metadata_detail_url(media_type_enum: i32, guid: uuid::Uuid) -> Option<String> {
    match media_type_enum as i16 {
        DLMediaType::MOVIE => Some(format!("/user/metadata/movie_detail/{guid}")),
        _ => None,
    }
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_media_requests.html")]
struct TemplateMediaRequestsContext<'a> {
    template_data: &'a Vec<MediaRequestRow>,
    template_data_exists: &'a bool,
    page_title: Option<String>,
    signed_in: bool,
}

/// Human label for an `mm_media_type_enum` value (DLMediaType). Only the
/// top-level types are named; subtype values (game ISO/ROM/…, adult
/// image/scene) and anything unknown fall back to "Other".
fn media_type_label(media_type_enum: i32) -> &'static str {
    match media_type_enum as i16 {
        DLMediaType::MOVIE => "Movie",
        DLMediaType::TV => "TV",
        DLMediaType::PERSON => "Person",
        DLMediaType::SPORTS => "Sports",
        DLMediaType::GAME => "Game",
        DLMediaType::PUBLICATION => "Publication",
        DLMediaType::PICTURE => "Picture",
        DLMediaType::ANIME => "Anime",
        DLMediaType::MUSIC => "Music",
        DLMediaType::ADULT => "Adult",
        DLMediaType::COLLECTION => "Collection",
        _ => "Other",
    }
}

/// Admin page: every media request grouped by title, most-requested
/// first, with the requesting users and the first/last request times.
pub async fn admin_media_requests(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::GET],
        false,
    )
    .requires(Rights::any([Rights::permission("Admin::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        let template = TemplateError403Context {
            is_admin: true,
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = match template.render() {
            Ok(html) => html,
            Err(_) => return StatusCode::FORBIDDEN.into_response(),
        };
        return (StatusCode::FORBIDDEN, Html(reply_html).into_response()).into_response();
    }

    let summaries =
        match mk_lib_database::mk_lib_database_media_user_request::mk_lib_database_media_user_request_read_all(
            &state.sqlx_pool_ro,
        )
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::error!(?error, "media request summary read failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unable to load media requests.",
                )
                    .into_response();
            }
        };

    let rows: Vec<MediaRequestRow> = summaries
        .into_iter()
        .map(|summary| MediaRequestRow {
            movie_name: summary.mm_metadata_movie_name,
            type_metadata_guid: summary.mm_media_type_metadata,
            media_type_enum: summary.mm_media_type_enum,
            metadata_url: metadata_detail_url(
                summary.mm_media_type_enum,
                summary.mm_media_type_metadata,
            ),
            type_label: media_type_label(summary.mm_media_type_enum),
            request_count: summary.mm_media_requests_count,
            requested_by: summary.mm_media_requests_users,
            first_requested: summary.mm_media_requests_first,
            last_requested: summary.mm_media_requests_last,
        })
        .collect();
    let template_data_exists = !rows.is_empty();

    let template = TemplateMediaRequestsContext {
        template_data: &rows,
        template_data_exists: &template_data_exists,
        page_title: Some("MediaKraken Admin Media Requests".to_string()),
        signed_in: current_user.is_authenticated(),
    };
    match template.render() {
        Ok(reply_html) => (StatusCode::OK, Html(reply_html).into_response()).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to render the media requests page.",
        )
            .into_response(),
    }
}

/// Admin action: remove every request for one title — the (type,
/// metadata) pair a summary row represents. The user-side counterpart
/// only lets a user withdraw their own request; this clears the title
/// for everyone, e.g. once the media has been acquired. Redirects back
/// to the summary page.
pub async fn admin_media_request_delete(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path((media_type_enum, media_type_metadata)): Path<(i32, uuid::Uuid)>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("Admin::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        return Redirect::to("/error/403?admin=true").into_response();
    }

    match mk_lib_database::mk_lib_database_media_user_request::mk_lib_database_media_user_request_delete_title(
        &state.sqlx_pool_rw,
        media_type_enum,
        media_type_metadata,
    )
    .await
    {
        Ok(deleted) => {
            tracing::info!(
                media_type_enum,
                %media_type_metadata,
                deleted,
                "admin deleted media requests for title"
            );
            Redirect::to("/admin/media_requests").into_response()
        }
        Err(error) => {
            tracing::error!(
                ?error,
                media_type_enum,
                %media_type_metadata,
                "admin media request delete failed"
            );
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Unable to remove the media requests right now.",
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{media_type_label, metadata_detail_url};

    #[test]
    fn labels_known_types_and_falls_back() {
        assert_eq!(media_type_label(1), "Movie");
        assert_eq!(media_type_label(9), "Music");
        // Subtype values and unknown numbers fall back.
        assert_eq!(media_type_label(504), "Other");
        assert_eq!(media_type_label(-1), "Other");
    }

    #[test]
    fn only_movies_get_a_metadata_link() {
        // Same construction as hls_token's tests: the uuid crate is used
        // without the `macros` feature, so no uuid! macro here.
        let guid = uuid::Uuid::from_u128(0x1111_1111_1111_1111_1111_1111_1111_1111);
        // DLMediaType::MOVIE == 1 links to the movie detail page.
        assert_eq!(
            metadata_detail_url(1, guid).as_deref(),
            Some("/user/metadata/movie_detail/11111111-1111-1111-1111-111111111111")
        );
        // Other types (and subtypes) have no mapping yet.
        assert_eq!(metadata_detail_url(2, guid), None);
        assert_eq!(metadata_detail_url(504, guid), None);
    }
}
