use crate::AppState;
use crate::axum_custom_filters::filters;
use crate::mk_lib_database;
use crate::user_metadata::bp_meta_movie::{
    FilterOption, FilterQuery, Genre, MovieCastMember, MovieCrewMember, build_filter_query_suffix,
    build_movie_pagination, movie_credits, normalize_starts_with, normalize_status_filter,
    normalize_string_filter,
};
use crate::user_preferences;
use askama::Template;
use axum::extract::Query;
use axum::extract::State;
use axum::{
    extract::Path,
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use mk_lib_common::mk_lib_common_enum_media_type::DLMediaType;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::postgres::PgPool;
use sqlx::types::chrono::DateTime;
use sqlx::types::chrono::Utc;

#[derive(Template)]
#[template(path = "bss_error/bss_error_401.html")]
struct TemplateError401Context {
    signed_in: bool,
}

/// One movie with local media (a representative media file per title),
/// joined with the movie metadata so the media movie list can display the
/// same data as the metadata movie list.
/// One movie row on the media movie list page (provided by the database
/// library).
type MediaMovieListRow =
    mk_lib_database::database_media::mk_lib_database_media_movie::DBMediaMovieFilterRow;

/// One card on the media movie list page.
#[derive(Debug, Deserialize, Serialize)]
struct TemplateMediaMovieList {
    template_media_guid: uuid::Uuid,
    template_metadata_guid: uuid::Uuid,
    template_metadata_name: String,
    template_metadata_date: String,
    template_metadata_poster: String,
    template_metadata_runtime: i32,
    template_metadata_rating: String,
    template_metadata_star_rating: f32,
    template_metadata_tagline: Option<String>,
    template_metadata_photo_updated: DateTime<Utc>,
    template_metadata_genre: Vec<Genre>,
    template_metadata_user_watched: serde_json::Value,
}

#[derive(Template)]
#[template(path = "bss_user/media/bss_user_media_movie.html")]
struct TemplateMediaMovieContext<'a> {
    template_data: &'a Vec<TemplateMediaMovieList>,
    template_data_exists: &'a bool,
    pagination_bar: &'a String,
    #[allow(dead_code)]
    page: &'a usize,
    page_title: Option<String>,
    pub current: Option<String>,
    pub genre_filter: Option<String>,
    pub genre_filter_query: Option<String>,
    pub primary_language_filter: Option<String>,
    pub status_filter: Option<String>,
    pub status_options: &'a Vec<FilterOption>,
    pub primary_language_options: &'a Vec<FilterOption>,
    pub genre_options: &'a Vec<FilterOption>,
    #[allow(dead_code)]
    pub filter_query_suffix: String,
    pub base_path: String,
    is_admin: bool,
}

/// Count movies that have local media using the metadata movie list
/// filters. `starts_with` is "", "#", or a single character prefix; empty
/// genre, language, and status values disable the respective filter.
async fn media_movie_filter_count(
    sqlx_pool: &PgPool,
    user_id: i64,
    starts_with: &str,
    genre_name: &str,
    primary_language: &str,
    status_filter: &str,
) -> Result<i64, sqlx::Error> {
    mk_lib_database::database_media::mk_lib_database_media_movie::
        mk_lib_database_media_movie_filter_count(
            sqlx_pool,
            DLMediaType::MOVIE,
            user_id,
            starts_with,
            genre_name,
            primary_language,
            status_filter,
        )
        .await
}

