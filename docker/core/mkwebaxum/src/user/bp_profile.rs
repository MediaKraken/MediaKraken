use crate::AppState;
use crate::mk_lib_database;
use crate::user_preferences;
use askama::Template;
use axum::{
    extract::{Form, Multipart, Query, State},
    http::{Method, StatusCode},
    response::{Html, IntoResponse, Redirect},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use num_format::ToFormattedString;
use serde::Deserialize;
use serde_json::Value;
use sqlx::postgres::PgPool;

const DEFAULT_PROFILE_IMAGE_URL: &str = "/static/image/K3.png";
const PROFILE_IMAGE_DIR: &str = "static/image/user_profile";
/// Maximum profile picture size. The `/user/profile/photo` route raises its
/// body limit on top of this (the multipart body carries a little overhead
/// beyond the file itself); see `main.rs`.
pub const MAX_PROFILE_IMAGE_BYTES: usize = 10 * 1024 * 1024;

#[derive(Template)]
#[template(path = "bss_error/bss_error_401.html")]
struct TemplateError401Context {
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_user/bss_user_profile.html")]
struct UserProfileTemplate {
    page_title: Option<String>,
    username: String,
    profile_image_url: String,
    pagination_count: i64,
    /// Locale-formatted profile stats (owned media via UPC, watched,
    /// favorite, good, bad, and trash totals); see `load_profile_stats`.
    stats_owned_media: String,
    stats_watched: String,
    stats_favorite: String,
    stats_good: String,
    stats_bad: String,
    stats_trash: String,
    default_number_format_language: String,
    language_options: Vec<LanguageOption>,
    success_message: Option<String>,
    error_message: Option<String>,
    is_admin: bool,
}

struct LanguageOption {
    code: String,
    label: String,
}

#[derive(Deserialize, Default)]
pub struct UserProfileQuery {
    status: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
pub struct PaginationPreferenceForm {
    pagination_count: i64,
}

#[derive(Deserialize)]
pub struct NumberFormatLanguageForm {
    default_number_format_language: String,
}

pub async fn user_profile(
    State(state): State<AppState>,
    Query(query): Query<UserProfileQuery>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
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
        let template = TemplateError401Context {
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::UNAUTHORIZED, Html(reply_html).into_response())
    } else {
        let language_options: Vec<LanguageOption> =
            mk_lib_database::mk_lib_database_language::mk_lib_database_language_read(
                &state.sqlx_pool_ro,
            )
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|row| LanguageOption {
                code: row.code.to_lowercase(),
                label: row.language,
            })
            .collect();
        let default_number_format_language = user_preferences::load_user_number_format_language(
            &state.sqlx_pool_ro,
            current_user.id,
        )
        .await
        .unwrap_or_else(|_| user_preferences::DEFAULT_NUMBER_FORMAT_LANGUAGE.to_string());
        let number_format_locale =
            user_preferences::number_format_locale_for_language(&default_number_format_language);
        let (stats_owned_media, usage_stats) =
            load_profile_stats(&state.sqlx_pool_ro, current_user.id).await;
        let template = UserProfileTemplate {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            page_title: Some("MediaKraken User Profile".to_string()),
            username: current_user.username,
            profile_image_url: load_profile_image_url(&state.sqlx_pool_ro, current_user.id)
                .await
                .unwrap_or_else(|_| DEFAULT_PROFILE_IMAGE_URL.to_string()),
            pagination_count: user_preferences::load_user_pagination_count(
                &state.sqlx_pool_ro,
                current_user.id,
            )
            .await
            .unwrap_or(user_preferences::DEFAULT_PAGINATION_COUNT),
            stats_owned_media: stats_owned_media.to_formatted_string(&number_format_locale),
            stats_watched: usage_stats
                .watched_total
                .to_formatted_string(&number_format_locale),
            stats_favorite: usage_stats
                .favorite_total
                .to_formatted_string(&number_format_locale),
            stats_good: usage_stats
                .good_total
                .to_formatted_string(&number_format_locale),
            stats_bad: usage_stats
                .bad_total
                .to_formatted_string(&number_format_locale),
            stats_trash: usage_stats
                .trash_total
                .to_formatted_string(&number_format_locale),
            default_number_format_language,
            language_options,
            success_message: match query.status.as_deref() {
                Some("updated") => Some("Profile picture updated.".to_string()),
                Some("pagination-updated") => {
                    Some("Pagination preference updated for your account.".to_string())
                }
                Some("language-updated") => {
                    Some("Default number format language updated for your account.".to_string())
                }
                _ => None,
            },
            error_message: match query.error.as_deref() {
                Some("missing-file") => {
                    Some("Choose an image before submitting the form.".to_string())
                }
                Some("invalid-type") => {
                    Some("Profile pictures must be a PNG, JPEG, GIF, or WebP image.".to_string())
                }
                Some("too-large") => Some("Profile pictures must be 10 MB or smaller.".to_string()),
                Some("save-failed") => {
                    Some("MediaKraken could not save that profile picture right now.".to_string())
                }
                Some("invalid-pagination") => Some(format!(
                    "Pagination count must be between {} and {}.",
                    user_preferences::MIN_PAGINATION_COUNT,
                    user_preferences::MAX_PAGINATION_COUNT
                )),
                Some("invalid-language") => Some(
                    "Default language must be one of the configured language options.".to_string(),
                ),
                _ => None,
            },
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

pub async fn user_profile_photo_post(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    mut multipart: Multipart,
) -> Redirect {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        return Redirect::to("/error/401");
    }

    let mut image_bytes = None;
    let mut image_extension = None;

    loop {
        let next_field = match multipart.next_field().await {
            Ok(field) => field,
            Err(_) => return Redirect::to("/user/profile?error=save-failed"),
        };

        let Some(field) = next_field else {
            break;
        };

        if field.name() != Some("profile_image") {
            continue;
        }

        let Some(extension) = content_type_to_extension(field.content_type()) else {
            return Redirect::to("/user/profile?error=invalid-type");
        };

        let bytes = match field.bytes().await {
            Ok(bytes) => bytes,
            Err(_) => return Redirect::to("/user/profile?error=save-failed"),
        };

        if bytes.is_empty() {
            return Redirect::to("/user/profile?error=missing-file");
        }

        if bytes.len() > MAX_PROFILE_IMAGE_BYTES {
            return Redirect::to("/user/profile?error=too-large");
        }

        // Validate magic bytes to prevent forged MIME type uploads.
        if !validate_image_magic_bytes(&bytes, extension) {
            return Redirect::to("/user/profile?error=invalid-type");
        }

        image_bytes = Some(bytes);
        image_extension = Some(extension.to_string());
        break;
    }

    let Some(image_bytes) = image_bytes else {
        return Redirect::to("/user/profile?error=missing-file");
    };
    let Some(image_extension) = image_extension else {
        return Redirect::to("/user/profile?error=invalid-type");
    };

    let public_image_url = format!(
        "/static/image/user_profile/user-{}.{}",
        current_user.id, image_extension
    );

    if save_profile_image(current_user.id, &image_extension, &image_bytes)
        .await
        .is_err()
    {
        return Redirect::to("/user/profile?error=save-failed");
    }

    if upsert_profile_image_url(&state.sqlx_pool_rw, current_user.id, &public_image_url)
        .await
        .is_err()
    {
        return Redirect::to("/user/profile?error=save-failed");
    }

    Redirect::to("/user/profile?status=updated")
}

pub async fn user_profile_pagination_post(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Form(form): Form<PaginationPreferenceForm>,
) -> Redirect {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        return Redirect::to("/error/401");
    }

    if form.pagination_count < user_preferences::MIN_PAGINATION_COUNT
        || form.pagination_count > user_preferences::MAX_PAGINATION_COUNT
    {
        return Redirect::to("/user/profile?error=invalid-pagination");
    }

    if user_preferences::upsert_user_pagination_count(
        &state.sqlx_pool_rw,
        current_user.id,
        form.pagination_count,
    )
    .await
    .is_err()
    {
        return Redirect::to("/user/profile?error=save-failed");
    }

    Redirect::to("/user/profile?status=pagination-updated")
}

pub async fn user_profile_number_format_language_post(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Form(form): Form<NumberFormatLanguageForm>,
) -> Redirect {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        return Redirect::to("/error/401");
    }

    let valid_languages: Vec<String> =
        mk_lib_database::mk_lib_database_language::mk_lib_database_language_read(
            &state.sqlx_pool_ro,
        )
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|row| row.code.to_lowercase())
        .collect();
    let normalized_language = form.default_number_format_language.trim().to_lowercase();
    if !valid_languages.contains(&normalized_language) {
        return Redirect::to("/user/profile?error=invalid-language");
    }

    if user_preferences::upsert_user_number_format_language(
        &state.sqlx_pool_rw,
        current_user.id,
        &normalized_language,
    )
    .await
    .is_err()
    {
        return Redirect::to("/user/profile?error=save-failed");
    }

    Redirect::to("/user/profile?status=language-updated")
}

