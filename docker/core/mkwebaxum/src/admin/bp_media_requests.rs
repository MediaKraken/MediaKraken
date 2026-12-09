use crate::AppState;
use crate::mk_lib_database;
use askama::Template;
use axum::{
    extract::State,
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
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
    type_label: &'static str,
    request_count: i64,
    requested_by: String,
    first_requested: DateTime<Utc>,
    last_requested: DateTime<Utc>,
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

#[cfg(test)]
mod tests {
    use super::media_type_label;

    #[test]
    fn labels_known_types_and_falls_back() {
        assert_eq!(media_type_label(1), "Movie");
        assert_eq!(media_type_label(9), "Music");
        // Subtype values and unknown numbers fall back.
        assert_eq!(media_type_label(504), "Other");
        assert_eq!(media_type_label(-1), "Other");
    }
}