/// Read movies that have local media (one representative media file per
/// title) using the metadata movie list filters.
#[allow(clippy::too_many_arguments)]
async fn media_movie_filter_read(
    sqlx_pool: &PgPool,
    user_id: i64,
    starts_with: &str,
    genre_name: &str,
    primary_language: &str,
    status_filter: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<MediaMovieListRow>, sqlx::Error> {
    mk_lib_database::database_media::mk_lib_database_media_movie::
        mk_lib_database_media_movie_filter_read(
            sqlx_pool,
            DLMediaType::MOVIE,
            user_id,
            starts_with,
            genre_name,
            primary_language,
            status_filter,
            offset,
            limit,
        )
        .await
}

pub async fn user_media_movie(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(page): Path<i64>,
    Query(params): Query<FilterQuery>,
) -> impl IntoResponse {
    let starts_with = normalize_starts_with(params.starts_with.as_deref());
    let genre = normalize_string_filter(params.genre.as_deref());
    let primary_language = normalize_string_filter(params.primary_language.as_deref())
        .map(|value| value.to_lowercase());
    let status_filter = normalize_status_filter(params.status.as_deref());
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
        let pagination_count =
            user_preferences::load_user_pagination_count(&state.sqlx_pool_ro, current_user.id)
                .await
                .unwrap_or(user_preferences::DEFAULT_PAGINATION_COUNT);
        let number_format_language = user_preferences::load_user_number_format_language(
            &state.sqlx_pool_ro,
            current_user.id,
        )
        .await
        .unwrap_or_else(|_| user_preferences::DEFAULT_NUMBER_FORMAT_LANGUAGE.to_string());
        let db_offset: i64 = (page.max(1) * pagination_count) - pagination_count;
        let total_items: i64 = match media_movie_filter_count(
            &state.sqlx_pool_ro,
            current_user.id,
            starts_with.as_deref().unwrap_or_default(),
            genre.as_deref().unwrap_or_default(),
            primary_language.as_deref().unwrap_or_default(),
            status_filter.as_deref().unwrap_or_default(),
        )
        .await
        {
            Ok(total) => total,
            Err(error) => {
                tracing::error!(%error, "media movie filter count query failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")).into_response(),
                );
            }
        };
        let pagination_html = match build_movie_pagination(
            "/user/media/movie",
            total_items,
            page,
            pagination_count,
            starts_with.as_deref(),
            genre.as_deref(),
            primary_language.as_deref(),
            status_filter.as_deref(),
            &number_format_language,
        ) {
            Ok(html) => html,
            Err(error) => {
                tracing::error!(%error, "media movie pagination build failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")).into_response(),
                );
            }
        };
        // The rw pool on purpose: the language list reads a materialized
        // view the function rebuilds when its refresh stamp ages (version
        // 98), and the rebuild writes.
        let primary_language_options: Vec<FilterOption> =
            mk_lib_database::database_media::mk_lib_database_media_movie::
                mk_lib_database_media_movie_languages(&state.sqlx_pool_rw, DLMediaType::MOVIE)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|row| FilterOption {
                    label: row.language_label,
                    query_value: row.primary_language,
                })
                .collect();
        // The rw pool on purpose: the genre list reads a materialized view
        // the function rebuilds when its refresh stamp ages (version 96),
        // and the rebuild writes.
        let genre_options: Vec<FilterOption> =
            mk_lib_database::database_media::mk_lib_database_media_movie::
                mk_lib_database_media_movie_genres(&state.sqlx_pool_rw, DLMediaType::MOVIE)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|value| FilterOption {
                    label: value.clone(),
                    query_value: value,
                })
                .collect();
        let status_options = vec![
            FilterOption {
                label: "Favorite".to_string(),
                query_value: "favorite".to_string(),
            },
            FilterOption {
                label: "Watched".to_string(),
                query_value: "watched".to_string(),
            },
            FilterOption {
                label: "Unwatched".to_string(),
                query_value: "unwatched".to_string(),
            },
            FilterOption {
                label: "Good".to_string(),
                query_value: "good".to_string(),
            },
            FilterOption {
                label: "Bad".to_string(),
                query_value: "bad".to_string(),
            },
            FilterOption {
                label: "Trash".to_string(),
                query_value: "trash".to_string(),
            },
        ];
        let filter_query_suffix = build_filter_query_suffix(
            starts_with.as_deref(),
            genre.as_deref(),
            primary_language.as_deref(),
            status_filter.as_deref(),
        );
        let movie_list = match media_movie_filter_read(
            &state.sqlx_pool_ro,
            current_user.id,
            starts_with.as_deref().unwrap_or_default(),
            genre.as_deref().unwrap_or_default(),
            primary_language.as_deref().unwrap_or_default(),
            status_filter.as_deref().unwrap_or_default(),
            db_offset,
            pagination_count,
        )
        .await
        {
            Ok(list) => list,
            Err(error) => {
                tracing::error!(%error, "media movie filter read query failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")).into_response(),
                );
            }
        };
        let mut template_data_vec: Vec<TemplateMediaMovieList> = Vec::new();
        for row_data in movie_list.iter() {
            let watched_status = row_data.mm_status_user_json.clone().unwrap_or_else(|| {
                json!({
                    "bad": false,
                    "good": false,
                    "trash": false,
                    "watched": false,
                    "favorite": false
                })
            });
            let mut mm_poster: String = "/static/image/Movie-icon.png".to_string();
            if !row_data.mm_poster.is_empty() {
                mm_poster = row_data.mm_poster.clone();
            }
            let genres: Vec<Genre> = row_data
                .mm_genre
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|g| {
                    g.get("name").and_then(|n| n.as_str()).map(|name| Genre {
                        name: name.to_string(),
                        query_value: urlencoding::encode(name).into_owned(),
                    })
                })
                .collect();
            template_data_vec.push(TemplateMediaMovieList {
                template_media_guid: row_data.mm_media_guid,
                template_metadata_guid: row_data.mm_metadata_movie_guid,
                template_metadata_name: row_data.mm_metadata_movie_name.clone(),
                template_metadata_date: row_data.mm_date.clone(),
                template_metadata_poster: mm_poster,
                template_metadata_runtime: row_data.mm_metadata_runtime,
                template_metadata_rating: "pg13".to_string(),
                template_metadata_star_rating: row_data.mm_metadata_vote_average.unwrap_or(0.0)
                    as f32,
                template_metadata_tagline: row_data.mm_metadata_tagline.clone(),
                template_metadata_photo_updated: row_data.photo_updated,
                template_metadata_genre: genres,
                template_metadata_user_watched: watched_status,
            });
        }
        let mut template_data_exists = false;
        if !template_data_vec.is_empty() {
            template_data_exists = true;
        }
        let page_usize = page as usize;
        let template = TemplateMediaMovieContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data: &template_data_vec,
            template_data_exists: &template_data_exists,
            pagination_bar: &pagination_html,
            #[allow(dead_code)]
            page: &page_usize,
            page_title: Some("MediaKraken Movies".to_string()),
            current: starts_with.clone(),
            genre_filter: genre.clone(),
            genre_filter_query: genre
                .as_ref()
                .map(|value| urlencoding::encode(value).into_owned()),
            primary_language_filter: primary_language.clone(),
            status_filter: status_filter.clone(),
            status_options: &status_options,
            primary_language_options: &primary_language_options,
            genre_options: &genre_options,
            filter_query_suffix,
            base_path: "/user/media/movie".to_string(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

/// One selectable audio or subtitle stream in a media file's ffprobe
/// document, with the label shown in the Media Version(s) dropdowns.
#[derive(Debug)]
struct TemplateMediaStream {
    label: String,
}

/// One media file (version) of a movie with ffprobe-derived display values.
#[derive(Debug)]
struct TemplateMediaFileList {
    mm_media_guid: uuid::Uuid,
    file_name: String,
    resolution: String,
    runtime: String,
    audio_streams: Vec<TemplateMediaStream>,
    subtitle_streams: Vec<TemplateMediaStream>,
}

#[derive(Template)]
#[template(path = "bss_user/media/bss_user_media_movie_detail.html")]
struct TemplateMediaMovieDetailContext<'a> {
    template_data_json: &'a serde_json::Value,
    template_metadata_guid: uuid::Uuid,
    #[allow(dead_code)]
    template_metadata_name_alt: Option<String>,
    template_metadata_poster: String,
    template_metadata_backdrop: String,
    #[allow(dead_code)]
    template_metadata_rating: String,
    #[allow(dead_code)]
    template_metadata_star_rating: f32,
    #[allow(dead_code)]
    template_metadata_availability: String,
    template_metadata_tagline: Option<String>,
    template_metadata_photo_updated: DateTime<Utc>,
    template_metadata_genre: Vec<Genre>,
    template_metadata_cast: Vec<MovieCastMember>,
    template_metadata_crew: Vec<MovieCrewMember>,
    template_metadata_user_watched: serde_json::Value,
    #[allow(dead_code)]
    template_metadata_user_rating: serde_json::Value,
    #[allow(dead_code)]
    template_metadata_user_request: serde_json::Value,
    #[allow(dead_code)]
    template_metadata_user_queue: serde_json::Value,
    template_media_files: Vec<TemplateMediaFileList>,
    template_chromecast_devices:
        Vec<mk_lib_database::mk_lib_database_hardware_device::DBChromecastDevice>,
    page_title: Option<String>,
    is_admin: bool,
}