/// Profile stats: owned media count (UPC bar codes owned by the user,
/// `mm_bar_code_own`) plus the watched / favorite / good / bad / trash
/// totals across all metadata types (`mm_metadata_user_status`). Query
/// errors degrade to zeros so the rest of the profile page still renders.
async fn load_profile_stats(
    sqlx_pool: &PgPool,
    user_id: i64,
) -> (
    i64,
    mk_lib_database::mk_lib_database_usage::DBUsageUserStats,
) {
    let owned_media = mk_lib_database::database_media::mk_lib_database_media_ups::
        mk_lib_database_media_upc_owned_count(sqlx_pool, user_id)
        .await
        .unwrap_or(0);
    let usage_stats = mk_lib_database::mk_lib_database_usage::mk_lib_database_usage_user_stats(
        sqlx_pool, user_id,
    )
    .await
    .unwrap_or_default();
    (owned_media, usage_stats)
}

async fn load_profile_image_url(sqlx_pool: &PgPool, user_id: i64) -> Result<String, sqlx::Error> {
    let profile_name = profile_name_for_user(user_id);
    let row = mk_lib_database::mk_lib_database_user_profile::mk_lib_database_user_profile_json_key(
        sqlx_pool,
        &profile_name,
        "profile_image_url",
    )
    .await?;

    Ok(row
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_PROFILE_IMAGE_URL.to_string()))
}

