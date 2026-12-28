use crate::AppState;
use crate::axum_custom_filters::filters;
use crate::user_preferences;
use askama::Template;
use axum::{
    extract::{Path, Query, State},
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, postgres::PgPool};
use std::collections::{HashMap, HashSet};

use crate::mk_lib_database;

#[derive(Template)]
#[template(path = "bss_error/bss_error_401.html")]
struct TemplateError401Context {
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_error/bss_error_500.html")]
struct TemplateError500Context {
    is_admin: bool,
    signed_in: bool,
}

#[derive(Debug, Deserialize, Serialize, FromRow)]
struct TemplateMetaPersonList {
    mm_metadata_person_guid: uuid::Uuid,
    mm_metadata_person_name: String,
    mm_metadata_person_image: String,
}

#[derive(Template)]
#[template(path = "bss_user/metadata/bss_user_metadata_person.html")]
struct TemplateMetaPersonContext<'a> {
    template_data: &'a Vec<TemplateMetaPersonList>,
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
    pub base_path: String,
    is_admin: bool,
}

#[derive(Debug, Deserialize)]
pub struct FilterQuery {
    pub starts_with: Option<String>,
}

fn normalize_starts_with(raw: Option<&str>) -> Option<String> {
    let value = raw.map(str::trim).filter(|value| !value.is_empty())?;
    let first_char = value.chars().next()?;

    if first_char == '#' {
        return Some("#".to_string());
    }
    if first_char.is_ascii_alphanumeric() {
        return Some(first_char.to_ascii_uppercase().to_string());
    }
    Some("#".to_string())
}

/// Lower-cased value of `starts_with`. `normalize_starts_with` guarantees it
/// is empty, `#`, or a single ASCII letter/digit, so this is exactly the
/// first-character filter value the queries compare against.
fn person_first_char(starts_with: &str) -> String {
    starts_with.to_ascii_lowercase()
}

fn extract_person_image_path(raw: Option<String>) -> String {
    let Some(raw_image) = raw else {
        return String::new();
    };

    let trimmed = raw_image.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let parsed_json = serde_json::from_str::<serde_json::Value>(trimmed);
    if let Ok(serde_json::Value::Object(image_map)) = parsed_json {
        if let Some(poster) = image_map.get("Poster").and_then(serde_json::Value::as_str) {
            return poster.to_string();
        }
        if let Some(backdrop) = image_map
            .get("Backdrop")
            .and_then(serde_json::Value::as_str)
        {
            return backdrop.to_string();
        }
    }

    raw_image
}

/// Count people matching the A-Z / digit / `#` filter.
///
/// The letter/digit branch is an equality on
/// `left(lower(coalesce(mm_metadata_person_name, '')), 1)`, which is indexed
/// by `mm_metadata_person_idx_name_first`; equality stays exact under any
/// database collation, unlike `upper(left(...))` (never indexable) or
/// lower-bound ranges (collation-dependent).
async fn metadata_person_count(pool: &PgPool, starts_with: &str) -> Result<i64, sqlx::Error> {
    let first_char = person_first_char(starts_with);
    mk_lib_database::database_metadata::mk_lib_database_metadata_person::
        mk_lib_database_metadata_person_filter_count(pool, starts_with, &first_char)
        .await
}

async fn metadata_person_read(
    pool: &PgPool,
    starts_with: &str,
    db_offset: i64,
    pagination_count: i64,
) -> Result<
    Vec<
        mk_lib_database::database_metadata::mk_lib_database_metadata_person::DBMetaPersonFilterList,
    >,
    sqlx::Error,
> {
    let first_char = person_first_char(starts_with);
    mk_lib_database::database_metadata::mk_lib_database_metadata_person::
        mk_lib_database_metadata_person_filter_read(pool, starts_with, &first_char, db_offset, pagination_count)
        .await
}