/// Width x height of the first video stream in an ffprobe document, or "NA".
fn parse_ffprobe_resolution(ffprobe: &serde_json::Value) -> String {
    let Some(streams) = ffprobe.get("streams").and_then(serde_json::Value::as_array) else {
        return "NA".to_string();
    };
    for stream in streams {
        if stream.get("codec_type").and_then(serde_json::Value::as_str) == Some("video")
            && let (Some(width), Some(height)) = (
                stream.get("width").and_then(serde_json::Value::as_u64),
                stream.get("height").and_then(serde_json::Value::as_u64),
            )
        {
            return format!("{width}x{height}");
        }
    }
    "NA".to_string()
}

/// format.duration (seconds) formatted as HH:MM:SS, or "NA".
fn parse_ffprobe_runtime(ffprobe: &serde_json::Value) -> String {
    let duration = ffprobe
        .get("format")
        .and_then(|format_info| format_info.get("duration"))
        .and_then(serde_json::Value::as_str)
        .and_then(|raw| raw.parse::<f64>().ok());
    match duration {
        Some(duration) if duration.is_finite() && duration >= 0.0 => {
            let total_seconds = duration as i64;
            let hours = total_seconds / 3600;
            let minutes = (total_seconds % 3600) / 60;
            let seconds = total_seconds % 60;
            format!("{hours:02}H:{minutes:02}M:{seconds:02}S")
        }
        _ => "NA".to_string(),
    }
}