async fn upsert_profile_image_url(
    sqlx_pool: &PgPool,
    user_id: i64,
    profile_image_url: &str,
) -> Result<(), sqlx::Error> {
    let profile_name = profile_name_for_user(user_id);
    mk_lib_database::mk_lib_database_user_profile::mk_lib_database_user_profile_upsert_json_key(
        sqlx_pool,
        &profile_name,
        "profile_image_url",
        Value::String(profile_image_url.to_string()),
    )
    .await
}

async fn save_profile_image(
    user_id: i64,
    image_extension: &str,
    image_bytes: &[u8],
) -> Result<(), std::io::Error> {
    tokio::fs::create_dir_all(PROFILE_IMAGE_DIR).await?;

    for extension in ["png", "jpg", "jpeg", "gif", "webp"] {
        let existing_path = format!("{}/user-{}.{}", PROFILE_IMAGE_DIR, user_id, extension);
        if extension != image_extension {
            match tokio::fs::remove_file(&existing_path).await {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }

    let disk_path = format!("{}/user-{}.{}", PROFILE_IMAGE_DIR, user_id, image_extension);
    tokio::fs::write(disk_path, image_bytes).await
}

fn content_type_to_extension(content_type: Option<&str>) -> Option<&'static str> {
    match content_type {
        Some("image/png") => Some("png"),
        Some("image/jpeg") | Some("image/jpg") => Some("jpg"),
        Some("image/gif") => Some("gif"),
        Some("image/webp") => Some("webp"),
        _ => None,
    }
}

/// Validate image magic bytes to prevent uploading files with forged MIME types.
/// Checks the first 12 bytes against known image signatures.
fn validate_image_magic_bytes(bytes: &[u8], expected_extension: &str) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    match expected_extension {
        "png" => bytes.starts_with(b"\x89PNG"),
        "jpg" | "jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
        "gif" => bytes.starts_with(b"GIF8"),
        "webp" => bytes.len() >= 12 && bytes[0..4] == *b"RIFF" && bytes[8..12] == *b"WEBP",
        _ => false,
    }
}

fn profile_name_for_user(user_id: i64) -> String {
    format!("axum_user_{}", user_id)
}