pub async fn user_metadata_person(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(page): Path<i64>,
    Query(params): Query<FilterQuery>,
) -> impl IntoResponse {
    let starts_with = normalize_starts_with(params.starts_with.as_deref());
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
        let db_offset: i64 = (page.max(1) * pagination_count) - pagination_count;
        let total_pages: i64 = match metadata_person_count(
            &state.sqlx_pool_ro,
            &starts_with.clone().unwrap_or_default(),
        )
        .await
        {
            Ok(total) => total,
            Err(error) => {
                tracing::error!(%error, "person filter count query failed");
                let template = TemplateError500Context {
                    is_admin: false,
                    signed_in: current_user.is_authenticated(),
                };
                let reply_html = template.render().unwrap_or_default();
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(reply_html).into_response(),
                );
            }
        };
        let pagination_html = user_preferences::paginate_for_user(
            &state.sqlx_pool_ro,
            current_user.id,
            total_pages,
            page,
            "/user/metadata/person".to_string(),
            starts_with.as_deref(),
            pagination_count,
        )
        .await
        .unwrap_or_default();
        let person_list: Vec<TemplateMetaPersonList> = match metadata_person_read(
            &state.sqlx_pool_ro,
            &starts_with.clone().unwrap_or_default(),
            db_offset,
            pagination_count,
        )
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::error!(%error, "person filter read query failed");
                let template = TemplateError500Context {
                    is_admin: false,
                    signed_in: current_user.is_authenticated(),
                };
                let reply_html = template.render().unwrap_or_default();
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(reply_html).into_response(),
                );
            }
        }
        .into_iter()
        .map(|row| TemplateMetaPersonList {
            mm_metadata_person_guid: row.mm_metadata_person_guid,
            mm_metadata_person_name: row.mm_metadata_person_name,
            mm_metadata_person_image: extract_person_image_path(row.mm_metadata_person_image),
        })
        .collect();
        let template_data_exists = !person_list.is_empty();
        let page_usize = page as usize;
        let template = TemplateMetaPersonContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data: &person_list,
            template_data_exists: &template_data_exists,
            pagination_bar: &pagination_html,
            #[allow(dead_code)]
            page: &page_usize,
            page_title: Some("MediaKraken Metadata Persons".to_string()),
            current: starts_with,
            genre_filter: None,
            genre_filter_query: None,
            primary_language_filter: None,
            status_filter: None,
            base_path: "/user/metadata/person".to_string(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

/// The two status endpoints the credit cards post to, by media type (the
/// same endpoints the search result cards use).
const MOVIE_STATUS_ENDPOINT: &str = "/user/user_metadata_movie_status";
const TV_STATUS_ENDPOINT: &str = "/user/user_metadata_tv_status";

/// One "As seen in" credit card: a local movie/TV metadata row the person
/// is credited on, paired with the role from their TMDB combined credits.
/// Credits without a local metadata row are skipped — the section renders
/// local metadata cards only.
///
/// `guid`/`status_endpoint`/`status` drive the card's
/// favorite/watched/good/bad/trash toggles: the flags are the current
/// user's for the card's title (the all-false document when there is no
/// status row yet) and the toggles post the whole document to the endpoint,
/// the same contract as the search result cards.
struct AsSeenCreditCard {
    detail_url: String,
    name: String,
    date: String,
    role: String,
    poster: Option<String>,
    guid: String,
    status_endpoint: &'static str,
    status: serde_json::Value,
}

/// The all-false status document used for cards whose title the user has
/// no status row for yet — the same shape the status endpoints store.
fn default_card_status_json() -> serde_json::Value {
    serde_json::json!({
        "favorite": false,
        "watched": false,
        "good": false,
        "bad": false,
        "trash": false,
    })
}

/// The current user's status flags for a batch of movie metadata guids, in
/// one set-based query against the unique (user, movie) index. Titles
/// without a status row are absent from the map (the caller seeds the
/// all-false document); a failed query degrades to an empty map so the
/// cards render with all-false toggles rather than failing the whole page.
async fn fetch_movie_status_map(
    pool: &PgPool,
    user_id: i64,
    guids: &[uuid::Uuid],
) -> HashMap<uuid::Uuid, serde_json::Value> {
    let mut status = HashMap::new();
    if guids.is_empty() {
        return status;
    }
    let rows: Result<Vec<(uuid::Uuid, Option<serde_json::Value>)>, sqlx::Error> = sqlx::query_as(
        r#"SELECT mm_status_type_movie, mm_status_user_json
             FROM mm_metadata_user_status
            WHERE mm_status_user_id = $1
              AND mm_status_type_movie = ANY($2)"#,
    )
    .bind(user_id)
    .bind(guids)
    .fetch_all(pool)
    .await;
    match rows {
        Ok(rows) => {
            for (guid, row_status) in rows {
                status.insert(guid, row_status.unwrap_or_else(default_card_status_json));
            }
        }
        Err(error) => {
            tracing::error!(
                ?error,
                "person credit movie status fetch failed; rendering cards without status"
            );
        }
    }
    status
}

/// TV-show twin of [`fetch_movie_status_map`], keyed by
/// `mm_status_type_tvshow` and served by the unique (user, tvshow) index.
async fn fetch_tv_status_map(
    pool: &PgPool,
    user_id: i64,
    guids: &[uuid::Uuid],
) -> HashMap<uuid::Uuid, serde_json::Value> {
    let mut status = HashMap::new();
    if guids.is_empty() {
        return status;
    }
    let rows: Result<Vec<(uuid::Uuid, Option<serde_json::Value>)>, sqlx::Error> = sqlx::query_as(
        r#"SELECT mm_status_type_tvshow, mm_status_user_json
             FROM mm_metadata_user_status
            WHERE mm_status_user_id = $1
              AND mm_status_type_tvshow = ANY($2)"#,
    )
    .bind(user_id)
    .bind(guids)
    .fetch_all(pool)
    .await;
    match rows {
        Ok(rows) => {
            for (guid, row_status) in rows {
                status.insert(guid, row_status.unwrap_or_else(default_card_status_json));
            }
        }
        Err(error) => {
            tracing::error!(
                ?error,
                "person credit tv status fetch failed; rendering cards without status"
            );
        }
    }
    status
}

/// Cast or crew entries from a TMDB person blob's `combined_credits` (the
/// person fetch appends it): (media_type, tmdb id, role, date). Entries
/// without a usable id or with an unexpected media_type are skipped.
fn collect_credit_entries(
    blob: &serde_json::Value,
    section: &str,
    role_key: &str,
) -> Vec<(String, i32, String, String)> {
    let mut entries: Vec<(String, i32, String, String)> = Vec::new();
    let Some(list) = blob
        .get("combined_credits")
        .and_then(|credits| credits.get(section))
        .and_then(|value| value.as_array())
    else {
        return entries;
    };
    for entry in list {
        let Some(media_type) = entry.get("media_type").and_then(|value| value.as_str()) else {
            continue;
        };
        if media_type != "movie" && media_type != "tv" {
            continue;
        }
        let Some(id) = entry
            .get("id")
            .and_then(|value| value.as_i64())
            .and_then(|id| i32::try_from(id).ok())
        else {
            continue;
        };
        let role = entry
            .get(role_key)
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        // TMDB dates differ per media type; accept either spelling.
        let date = ["release_date", "first_air_date"]
            .iter()
            .filter_map(|key| entry.get(*key).and_then(|value| value.as_str()))
            .find(|value| !value.is_empty())
            .unwrap_or_default()
            .to_string();
        entries.push((media_type.to_string(), id, role, date));
    }
    entries
}

/// Resolve a person's TMDB combined credits to local metadata cards, split
/// into movies and TV shows (the template renders movies first). One
/// batched query per table against the media_id btree indexes; entries are
/// deduped per (media_type, id) and sorted newest-first, then by name. The
/// cards additionally carry the current user's status flags (two batched
/// queries, movies and TV) for their favorite/watched/good/bad/trash
/// toggles.
async fn resolve_as_seen_credits(
    pool: &PgPool,
    blob: &serde_json::Value,
    user_id: i64,
) -> (Vec<AsSeenCreditCard>, Vec<AsSeenCreditCard>) {
    let cast_entries = collect_credit_entries(blob, "cast", "character");
    let crew_entries = collect_credit_entries(blob, "crew", "job");

    let mut movie_ids: Vec<i32> = Vec::new();
    let mut tv_ids: Vec<i32> = Vec::new();
    for (media_type, id, _, _) in cast_entries.iter().chain(crew_entries.iter()) {
        if *media_type == "movie" && !movie_ids.contains(id) {
            movie_ids.push(*id);
        } else if *media_type == "tv" && !tv_ids.contains(id) {
            tv_ids.push(*id);
        }
    }

    let mut local_movies: HashMap<i32, (uuid::Uuid, String, Option<String>)> = HashMap::new();
    if !movie_ids.is_empty() {
        match mk_lib_database::database_metadata::mk_lib_database_metadata_movie::
            mk_lib_database_metadata_movie_cards_by_tmdb_ids(pool, &movie_ids)
            .await
        {
            Ok(rows) => {
                for row in rows {
                    local_movies.insert(
                        row.mm_metadata_movie_media_id,
                        (
                            row.mm_metadata_movie_guid,
                            row.mm_metadata_movie_name,
                            row.poster,
                        ),
                    );
                }
            }
            Err(error) => {
                tracing::error!(%error, "person credit movie resolution failed");
            }
        }
    }
    let mut local_tv: HashMap<i32, (uuid::Uuid, String, Option<String>)> = HashMap::new();
    if !tv_ids.is_empty() {
        match mk_lib_database::database_metadata::mk_lib_database_metadata_tv::
            mk_lib_database_metadata_tv_cards_by_tmdb_ids(pool, &tv_ids)
            .await
        {
            Ok(rows) => {
                for row in rows {
                    local_tv.insert(
                        row.mm_metadata_media_tvshow_id,
                        (
                            row.mm_metadata_tvshow_guid,
                            row.mm_metadata_tvshow_name,
                            row.poster,
                        ),
                    );
                }
            }
            Err(error) => {
                tracing::error!(%error, "person credit tv resolution failed");
            }
        }
    }

    // The current user's status flags for every locally resolved title, in
    // two set-based queries; cards whose title has no status row yet get
    // the all-false document (same contract as the search result cards).
    let movie_guids: Vec<uuid::Uuid> = local_movies.values().map(|(guid, _, _)| *guid).collect();
    let tv_guids: Vec<uuid::Uuid> = local_tv.values().map(|(guid, _, _)| *guid).collect();
    let movie_status = fetch_movie_status_map(pool, user_id, &movie_guids).await;
    let tv_status = fetch_tv_status_map(pool, user_id, &tv_guids).await;

    let build = |entries: &[(String, i32, String, String)]| -> Vec<AsSeenCreditCard> {
        let mut seen: HashSet<(String, i32)> = HashSet::new();
        let mut cards: Vec<AsSeenCreditCard> = Vec::new();
        for (media_type, id, role, date) in entries {
            if !seen.insert((media_type.clone(), *id)) {
                continue;
            }
            let local = match media_type.as_str() {
                "movie" => local_movies.get(id),
                "tv" => local_tv.get(id),
                _ => None,
            };
            let Some((guid, name, poster)) = local else {
                continue;
            };
            let is_movie = media_type == "movie";
            let status = if is_movie {
                movie_status.get(guid).cloned()
            } else {
                tv_status.get(guid).cloned()
            }
            .unwrap_or_else(default_card_status_json);
            let detail_url = if is_movie {
                format!("/user/metadata/movie_detail/{guid}")
            } else {
                format!("/user/metadata/tv_detail/{guid}")
            };
            cards.push(AsSeenCreditCard {
                detail_url,
                name: name.clone(),
                date: date.clone(),
                role: role.clone(),
                poster: poster.clone(),
                guid: guid.to_string(),
                status_endpoint: if is_movie {
                    MOVIE_STATUS_ENDPOINT
                } else {
                    TV_STATUS_ENDPOINT
                },
                status,
            });
        }
        // Filmography order: newest first (empty dates last), then by name.
        cards.sort_by(|a, b| {
            b.date
                .cmp(&a.date)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        cards
    };

    // One card list per media type, movies first (the template renders the
    // movie section ahead of the TV one): cast and crew entries for the
    // same title merge into a single card — cast entries are chained first
    // and `build` dedupes per (media_type, id), so the character role wins
    // when a person has both a cast and a crew credit for a title.
    let mut movie_entries: Vec<(String, i32, String, String)> = Vec::new();
    let mut tv_entries: Vec<(String, i32, String, String)> = Vec::new();
    for entry in cast_entries.iter().chain(crew_entries.iter()) {
        // collect_credit_entries already filtered to "movie"/"tv".
        if entry.0 == "movie" {
            movie_entries.push(entry.clone());
        } else {
            tv_entries.push(entry.clone());
        }
    }

    (build(&movie_entries), build(&tv_entries))
}

#[derive(Template)]
#[template(path = "bss_user/metadata/bss_user_metadata_person_detail.html")]
struct TemplateMetaPersonDetailContext {
    template_data: serde_json::Value,
    as_seen_movies: Vec<AsSeenCreditCard>,
    as_seen_tv: Vec<AsSeenCreditCard>,
    page_title: Option<String>,
    is_admin: bool,
}

pub async fn user_metadata_person_detail(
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
        // `mm_metadata_person_image` is a text column (JSON when present),
        // so the `->>` jsonb operator cannot be used on it; parse in Rust
        // like the list handler does.
        let row = mk_lib_database::database_metadata::mk_lib_database_metadata_person::
            mk_lib_database_metadata_person_detail_by_guid(&state.sqlx_pool_ro, guid)
            .await;
        let (template_data, as_seen_movies, as_seen_tv) = match row {
            Ok(Some(row)) => {
                let photo_path = extract_person_image_path(row.mm_metadata_person_image);
                let template_data = crate::user::detail_map::person(
                    &row.mm_metadata_person_meta_json,
                    &row.person_name,
                    &photo_path,
                );
                let (as_seen_movies, as_seen_tv) = resolve_as_seen_credits(
                    &state.sqlx_pool_ro,
                    &row.mm_metadata_person_meta_json,
                    current_user.id,
                )
                .await;
                (template_data, as_seen_movies, as_seen_tv)
            }
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    Html(String::from("Not found")).into_response(),
                );
            }
            Err(error) => {
                tracing::error!(%error, guid = ?guid, "person detail query failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")).into_response(),
                );
            }
        };
        let template = TemplateMetaPersonDetailContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data,
            as_seen_movies,
            as_seen_tv,
            page_title: Some("MediaKraken Metadata Person Detail".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}