/// The stream's `tags.language` / `tags.title`, trimmed and `None` when
/// absent or empty.
fn stream_tags(stream: &serde_json::Value) -> (Option<String>, Option<String>) {
    let tags = stream.get("tags");
    let pick = |key: &str| {
        tags.and_then(|tags| tags.get(key))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    (pick("language"), pick("title"))
}

/// Joins the present parts into a dropdown label, "Unknown" when none is.
fn stream_label(parts: &[Option<String>]) -> String {
    let label = parts
        .iter()
        .filter_map(Option::as_deref)
        .collect::<Vec<_>>()
        .join(" - ");
    if label.is_empty() {
        "Unknown".to_string()
    } else {
        label
    }
}

/// Maps an ffprobe ISO language tag (e.g. "eng") to its display name using
/// the `mm_languages` table, falling back to the raw tag.
fn display_language(
    code: Option<String>,
    language_names: &std::collections::HashMap<String, String>,
) -> Option<String> {
    let code = code?;
    let lowered = code.to_lowercase();
    Some(language_names.get(&lowered).cloned().unwrap_or(code))
}

/// The audio streams of an ffprobe document as dropdown labels, in stream
/// order: language, then the stream title (or codec name when it has no
/// title, which is what distinguishes two same-language tracks).
fn parse_ffprobe_audio_streams(
    ffprobe: &serde_json::Value,
    language_names: &std::collections::HashMap<String, String>,
) -> Vec<TemplateMediaStream> {
    let Some(streams) = ffprobe.get("streams").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut audio_streams = Vec::new();
    for stream in streams {
        if stream.get("codec_type").and_then(serde_json::Value::as_str) != Some("audio") {
            continue;
        }
        let (language, title) = stream_tags(stream);
        let codec = stream
            .get("codec_long_name")
            .and_then(serde_json::Value::as_str)
            .filter(|value| *value != "unknown")
            .or_else(|| stream.get("codec_name").and_then(serde_json::Value::as_str))
            .map(str::to_string);
        let language = display_language(language, language_names);
        audio_streams.push(TemplateMediaStream {
            label: stream_label(&[language, title.or(codec)]),
        });
    }
    audio_streams
}

/// The subtitle streams of an ffprobe document as dropdown labels, in
/// stream order: language, then the stream title when present.
fn parse_ffprobe_subtitle_streams(
    ffprobe: &serde_json::Value,
    language_names: &std::collections::HashMap<String, String>,
) -> Vec<TemplateMediaStream> {
    let Some(streams) = ffprobe.get("streams").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut subtitle_streams = Vec::new();
    for stream in streams {
        if stream.get("codec_type").and_then(serde_json::Value::as_str) != Some("subtitle") {
            continue;
        }
        let (language, title) = stream_tags(stream);
        let language = display_language(language, language_names);
        subtitle_streams.push(TemplateMediaStream {
            label: stream_label(&[language, title]),
        });
    }
    subtitle_streams
}

pub async fn user_media_movie_detail(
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
        let template = TemplateError401Context {
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::UNAUTHORIZED, Html(reply_html).into_response())
    } else {
        // the detail guid is a media guid (mm_media_guid); resolve the movie
        // metadata it belongs to
        let metadata_guid =
            match mk_lib_database::database_media::mk_lib_database_media_movie::
                mk_lib_database_media_metadata_guid_by_media_guid(&state.sqlx_pool_ro, guid)
                    .await
            {
                Ok(Some(metadata_guid)) => metadata_guid,
                Ok(None) => {
                    return (
                        StatusCode::NOT_FOUND,
                        Html(String::from("Not found")).into_response(),
                    );
                }
                Err(error) => {
                    tracing::error!(%error, guid = ?guid, "media movie metadata guid lookup failed");
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Html(String::from("Internal server error")).into_response(),
                    );
                }
            };
        let movie_metadata = match mk_lib_database::database_metadata::mk_lib_database_metadata_movie::mk_lib_database_metadata_movie_detail_by_guid(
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
                    Html(String::from("Not found")).into_response(),
                );
            }
            Err(error) => {
                tracing::error!(%error, metadata_guid = ?metadata_guid, "media movie detail query failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")).into_response(),
                );
            }
        };

        let watched_status = movie_metadata
            .mm_status_user_json
            .clone()
            .unwrap_or_else(|| {
                json!({
                    "bad": false,
                    "good": false,
                    "trash": false,
                    "watched": false,
                    "favorite": false
                })
            });
        let request_status: serde_json::Value = json!(false);
        let rating_status: serde_json::Value = json!(null);
        let queue_status: serde_json::Value = json!(false);

        let mut mm_poster: String = "/static/image/Movie-icon.png".to_string();
        if !movie_metadata.mm_poster.is_empty() {
            mm_poster = movie_metadata.mm_poster.clone();
        }

        // Backdrop follows the poster convention: the icon sentinel means
        // "no backdrop" so the template can branch on it.
        let mut mm_backdrop: String = "/static/image/Movie-icon.png".to_string();
        if let Some(backdrop) = movie_metadata.mm_backrop.as_deref()
            && !backdrop.is_empty()
        {
            mm_backdrop = backdrop.to_string();
        }

        let genres: Vec<Genre> = movie_metadata
            .mm_genre
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| {
                g.get("name").and_then(|n| n.as_str()).map(|name| Genre {
                    name: name.to_string(),
                    query_value: urlencoding::encode(name).into_owned(),
                })
            })
            .collect();

        let (cast_members, crew_members) =
            movie_credits(&state.sqlx_pool_ro, &movie_metadata.mm_metadata_movie_json).await;

        // every media file (version) of this movie
        let file_rows =
            match mk_lib_database::database_media::mk_lib_database_media_movie::
                mk_lib_database_media_movie_file_rows(&state.sqlx_pool_ro, metadata_guid)
                    .await
            {
                Ok(rows) => rows,
                Err(error) => {
                    tracing::error!(
                        %error,
                        metadata_guid = ?metadata_guid,
                        "media movie file rows query failed"
                    );
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Html(String::from("Internal server error")).into_response(),
                    );
                }
            };
        // ISO language code -> display name for the stream dropdown labels;
        // a failed lookup just falls back to the raw ffprobe tags.
        let language_names: std::collections::HashMap<String, String> =
            mk_lib_database::mk_lib_database_language::mk_lib_database_language_read(
                &state.sqlx_pool_ro,
            )
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|row| (row.code.to_lowercase(), row.language))
            .collect();
        let mut template_media_files: Vec<TemplateMediaFileList> = Vec::new();
        for file_row in file_rows {
            let file_name = file_row
                .mm_media_path
                .rsplit('/')
                .next()
                .unwrap_or(&file_row.mm_media_path)
                .to_string();
            let (resolution, runtime, audio_streams, subtitle_streams) =
                match &file_row.mm_media_ffprobe_json {
                    Some(ffprobe) => (
                        parse_ffprobe_resolution(ffprobe),
                        parse_ffprobe_runtime(ffprobe),
                        parse_ffprobe_audio_streams(ffprobe, &language_names),
                        parse_ffprobe_subtitle_streams(ffprobe, &language_names),
                    ),
                    // not all files have ffprobe data
                    None => ("NA".to_string(), "NA".to_string(), Vec::new(), Vec::new()),
                };
            template_media_files.push(TemplateMediaFileList {
                mm_media_guid: file_row.mm_media_guid,
                file_name,
                resolution,
                runtime,
                audio_streams,
                subtitle_streams,
            });
        }

        // Saved Chromecast targets for the Cast button; an empty list hides
        // the button. A failed read degrades to "no devices" rather than
        // breaking the page.
        let chromecast_devices = mk_lib_database::mk_lib_database_hardware_device::
            mk_lib_database_hardware_device_chromecast_list(&state.sqlx_pool_ro)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "saved chromecast read failed");
                Vec::new()
            });

        let template = TemplateMediaMovieDetailContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data_json: &movie_metadata.mm_metadata_movie_json,
            template_metadata_guid: movie_metadata.mm_metadata_movie_guid,
            template_metadata_name_alt: movie_metadata.mm_metadata_movie_name_alt.clone(),
            template_metadata_poster: mm_poster,
            template_metadata_backdrop: mm_backdrop,
            template_metadata_rating: "pg13".to_string(),
            template_metadata_star_rating: movie_metadata.mm_metadata_vote_average.unwrap_or(0.0)
                as f32,
            template_metadata_availability: "available".to_string(),
            template_metadata_tagline: movie_metadata.mm_metadata_tagline.clone(),
            template_metadata_photo_updated: movie_metadata.photo_updated,
            template_metadata_genre: genres,
            template_metadata_cast: cast_members,
            template_metadata_crew: crew_members,
            template_metadata_user_watched: watched_status,
            template_metadata_user_rating: rating_status,
            template_metadata_user_request: request_status,
            template_metadata_user_queue: queue_status,
            template_media_files,
            template_chromecast_devices: chromecast_devices,
            page_title: Some("MediaKraken Movie Detail".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

pub async fn user_media_movie_status(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    axum::Json(payload): axum::Json<mk_lib_database::mk_lib_database::MediaStatusUpdatePayload>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    // POST route: the auth check has to allow POST or every save answers
    // 401 (it validated against GET).
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        StatusCode::UNAUTHORIZED.into_response()
    } else {
        // No unwrap: a failed status write answers 500 instead of
        // panicking the handler task under the browser's save fetch.
        match mk_lib_database::database_metadata::mk_lib_database_metadata_movie::
            mk_lib_database_metadata_movie_status(&state.sqlx_pool_rw, payload, current_user.id)
            .await
        {
            Ok(()) => StatusCode::OK.into_response(),
            Err(error) => {
                tracing::error!(%error, "user_media_movie_status: status update failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unable to save the status right now.",
                )
                    .into_response()
            }
        }
    }
}

