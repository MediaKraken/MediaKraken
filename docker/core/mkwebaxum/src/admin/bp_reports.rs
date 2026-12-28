use std::borrow::Cow;

use crate::AppState;
use crate::admin::bp_library::media_class_description;
use crate::axum_custom_filters::filters;
use crate::mk_lib_database;
use crate::user_preferences;
use askama::Template;
use axum::extract::State;
use axum::{
    extract::{Form, Path},
    http::{Method, StatusCode},
    response::{Html, IntoResponse, Redirect},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use serde::Deserialize;
use sqlx::postgres::PgPool;

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_report_known_media.html")]
struct TemplateReportKnownMediaContext<'a> {
    template_data: &'a Vec<mk_lib_database::mk_lib_database_report::DBReportKnownMediaList>,
    #[allow(dead_code)]
    template_data_exists: &'a bool,
    pagination_bar: &'a String,
    page: &'a usize,
    page_title: Option<String>,
    signed_in: bool,
}

impl TemplateReportKnownMediaContext<'_> {
    /// Display name for a media class enum value (see the shared
    /// `media_class_description` free function).
    fn media_class_description(&self, value: &i16) -> Cow<'static, str> {
        media_class_description(*value)
    }
}

pub async fn admin_report_known_media(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(page): Path<i64>,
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
        let reply_html = template.render().unwrap();
        (StatusCode::FORBIDDEN, Html(reply_html).into_response())
    } else {
        let pagination_count =
            user_preferences::load_user_pagination_count(&state.sqlx_pool_ro, current_user.id)
                .await
                .unwrap_or(user_preferences::DEFAULT_PAGINATION_COUNT);
        let db_offset: i64 = (page.max(1) * pagination_count) - pagination_count;
        let total_pages: i64 =
            mk_lib_database::mk_lib_database_report::mk_lib_database_report_known_media_count(
                &state.sqlx_pool_ro,
            )
            .await
            .unwrap();
        let pagination_html = user_preferences::paginate_for_user(
            &state.sqlx_pool_ro,
            current_user.id,
            total_pages,
            page,
            "/admin/report_known_media".to_string(),
            None,
            pagination_count,
        )
        .await
        .unwrap();
        let report_list =
            mk_lib_database::mk_lib_database_report::mk_lib_database_report_known_media_read(
                &state.sqlx_pool_ro,
                db_offset,
                pagination_count,
            )
            .await
            .unwrap();
        let mut report_data: bool = false;
        if !report_list.is_empty() {
            report_data = true;
        }
        let page_usize = page as usize;
        let template = TemplateReportKnownMediaContext {
            template_data: &report_list,
            template_data_exists: &report_data,
            pagination_bar: &pagination_html,
            page: &page_usize,
            page_title: Some("MediaKraken Admin Report - Known Media".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

/// Number of lookup hits offered per unmatched file. The report pages one
/// file at a time (see [`REPORT_PAGE_SIZE`]), so a single page has room
/// for a much larger candidate set than the grid layouts use.
const MATCH_HIT_LIMIT: i64 = 25;

/// Items per page for the unmatched media report: one file at a time, so
/// each page is dedicated to a single file's match candidates instead of
/// the user's grid pagination count.
const REPORT_PAGE_SIZE: i64 = 1;

/// One local movie metadata record offered as a match for an unmatched
/// file (the "match" button links the media row to its guid).
struct UnmatchedMediaMatchHit {
    metadata_guid: uuid::Uuid,
    name: String,
    /// TMDB `release_date` (e.g. `"2010-07-16"`), empty when unknown; the
    /// template renders it through the `year_suffix` filter.
    release_date: String,
    similarity: String,
    /// Stored local-image poster path (served under `/metadata`); empty
    /// when the record has no poster.
    poster: String,
}

/// One row of the unmatched media report: the file path plus the fields
/// `parse_torrent_title` extracted from it, so an admin can see what the
/// parser identifies for each file, together with the local movie lookup
/// hits offered for it.
struct UnmatchedMediaParsedRow {
    mm_media_guid: uuid::Uuid,
    mm_media_path: String,
    parse_title: String,
    parse_year: String,
    parse_season: String,
    parse_episode: String,
    parse_resolution: String,
    /// 1-based position in the full (unpaginated) report.
    row_number: i64,
    match_hits: Vec<UnmatchedMediaMatchHit>,
    /// Why no hits are offered ("No local movie matches.", ...); empty
    /// when hits render instead.
    match_note: String,
}

/// Best-effort reference year for the lookup's ±10-year window: the
/// parsed year is either a single year ("2010") or a range such as
/// "2010-2012"; use the first four-digit run, if any.
fn lookup_reference_year(parse_year: &str) -> Option<i32> {
    parse_year
        .split(|c: char| !c.is_ascii_digit())
        .find(|run| run.len() == 4)
        .and_then(|run| run.parse::<i32>().ok())
}

/// Top [`MATCH_HIT_LIMIT`] local movie metadata rows for `title`, best
/// trigram similarity first, capped for the report. The comparison runs
/// on the version 99 normalized-title columns (`mm_title_normalize`
/// folds case, a leading "the", accents, quotes, hyphens and "&"/"and"
/// away), so "The Matrix" ranks the stored "Matrix" at 100% and
/// punctuation noise no longer buries real matches; both `name` and
/// `original_title` are searched, like the metadata lookup. When `year`
/// is known, candidates whose release year is more than 10 years away are
/// dropped; records without a usable release date are kept (the year is
/// best-effort evidence, not proof of a mismatch).
async fn local_movie_lookup(
    sqlx_pool: &PgPool,
    title: &str,
    year: Option<i32>,
) -> Result<Vec<UnmatchedMediaMatchHit>, sqlx::Error> {
    let rows: Vec<(uuid::Uuid, String, Option<String>, f64, String)> = sqlx::query_as(
        r#"select mm_metadata_movie_guid,
                  mm_metadata_movie_name,
                  mm_metadata_movie_json->>'release_date' as release_date,
                  greatest(similarity(mm_metadata_movie_name_normalized_gen, mediakraken.mm_title_normalize($1)),
                           similarity(mm_metadata_movie_original_title_normalized_gen, mediakraken.mm_title_normalize($1)))::float8 as sml,
                  coalesce(mm_metadata_movie_localimage_json->>'Poster', '') as poster
             from mm_metadata_movie
            where (mm_metadata_movie_name_normalized_gen % mediakraken.mm_title_normalize($1)
                or mm_metadata_movie_original_title_normalized_gen % mediakraken.mm_title_normalize($1))
              and ($2::int is null
                   or substring(mm_metadata_movie_json->>'release_date' from '^[0-9]{4}') is null
                   or abs(substring(mm_metadata_movie_json->>'release_date' from '^[0-9]{4}')::int - $2::int) <= 10)
            order by sml desc, lower(mm_metadata_movie_name)
            limit $3"#,
    )
    .bind(title)
    .bind(year)
    .bind(MATCH_HIT_LIMIT)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(metadata_guid, name, release_date, sml, poster)| UnmatchedMediaMatchHit {
                metadata_guid,
                name,
                release_date: release_date.unwrap_or_default(),
                similarity: format!("{:.0}%", sml * 100.0),
                poster,
            },
        )
        .collect())
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_report_unmatched_media.html")]
struct TemplateReportUnmatchedMediaContext<'a> {
    template_data: &'a Vec<UnmatchedMediaParsedRow>,
    #[allow(dead_code)]
    template_data_exists: &'a bool,
    pagination_bar: &'a String,
    page: &'a usize,
    page_title: Option<String>,
    signed_in: bool,
}

pub async fn admin_report_unmatched_media(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(page): Path<i64>,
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
        let reply_html = template.render().unwrap();
        (StatusCode::FORBIDDEN, Html(reply_html).into_response())
    } else {
        // One file per page regardless of the user's grid pagination
        // preference: this report is about giving each file the full
        // match-candidate set, not about grid density.
        let pagination_count = REPORT_PAGE_SIZE;
        let db_offset: i64 = (page.max(1) * pagination_count) - pagination_count;
        let total_pages: i64 =
            mk_lib_database::database_media::mk_lib_database_media::mk_lib_database_media_unmatched_count(
                &state.sqlx_pool_ro,
            )
            .await
            .unwrap();
        let pagination_html = user_preferences::paginate_for_user(
            &state.sqlx_pool_ro,
            current_user.id,
            total_pages,
            page,
            "/admin/report_unmatched_media".to_string(),
            None,
            pagination_count,
        )
        .await
        .unwrap();
        let report_list =
            mk_lib_database::database_media::mk_lib_database_media::mk_lib_database_media_unmatched_read(
                &state.sqlx_pool_ro,
                db_offset,
                pagination_count,
            )
            .await
            .unwrap();
        let mut parsed_report: Vec<UnmatchedMediaParsedRow> = report_list
            .into_iter()
            .enumerate()
            .map(|(index, entry)| {
                // The parser works on file names (see metadata_guessit);
                // feed it the path's last component so directory names do
                // not leak into the parsed fields.
                let file_name = std::path::Path::new(&entry.mm_media_path)
                    .file_name()
                    .and_then(std::ffi::OsStr::to_str)
                    .unwrap_or(&entry.mm_media_path);
                let parsed = parse_torrent_title::parse(file_name);
                UnmatchedMediaParsedRow {
                    mm_media_guid: entry.mm_media_guid,
                    mm_media_path: entry.mm_media_path,
                    parse_title: parsed.title().to_string(),
                    // `year` is either a single year (Int) or a range such as
                    // "2010-2012" (Str), so render both forms as text.
                    parse_year: parsed.year().map_or(String::new(), |value| match value {
                        parse_torrent_title::Value::Int(year) => year.to_string(),
                        parse_torrent_title::Value::Str(text) => text.clone(),
                        _ => String::new(),
                    }),
                    parse_season: parsed
                        .season()
                        .map_or(String::new(), |value| value.to_string()),
                    parse_episode: parsed
                        .episode()
                        .map_or(String::new(), |value| value.to_string()),
                    parse_resolution: parsed.resolution().unwrap_or_default().to_string(),
                    row_number: db_offset + index as i64 + 1,
                    match_hits: Vec::new(),
                    match_note: String::new(),
                }
            })
            .collect();
        // Attempt a local movie lookup for every row (normalized-title
        // trigram similarity search against mm_metadata_movie, up to
        // MATCH_HIT_LIMIT hits each, narrowed to a ±10-year release
        // window when the file name carries a year). Rows run in
        // parallel; each one degrades to a note instead of failing the
        // whole page.
        let lookups = futures::future::join_all(parsed_report.iter().map(|row| async {
            let title = row.parse_title.trim();
            if title.is_empty() {
                return Ok(Vec::new());
            }
            let year = lookup_reference_year(&row.parse_year);
            local_movie_lookup(&state.sqlx_pool_ro, title, year).await
        }))
        .await;
        for (row, lookup) in parsed_report.iter_mut().zip(lookups) {
            match lookup {
                Ok(hits) => {
                    if hits.is_empty() {
                        row.match_note = if row.parse_title.trim().is_empty() {
                            "No parsed title to search.".to_string()
                        } else {
                            "No local movie matches.".to_string()
                        };
                    }
                    row.match_hits = hits;
                }
                Err(error) => {
                    tracing::error!(
                        ?error,
                        path = %row.mm_media_path,
                        "unmatched media movie lookup failed"
                    );
                    row.match_note = "Local movie lookup failed.".to_string();
                }
            }
        }
        let mut report_data: bool = false;
        if !parsed_report.is_empty() {
            report_data = true;
        }
        let page_usize = page as usize;
        let template = TemplateReportUnmatchedMediaContext {
            template_data: &parsed_report,
            template_data_exists: &report_data,
            pagination_bar: &pagination_html,
            page: &page_usize,
            page_title: Some("MediaKraken Admin Report - Unmatched Media".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

#[derive(Deserialize)]
pub struct UnmatchedMediaMatchForm {
    pub media_guid: uuid::Uuid,
    pub metadata_guid: uuid::Uuid,
    /// Report page to return to after the match.
    pub page: i64,
}

/// Admin action: point an unmatched media file at the selected local
/// movie metadata record. The metadata guid is verified against
/// `mm_metadata_movie` (never trust the client guid); the link itself is
/// the single media update used by the metadata pipeline (the nil download
/// guid means there is no queue row to clean up). Redirects back to the
/// report page, where the matched file drops off the list.
pub async fn admin_report_unmatched_media_match(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Form(input_data): Form<UnmatchedMediaMatchForm>,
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
    // Never trust the client guid: only titles that exist in the metadata
    // catalog can be matched (same pattern as the movie request endpoint).
    let metadata_exists: (bool,) = match sqlx::query_as(
        r#"select exists(select 1 from mm_metadata_movie where mm_metadata_movie_guid = $1)"#,
    )
    .bind(input_data.metadata_guid)
    .fetch_one(&state.sqlx_pool_ro)
    .await
    {
        Ok(row) => row,
        Err(error) => {
            tracing::error!(
                ?error,
                %input_data.metadata_guid,
                "unmatched media match: metadata existence check failed"
            );
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Unable to verify the movie right now.",
            )
                .into_response();
        }
    };
    if !metadata_exists.0 {
        return (StatusCode::NOT_FOUND, "Movie not found.").into_response();
    }
    match mk_lib_database::database_media::mk_lib_database_media::mk_lib_database_media_update_metadata_guid(
        &state.sqlx_pool_rw,
        input_data.media_guid,
        input_data.metadata_guid,
        &uuid::Uuid::nil(),
    )
    .await
    {
        Ok(()) => {
            tracing::info!(
                media_guid = %input_data.media_guid,
                metadata_guid = %input_data.metadata_guid,
                "admin matched unmatched media to movie metadata"
            );
            // `Redirect::to` takes a `&str` (it copies into an owned
            // String), so point it at the temporary path below.
            Redirect::to(&format!(
                "/admin/report_unmatched_media/{}",
                input_data.page.max(1)
            ))
            .into_response()
        }
        Err(error) => {
            tracing::error!(
                ?error,
                %input_data.media_guid,
                "unmatched media match failed"
            );
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Unable to save the match right now.",
            )
                .into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct UnmatchedMediaMatchIdForm {
    pub media_guid: uuid::Uuid,
    /// Local metadata GUID (uuid) or TMDB id (integer): the handler
    /// resolves whichever form is entered to a local metadata record.
    pub metadata_id: String,
    /// Report page to return to after the match.
    pub page: i64,
}

/// Admin action: match an unmatched file to a metadata record identified
/// by a manually entered id — either the local metadata GUID itself, or a
/// TMDB id resolved through `mm_metadata_movie_media_id`. Same verification
/// and linking steps as [`admin_report_unmatched_media_match`].
pub async fn admin_report_unmatched_media_match_id(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Form(input_data): Form<UnmatchedMediaMatchIdForm>,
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
    let metadata_id = input_data.metadata_id.trim();
    // Resolve the entered id: a uuid is the local metadata guid itself;
    // an integer is a TMDB id, resolved to the local record carrying it.
    // Anything else (or a TMDB id with no local record) is an error.
    let metadata_guid = if let Ok(guid) = uuid::Uuid::parse_str(metadata_id) {
        Some(guid)
    } else if let Ok(tmdb_id) = metadata_id.parse::<i32>() {
        match mk_lib_database::database_metadata::mk_lib_database_metadata_movie::mk_lib_database_metadata_movie_guid_by_tmdb(
            &state.sqlx_pool_ro,
            tmdb_id,
        )
        .await
        {
            Ok(guid) => guid,
            Err(error) => {
                tracing::error!(?error, tmdb_id, "unmatched media match_id: TMDB lookup failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unable to look up the metadata id right now.",
                )
                    .into_response();
            }
        }
    } else {
        None
    };
    let Some(metadata_guid) = metadata_guid else {
        return (
            StatusCode::BAD_REQUEST,
            "Enter a metadata GUID or a TMDB id.",
        )
            .into_response();
    };
    // Never trust the client guid: only titles that exist in the metadata
    // catalog can be matched (same pattern as the movie request endpoint).
    let metadata_exists: (bool,) = match sqlx::query_as(
        r#"select exists(select 1 from mm_metadata_movie where mm_metadata_movie_guid = $1)"#,
    )
    .bind(metadata_guid)
    .fetch_one(&state.sqlx_pool_ro)
    .await
    {
        Ok(row) => row,
        Err(error) => {
            tracing::error!(
                ?error,
                %metadata_guid,
                "unmatched media match_id: existence check failed"
            );
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Unable to verify the movie right now.",
            )
                .into_response();
        }
    };
    if !metadata_exists.0 {
        return (StatusCode::NOT_FOUND, "Movie not found.").into_response();
    }
    match mk_lib_database::database_media::mk_lib_database_media::mk_lib_database_media_update_metadata_guid(
        &state.sqlx_pool_rw,
        input_data.media_guid,
        metadata_guid,
        &uuid::Uuid::nil(),
    )
    .await
    {
        Ok(()) => {
            tracing::info!(
                media_guid = %input_data.media_guid,
                %metadata_guid,
                "admin matched unmatched media by metadata id"
            );
            // `Redirect::to` takes a `&str` (it copies into an owned
            // String), so point it at the temporary path below.
            Redirect::to(&format!(
                "/admin/report_unmatched_media/{}",
                input_data.page.max(1)
            ))
            .into_response()
        }
        Err(error) => {
            tracing::error!(
                ?error,
                %input_data.media_guid,
                "unmatched media match_id failed"
            );
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Unable to save the match right now.",
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::lookup_reference_year;

    #[test]
    fn single_year_is_used_directly() {
        assert_eq!(lookup_reference_year("2010"), Some(2010));
    }

    #[test]
    fn year_range_uses_its_first_year() {
        assert_eq!(lookup_reference_year("2010-2012"), Some(2010));
        assert_eq!(lookup_reference_year("1999 / 2001"), Some(1999));
    }

    #[test]
    fn missing_or_malformed_years_disable_the_window() {
        // No year at all: the lookup runs unfiltered.
        assert_eq!(lookup_reference_year(""), None);
        assert_eq!(lookup_reference_year("unknown"), None);
        // Digit runs that are not a four-digit year do not count.
        assert_eq!(lookup_reference_year("210"), None);
        assert_eq!(lookup_reference_year("20101"), None);
    }
}