/// Body of the Cast button request: which media file to cast, and which
/// saved Chromecast (its IP; mktranscode dials the device directly over
/// Castv2) to play it on.
#[derive(Deserialize)]
pub struct MediaMovieCastPayload {
    pub media_guid: uuid::Uuid,
    pub device: String,
}

/// The externally reachable base URL of this request: the scheme the
/// ingress forwarded plus the Host header the browser used. The cast
/// device fetches the playlist the same way the browser reaches the web
/// app, so the URL must be one it can resolve and route to.
fn request_base_url(headers: &axum::http::HeaderMap) -> Option<String> {
    let host = headers.get(axum::http::header::HOST)?.to_str().ok()?;
    let scheme = match headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
    {
        Some(forwarded)
            if forwarded
                .split(',')
                .next()
                .is_some_and(|first| first.trim() == "https") =>
        {
            "https"
        }
        _ => "http",
    };
    Some(format!("{scheme}://{host}"))
}

/// Queues the HLS cast for mktranscode: an `FFMPEG/HlsStart` message
/// (starting or reusing the transcode session for the media) followed by
/// an `FFMPEG/Cast` Play message carrying the token-signed master-
/// playlist URL — the same signed-URL flow the cookie-less Roku players
/// use, because the Chromecast receiver also fetches with a plain GET.
/// The media path is resolved from the database so the client never
/// supplies a path.
pub async fn user_media_movie_cast(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    axum::Json(payload): axum::Json<MediaMovieCastPayload>,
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
            axum::Json(json!({"error": "Not authorized"})),
        )
            .into_response();
    }
    // mktranscode rejects flag-like device names; fail early with a clear
    // message instead of a queue round trip.
    if payload.device.is_empty() || payload.device.starts_with('-') {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": "Invalid cast device"})),
        )
            .into_response();
    }
    // Same share-headered path the browser playback flow publishes — the
    // raw mm_media_path is share-relative and ffmpeg can't open it.
    let (media_path, _probe) = match crate::user_playback::bp_video::resolve_media_path(
        &state,
        payload.media_guid,
    )
    .await
    {
        Ok(resolved) => resolved,
        Err(response) => return response.into_response(),
    };
    let (rabbit_connection, rabbit_channel) =
        match mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_connect("mkwebapp").await {
            Ok(connection) => connection,
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "Transcoder unavailable"})),
                )
                    .into_response();
            }
        };
    // The playlist URL the device loads. The base is the configured cast
    // URL when set (Chromecasts resolve hostnames through public DNS, which
    // does not know the LAN-only name), else the one the browser used. The
    // token is bound to this exact (media, selection) so the segment handler
    // accepts the receiver's cookie-less GETs.
    let base_url = match state.cast_base_url.as_deref() {
        Some(configured) => configured.to_string(),
        None => match request_base_url(&headers) {
            Some(url) => url,
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    axum::Json(json!({"error": "Missing Host header"})),
                )
                    .into_response();
            }
        },
    };
    let Some(token_key) = state.hls_token_key.as_ref() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({"error": "HLS cast playback requires MKWEBAPP_SIGNING_KEY"})),
        )
            .into_response();
    };
    // Default track selection — the cast UI has no track pickers; the label
    // names the session directory mktranscode creates for an HlsStart
    // without track keys.
    let selection = crate::user_playback::bp_video::hls_selection_label(None, None);
    let expiry = chrono::Utc::now().timestamp() + state.hls_token_ttl_secs;
    let token =
        crate::user_playback::hls_token::sign(token_key, payload.media_guid, &selection, expiry);
    let playlist_url = format!(
        "{base_url}/user/playback/hls/{media_guid}/{selection}/master.m3u8?token={token}",
        media_guid = payload.media_guid,
    );

    // Two messages, one queue: mktranscode processes them in order, so the
    // session is on disk (its HlsStart handling awaits the master playlist)
    // before the device is told to load the URL.
    let hls_start_message = json!({
        "Type": "FFMPEG",
        "Subtype": "HlsStart",
        "Media UUID": payload.media_guid,
        "Media Path": media_path,
    });
    let cast_message = json!({
        "Type": "FFMPEG",
        "Subtype": "Cast",
        "Device": payload.device,
        "Command": "Play",
        "Data": {"URL": playlist_url},
    });
    // Collapse each publish result before the next await: the error type is
    // not Send and must not live across it.
    let hls_start_queued = matches!(
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_publish_with_retry(
            &rabbit_connection,
            "mktranscode",
            hls_start_message.to_string(),
        )
        .await,
        Ok(())
    );
    let cast_queued = hls_start_queued
        && matches!(
            mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_publish_with_retry(
                &rabbit_connection,
                "mktranscode",
                cast_message.to_string(),
            )
            .await,
            Ok(())
        );
    let _ =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_close(rabbit_channel, rabbit_connection).await;
    if !cast_queued {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({"error": "Unable to queue the cast"})),
        )
            .into_response();
    }
    (StatusCode::OK, axum::Json(json!({"ok": true}))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn language_map() -> HashMap<String, String> {
        HashMap::from([
            ("eng".to_string(), "English".to_string()),
            ("spa".to_string(), "Spanish".to_string()),
        ])
    }

    #[test]
    fn audio_streams_by_language_title_and_codec() {
        let ffprobe = json!({
            "streams": [
                { "codec_type": "video", "codec_name": "h264" },
                { "codec_type": "audio", "codec_name": "ac3",
                  "codec_long_name": "ATSC A/52 (AC-3)",
                  "tags": { "language": "eng", "title": "5.1 Surround" } },
                { "codec_type": "audio", "codec_name": "dts",
                  "codec_long_name": "unknown",
                  "tags": { "language": "spa" } },
                { "codec_type": "audio", "codec_name": "ac3",
                  "codec_long_name": "ATSC A/52 (AC-3)" },
                { "codec_type": "audio" },
            ],
        });
        let streams = parse_ffprobe_audio_streams(&ffprobe, &language_map());
        assert_eq!(
            streams.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(),
            [
                "English - 5.1 Surround",
                "Spanish - dts",
                "ATSC A/52 (AC-3)",
                "Unknown"
            ]
        );
    }

    #[test]
    fn audio_streams_unknown_language_falls_back_to_raw_code() {
        let ffprobe = json!({
            "streams": [
                { "codec_type": "audio", "tags": { "language": "jpn" } },
            ],
        });
        let streams = parse_ffprobe_audio_streams(&ffprobe, &language_map());
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].label, "jpn");
    }

    #[test]
    fn subtitle_streams_by_language_and_title() {
        let ffprobe = json!({
            "streams": [
                { "codec_type": "video", "codec_name": "h264" },
                { "codec_type": "audio", "codec_name": "ac3" },
                { "codec_type": "subtitle", "codec_name": "subrip",
                  "tags": { "language": "eng" } },
                { "codec_type": "subtitle", "codec_name": "mov_text",
                  "tags": { "language": "spa", "title": "Forced" } },
                { "codec_type": "subtitle", "codec_name": "ass" },
                { "codec_type": "data" },
            ],
        });
        let streams = parse_ffprobe_subtitle_streams(&ffprobe, &language_map());
        assert_eq!(
            streams.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(),
            ["English", "Spanish - Forced", "Unknown"]
        );
    }

    #[test]
    fn stream_lists_empty_without_streams() {
        let empty = json!({});
        assert!(parse_ffprobe_audio_streams(&empty, &language_map()).is_empty());
        assert!(parse_ffprobe_subtitle_streams(&empty, &language_map()).is_empty());
        let no_streams = json!({ "streams": null });
        assert!(parse_ffprobe_audio_streams(&no_streams, &language_map()).is_empty());
        assert!(parse_ffprobe_subtitle_streams(&no_streams, &language_map()).is_empty());
    }

    #[test]
    fn stream_label_joins_present_parts() {
        assert_eq!(
            stream_label(&[Some("English".to_string()), Some("AC-3".to_string())]),
            "English - AC-3"
        );
        assert_eq!(stream_label(&[None, None]), "Unknown");
    }

    #[test]
    fn request_base_url_uses_forwarded_scheme_and_host() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            "mk.mediakraken.media".parse().unwrap(),
        );
        headers.insert("x-forwarded-proto", "https".parse().unwrap());
        assert_eq!(
            request_base_url(&headers).as_deref(),
            Some("https://mk.mediakraken.media")
        );
    }

    #[test]
    fn request_base_url_defaults_to_http_without_forwarding() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            "mk.mediakraken.local".parse().unwrap(),
        );
        assert_eq!(
            request_base_url(&headers).as_deref(),
            Some("http://mk.mediakraken.local")
        );
    }

    #[test]
    fn request_base_url_requires_host() {
        let headers = axum::http::HeaderMap::new();
        assert_eq!(request_base_url(&headers), None);
    }
}

/*
   """
   Display move detail page
   """
   db_connection = await request.app.db_pool.acquire()
   if request.method == 'POST':
       if request.form['playback'] == 'Web Viewer':
           common_network_pika.com_net_pika_send(
               {'Type': 'Playback', 'Subtype': 'Play', 'Device': 'Web',
                'User': user.id,
                'Data': await
                request.app.db_functions.db_read_media(guid, db_connection=db_connection)[
                    'mm_media_path']},
               rabbit_host_name='mkstack-rabbitmq',
               exchange_name='mkque_ex',
               route_key='mkque')
           return redirect(
               request.app.url_for('name_blueprint_user_playback_video.user_video_player_videojs',
                                   mtype='hls',
                                   guid=request.form['Video_Track'], chapter=1,
                                   audio=request.form['Video_Play_Audio_Track'],
                                   sub=request.form['Video_Play_Subtitles']))
       if request.form['status'] == 'Watched':
           await request.app.db_functions.db_meta_movie_status_update(guid, user.id, False,
                                                                      db_connection=db_connection)
           return redirect(
               request.app.url_for('name_blueprint_user_movie.url_bp_user_movie_detail',
                                   guid=guid))
       else if request.form['status'] == 'Unwatched':
           await request.app.db_functions.db_meta_movie_status_update(guid, user.id, True,
                                                                      db_connection=db_connection)
           return redirect(
               request.app.url_for('name_blueprint_user_movie.url_bp_user_movie_detail',
                                   guid=guid))
       else if request.form['status'] == 'Sync':
           return redirect(
               request.app.url_for('name_blueprint_user_sync.url_bp_user_sync_edit', guid=guid))
       else if request.form['status'] == 'Cast':
           // TODO submit cast comment via rabbitmq
           # grab the guid from the comboindex
           media_guid_index = request.form["Video_Track"]
           # call ffpmeg with the play_data
           audio_track_index = request.form["Video_Play_Audio_Track"]
           subtitle_track_index = request.form["Video_Play_Subtitles"]
           # launch ffmpeg to ffserver procecss
           // TODO fire up node cast container!
           proc_ffserver = subprocess.Popen(split('ffmpeg  -i \"',
                                                  await
                                                  request.app.db_functions.db_media_path_by_uuid(
                                                      media_guid_index,
                                                      db_connection=db_connection)[
                                                      0] + '\" http://localhost/stream.ffm'),
                                            stdout=subprocess.PIPE, shell=False)
           await mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(message_type='info',
                                                                            message_text={
                                                                                "FFServer PID": proc_ffserver.pid})
           return redirect(
               request.app.url_for('name_blueprint_user_movie.url_bp_user_movie_detail',
                                   guid=guid))
   else:
       metadata_data = await request.app.db_functions.db_meta_movie_by_media_uuid(guid,
                                                                                  db_connection=db_connection)
       # poster image
       try:
           # don't bother checking for NONE as that's valid
           data_poster_image = metadata_data['mm_metadata_localimage_json']['Poster']
       except:
           data_poster_image = None
       # background image
       try:
           # don't bother checking for NONE as that's valid
           data_background_image = metadata_data['mm_metadata_localimage_json']['Backdrop']
       except:
           data_background_image = None

       # build gen list
       genres_list = []
       for ndx in range(0, len(metadata_data['mm_metadata_json']['genres'])):
           genres_list.append(metadata_data['mm_metadata_json']['genres'][ndx]['name'])

       # not sure if the following with display anymore
       # # vote count format
       # data_vote_count = common_internationalization.com_inter_number_format(
       #     metadata_data['mm_metadata_json']['vote_count'])
       # # build production list
       # production_list = ''
       # for ndx in range(0,
       #                  len(metadata_data['mm_metadata_json']['production_companies'])):
       #     production_list \
       #         += (metadata_data['mm_metadata_json']['production_companies'][ndx]['name']
       #             + ', ')
       # # budget format
       # budget = common_internationalization.com_inter_number_format(
       #     metadata_data['mm_metadata_json']['budget'])
       # # revenue format
       # revenue = common_internationalization.com_inter_number_format(
       #     metadata_data['mm_metadata_json']['revenue'])
       # # grab reviews
       # review = []
       # review_json = await request.app.db_functions.db_review_list_by_tmdb_guid(json_metaid['themoviedb'], db_connection)
       # if review_json != None and len(review_json) > 0:
       #     review_json = review_json[0]
       #     for review_data in review_json[1]['themoviedb']['results']:
       #         review.append(
       #             (review_data['author'], review_data['url'], review_data['content']))
       # # set watched and sync
       # try:
       #     watched_status = json_media['UserStats'][user.id]['Watched']
       # except:
       #     watched_status = False
       # try:
       #     sync_status = json_media['Synced']
       # except:
       #     sync_status = False

       # check to see if there are other version(s) of this video file (dvd, hddvd, etc)
       ffprobe_data = {}
       // TODO  the following does alot of repeats sumhow.   due to dict it stomps over itself
       for video_version in await request.app.db_functions.db_media_ffprobe_all_guid(guid,
                                                                                     common_global.DLMediaType.Movie.value,
                                                                                     db_connection=db_connection):
           await mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(message_type='info',
                                                                            message_text={
                                                                                "vid_version": video_version})
           # not all files have ffprobe
           if video_version['mm_media_ffprobe_json'] == None:
               hours = 0
               minutes = 0
               seconds = 0
               data_resolution = "NA"
           else:
               # calculate a better runtime instead of just seconds
               try:
                   minutes, seconds = divmod(
                       float(video_version['mm_media_ffprobe_json']['format']['duration']), 60)
                   hours, minutes = divmod(minutes, 60)
               except:
                   hours = 0
                   minutes = 0
                   seconds = 0
               // TODO will need to be able to loop through streams...for those with multiple videos in container
               try:
                   data_resolution = str(
                       video_version['mm_media_ffprobe_json']['streams'][0]['width']) + 'x' \
                                     + str(
                       video_version['mm_media_ffprobe_json']['streams'][0]['height'])
               except:
                   data_resolution = 'NA'
           # audio and sub streams
           audio_streams = []
           subtitle_streams = []
           if video_version['mm_media_ffprobe_json'] != None:
               for stream_info in video_version['mm_media_ffprobe_json']['streams']:
                   if stream_info['codec_type'] == 'audio':
                       try:
                           stream_language = common_internationalization.com_inter_country_name(
                               stream_info['tags']['language'])  # eng, spa and so on
                       except KeyError:
                           stream_language = 'NA'
                       try:
                           stream_title = stream_info['tags']['title']  # Surround 5.1 and so on
                       except KeyError:
                           stream_title = 'NA'
                       if 'codec_long_name' in stream_info and stream_info[
                           'codec_long_name'] != 'unknown':
                           stream_codec = stream_info['codec_long_name']
                       else:
                           try:
                               stream_codec = stream_info['codec_name']
                           except KeyError:
                               stream_codec = 'NA'
                       audio_streams.append((stream_codec, stream_language, stream_title))
                   else if stream_info['codec_type'] == 'subtitle':
                       try:
                           subtitle_streams.append(
                               common_internationalization.com_inter_country_name(
                                   stream_info['tags']['language']))
                       except KeyError:
                           subtitle_streams.append('Unknown')
           ffprobe_data[video_version['mm_media_guid']] = (data_resolution,
                                                           "%02dH:%02dM:%02dS" % (
                                                               hours, minutes, seconds),
                                                           audio_streams,
                                                           subtitle_streams)
       # do chapter stuff here so I can sort
       data_json_media_chapters = []
       # try:
       #     for chap_data in natsort.natsorted(json_media['ChapterImages']):
       #         data_json_media_chapters.append((chap_data,
       #                                          json_media['ChapterImages'][chap_data]))
       # except:
       #     pass

       # find all devices to playback media on
       playback_devices = []
       for device_item in await request.app.db_functions.db_device_list(
               db_connection=db_connection):
           if device_item['mm_device_type'] == 'Chromecast':
               playback_devices.append(device_item['mm_device_json']['Name'])
           else if device_item['mm_device_type'] == 'Roku':
               playback_devices.append(device_item)

       await request.app.db_pool.release(db_connection)
       return {
           'json_metadata': metadata_data,
           'data_genres': genres_list,
           'data_poster_image': data_poster_image,
           'data_background_image': data_background_image,
           'data_json_media_chapters': data_json_media_chapters,
           'data_ffprobe_data': ffprobe_data,
           'data_playback_device': playback_devices,
           # data_watched_status=watched_status,
           # data_sync_status=sync_status
       }

*/
