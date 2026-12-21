use crate::AppState;
use crate::axum_custom_filters::filters;
use crate::mk_lib_database;
use askama::Template;
use axum::extract::{Query, State};
use axum::{
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use serde::Deserialize;
use serde::de::Deserializer;
use serde_json::json;
use sqlx::postgres::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Template)]
#[template(path = "bss_error/bss_error_401.html")]
struct TemplateError401Context {
    signed_in: bool,
}

/// One search result row.
pub struct SearchHit {
    pub name: String,
    pub url: String,
    pub similarity: String,
    /// Stored local-image poster path; empty when the item has no poster.
    pub poster: String,
    /// Raw guid of the search row; the status toggle buttons post it back.
    pub guid: String,
    /// Release date (movies) / first air date (TV shows), empty when the
    /// item has no date; templates append it to the title through the
    /// `year_suffix` filter, which renders a " (YYYY)" suffix.
    pub year: String,
    /// The current user's status flags (favorite/watched/good/bad/trash)
    /// for sections with interactive toggles; `None` elsewhere. The shape
    /// matches `MediaStatusUpdatePayload`.
    pub status: Option<serde_json::Value>,
}

/// One media type section of search results.
pub struct SearchSection {
    pub label: &'static str,
    /// Placeholder icon shown when a hit has no poster.
    pub placeholder: &'static str,
    /// POST endpoint the status toggle buttons submit to (movies, TV
    /// shows); `None` for sections without toggles.
    pub status_endpoint: Option<&'static str>,
    /// Kind passed to the "invalid metadata match" report endpoint
    /// ("movie" / "tv"); `None` for sections without the report button.
    pub invalid_match_kind: Option<&'static str>,
    pub hits: Vec<SearchHit>,
}

/// Per-item extras for search hits that carry interactive status toggles:
/// the release/first-air date and the current user's status flags.
struct HitEnrichment {
    year: String,
    status: serde_json::Value,
}

/// One (guid, date, status) row from the enrichment queries, before it is
/// folded into a `HitEnrichment` map.
type EnrichmentRow = (Uuid, Option<String>, Option<serde_json::Value>);

/// The all-false status document used when the user has no row for an item
/// yet — the same shape the status endpoints store.
fn default_status_json() -> serde_json::Value {
    json!({
        "favorite": false,
        "watched": false,
        "good": false,
        "bad": false,
        "trash": false,
    })
}

/// Collect one search section's guid column as parsed uuids, so the
/// enrichment queries fetch dates and status flags for exactly the hits
/// the search returned.
fn extract_guids(
    results: &serde_json::Map<String, serde_json::Value>,
    section_key: &str,
    guid_key: &str,
) -> Vec<Uuid> {
    results
        .get(section_key)
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| row.get(guid_key)?.as_str())
        .filter_map(|guid| Uuid::parse_str(guid).ok())
        .collect()
}

/// Fold (guid, date, status) rows into the enrichment lookup map, seeding
/// the all-false status document for items the user has no row for. A
/// failed query degrades to an empty map: cards then render without the
/// year suffix or toggles rather than failing the whole search.
fn build_enrichment_map(
    rows: Result<Vec<EnrichmentRow>, sqlx::Error>,
    media_type: &str,
) -> HashMap<Uuid, HitEnrichment> {
    let mut enrichment = HashMap::new();
    match rows {
        Ok(rows) => {
            for (guid, year, status) in rows {
                enrichment.insert(
                    guid,
                    HitEnrichment {
                        year: year.unwrap_or_default(),
                        status: status.unwrap_or_else(default_status_json),
                    },
                );
            }
        }
        Err(error) => {
            tracing::error!(
                ?error,
                media_type,
                "search status enrichment failed; rendering hits without year or toggles"
            );
        }
    }
    enrichment
}

/// Release dates and the current user's status flags for the movie hits,
/// in one set-based query mirroring the LEFT JOIN the movie list read
/// uses.
async fn fetch_movie_enrichment(
    sqlx_pool: &PgPool,
    user_id: i64,
    results: &serde_json::Map<String, serde_json::Value>,
) -> HashMap<Uuid, HitEnrichment> {
    let guids = extract_guids(results, "Movie", "mm_metadata_movie_guid");
    if guids.is_empty() {
        return HashMap::new();
    }
    let rows: Result<Vec<EnrichmentRow>, sqlx::Error> = sqlx::query_as(
        r#"SELECT mm_metadata_movie_guid,
                      mm_metadata_movie_json->>'release_date',
                      mm_status_user_json
                 FROM mm_metadata_movie
                 LEFT JOIN mm_metadata_user_status
                   ON mm_status_type_movie = mm_metadata_movie_guid
                  AND mm_status_user_id = $1
                WHERE mm_metadata_movie_guid = ANY($2)"#,
    )
    .bind(user_id)
    .bind(&guids)
    .fetch_all(sqlx_pool)
    .await;
    build_enrichment_map(rows, "movie")
}

/// TV-show twin of [`fetch_movie_enrichment`], keyed by
/// `mm_status_type_tvshow` and dated by `first_air_date`.
async fn fetch_tv_enrichment(
    sqlx_pool: &PgPool,
    user_id: i64,
    results: &serde_json::Map<String, serde_json::Value>,
) -> HashMap<Uuid, HitEnrichment> {
    let guids = extract_guids(results, "TVShow", "mm_metadata_tvshow_guid");
    if guids.is_empty() {
        return HashMap::new();
    }
    let rows: Result<Vec<EnrichmentRow>, sqlx::Error> = sqlx::query_as(
        r#"SELECT mm_metadata_tvshow_guid,
                      mm_metadata_tvshow_json->>'first_air_date',
                      mm_status_user_json
                 FROM mm_metadata_tvshow
                 LEFT JOIN mm_metadata_user_status
                   ON mm_status_type_tvshow = mm_metadata_tvshow_guid
                  AND mm_status_user_id = $1
                WHERE mm_metadata_tvshow_guid = ANY($2)"#,
    )
    .bind(user_id)
    .bind(&guids)
    .fetch_all(sqlx_pool)
    .await;
    build_enrichment_map(rows, "tvshow")
}

#[derive(Template)]
#[template(path = "bss_user/bss_user_media_search.html")]
pub struct UserSearchTemplate<'a> {
    pub page_title: Option<String>,
    pub template_search_query: &'a String,
    pub template_active_filters: &'a Vec<String>,
    pub template_search_error: &'a String,
    pub template_sections: &'a Vec<SearchSection>,
    is_admin: bool,
}

#[derive(Deserialize)]
pub struct SearchParams {
    #[serde(default)]
    pub q: String,
    #[serde(default, deserialize_with = "deserialize_filter")]
    pub filter: Vec<String>,
}

fn deserialize_filter<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }

    match Option::<OneOrMany>::deserialize(deserializer)? {
        Some(OneOrMany::One(value)) => Ok(vec![value]),
        Some(OneOrMany::Many(values)) => Ok(values),
        None => Ok(Vec::new()),
    }
}

/// Map submitted filter values to the local media types to search. An empty
/// filter, "all", or the legacy topnavbar "available" value searches every
/// type; "video"/"audio" are accepted for compatibility with the old Python
/// form values.
fn filter_to_search_types(filters: &[String]) -> (bool, bool, bool, bool, bool) {
    let has = |name: &str| filters.iter().any(|f| f.eq_ignore_ascii_case(name));
    if filters.is_empty() || has("all") || has("available") {
        return (true, true, true, true, true);
    }
    (
        has("movie") || has("video"),
        has("tv") || has("tvshow") || has("video"),
        has("music") || has("album") || has("audio"),
        has("publication") || has("book"),
        has("game"),
    )
}

/// Pull one section out of the search result map; None when the section is
/// absent. `enrichment` supplies the year suffix and status flags for the
/// hits of sections that carry toggles (movies, TV shows); pass None for
/// every other section.
#[allow(clippy::too_many_arguments)]
fn extract_section(
    label: &'static str,
    placeholder: &'static str,
    detail_route: &str,
    status_endpoint: Option<&'static str>,
    invalid_match_kind: Option<&'static str>,
    results: &serde_json::Map<String, serde_json::Value>,
    section_key: &str,
    guid_key: &str,
    name_key: &str,
    enrichment: Option<&HashMap<Uuid, HitEnrichment>>,
) -> Option<SearchSection> {
    let rows = results.get(section_key)?;
    let arr = rows.as_array()?;
    let hits: Vec<SearchHit> = arr
        .iter()
        .filter_map(|row| {
            let guid = row.get(guid_key)?.as_str()?;
            let name = row.get(name_key)?.as_str()?;
            let sml = row
                .get("sml")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0);
            let poster = row
                .get("poster")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let hit_enrichment = Uuid::parse_str(guid)
                .ok()
                .and_then(|guid| enrichment.and_then(|map| map.get(&guid)));
            let (year, status) = match hit_enrichment {
                Some(enrichment) => (enrichment.year.clone(), Some(enrichment.status.clone())),
                None => (String::new(), None),
            };
            Some(SearchHit {
                name: name.to_string(),
                url: format!("{detail_route}{guid}"),
                similarity: format!("{:.0}%", sml * 100.0),
                poster: poster.to_string(),
                guid: guid.to_string(),
                year,
                status,
            })
        })
        .collect();
    Some(SearchSection {
        label,
        placeholder,
        status_endpoint,
        invalid_match_kind,
        hits,
    })
}

pub async fn user_search(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Query(params): Query<SearchParams>,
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
        // Don't reset the selected type after a search: echo the submitted
        // filters back to the template so the checkboxes keep their state.
        // No filter at all means "search everything".
        let active_filters = if params.filter.is_empty() {
            vec!["all".to_string()]
        } else {
            params.filter.clone()
        };
        let query = params.q.trim().to_string();

        let mut search_error = String::new();
        let mut sections: Vec<SearchSection> = Vec::new();
        if !query.is_empty() {
            let (movie, tvshow, album, publication, game) = filter_to_search_types(&params.filter);
            match mk_lib_database::mk_lib_database_search::mk_lib_database_search(
                &state.sqlx_pool_ro,
                &query,
                "Local",
                movie,
                tvshow,
                album,
                // image: the lib has no SQL for local image search yet
                false,
                publication,
                game,
            )
            .await
            {
                Ok(results) => {
                    // Year suffixes and per-user status flags for the two
                    // sections that carry toggles (movies, TV shows); every
                    // other section passes None and renders as before.
                    let movie_enrichment =
                        fetch_movie_enrichment(&state.sqlx_pool_ro, current_user.id, &results)
                            .await;
                    let tv_enrichment =
                        fetch_tv_enrichment(&state.sqlx_pool_ro, current_user.id, &results).await;
                    // Result links open the metadata detail pages, not the
                    // media pages; the search keys are the same uuids both
                    // sets of routes accept.
                    sections.extend(extract_section(
                        "Movies",
                        "/static/image/Movie-icon.png",
                        "/user/metadata/movie_detail/",
                        Some("/user/user_metadata_movie_status"),
                        Some("movie"),
                        &results,
                        "Movie",
                        "mm_metadata_movie_guid",
                        "mm_metadata_movie_name",
                        Some(&movie_enrichment),
                    ));
                    sections.extend(extract_section(
                        "TV Shows",
                        "/static/image/television.png",
                        "/user/metadata/tv_detail/",
                        Some("/user/user_metadata_tv_status"),
                        Some("tv"),
                        &results,
                        "TVShow",
                        "mm_metadata_tvshow_guid",
                        "mm_metadata_tvshow_name",
                        Some(&tv_enrichment),
                    ));
                    // Music keeps the media endpoint: the metadata album
                    // route (/user/metadata/music_album/) is keyed by the
                    // numeric musicbrainz release id, not the local guid
                    // the search returns.
                    sections.extend(extract_section(
                        "Music",
                        "/static/image/headphone.png",
                        "/user/media/music_detail/",
                        None,
                        None,
                        &results,
                        "Album",
                        "mm_metadata_album_guid",
                        "mm_metadata_album_name",
                        None,
                    ));
                    sections.extend(extract_section(
                        "Books",
                        "/static/image/books.png",
                        "/user/metadata/book_detail/",
                        None,
                        None,
                        &results,
                        "Publication",
                        "mm_metadata_book_guid",
                        "mm_metadata_book_name",
                        None,
                    ));
                    sections.extend(extract_section(
                        "Games",
                        "/static/image/vid_game.png",
                        "/user/metadata/game_detail/",
                        None,
                        None,
                        &results,
                        "Game",
                        "gi_game_info_id",
                        "gi_game_info_name",
                        None,
                    ));
                    sections.retain(|section| !section.hits.is_empty());
                }
                Err(error) => {
                    eprintln!("Local search failed for {query:?}: {error}");
                    search_error = "Search failed. Please try again.".to_string();
                }
            }
        }

        let template = UserSearchTemplate {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            page_title: Some("MediaKraken Search".to_string()),
            template_search_query: &query,
            template_active_filters: &active_filters,
            template_search_error: &search_error,
            template_sections: &sections,
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MOVIE_GUID: &str = "11111111-1111-1111-1111-111111111111";
    const TV_GUID: &str = "22222222-2222-2222-2222-222222222222";

    /// A search result map with one movie and one TV show row, shaped like
    /// `mk_lib_database_search` returns.
    fn sample_results() -> serde_json::Map<String, serde_json::Value> {
        let mut results = serde_json::Map::new();
        results.insert(
            "Movie".to_string(),
            json!([
                {
                    "mm_metadata_movie_guid": MOVIE_GUID,
                    "mm_metadata_movie_name": "Inception",
                    "sml": 0.9,
                    "poster": "/movies/inception.jpg"
                }
            ]),
        );
        results.insert(
            "TVShow".to_string(),
            json!([
                {
                    "mm_metadata_tvshow_guid": TV_GUID,
                    "mm_metadata_tvshow_name": "Breaking Bad",
                    "sml": 0.8,
                    "poster": ""
                }
            ]),
        );
        results
    }

    #[test]
    fn test_extract_guids() {
        let results = sample_results();
        assert_eq!(
            extract_guids(&results, "Movie", "mm_metadata_movie_guid"),
            vec![Uuid::parse_str(MOVIE_GUID).unwrap()]
        );
        // Absent sections drop out instead of failing.
        assert!(extract_guids(&results, "Album", "mm_metadata_album_guid").is_empty());
        // Malformed guids are skipped.
        let mut broken = serde_json::Map::new();
        broken.insert(
            "Movie".to_string(),
            json!([{"mm_metadata_movie_guid": "not-a-guid"}]),
        );
        assert!(extract_guids(&broken, "Movie", "mm_metadata_movie_guid").is_empty());
    }

    #[test]
    fn test_extract_section_applies_enrichment() {
        let results = sample_results();
        let mut enrichment = HashMap::new();
        enrichment.insert(
            Uuid::parse_str(MOVIE_GUID).unwrap(),
            HitEnrichment {
                year: "2010-07-16".to_string(),
                status: json!({
                    "favorite": true,
                    "watched": false,
                    "good": false,
                    "bad": false,
                    "trash": false
                }),
            },
        );
        let section = extract_section(
            "Movies",
            "/static/image/Movie-icon.png",
            "/user/metadata/movie_detail/",
            Some("/user/user_metadata_movie_status"),
            Some("movie"),
            &results,
            "Movie",
            "mm_metadata_movie_guid",
            "mm_metadata_movie_name",
            Some(&enrichment),
        )
        .expect("movie section");
        assert_eq!(
            section.status_endpoint,
            Some("/user/user_metadata_movie_status")
        );
        assert_eq!(section.invalid_match_kind, Some("movie"));
        assert_eq!(section.hits.len(), 1);
        let hit = &section.hits[0];
        assert_eq!(hit.year, "2010-07-16");
        assert_eq!(hit.guid, MOVIE_GUID);
        assert_eq!(hit.url, format!("/user/metadata/movie_detail/{MOVIE_GUID}"));
        assert_eq!(
            hit.status.as_ref().and_then(|s| s.get("favorite")),
            Some(&json!(true))
        );
        // A section without enrichment renders without year suffix or
        // toggles, exactly like the pre-enrichment behaviour.
        let plain = extract_section(
            "TV Shows",
            "/static/image/television.png",
            "/user/metadata/tv_detail/",
            Some("/user/user_metadata_tv_status"),
            Some("tv"),
            &results,
            "TVShow",
            "mm_metadata_tvshow_guid",
            "mm_metadata_tvshow_name",
            None,
        )
        .expect("tv section");
        assert_eq!(plain.invalid_match_kind, Some("tv"));
        assert_eq!(plain.hits[0].year, "");
        assert!(plain.hits[0].status.is_none());
    }

    #[test]
    fn test_default_status_json_is_all_false() {
        let status = default_status_json();
        for flag in ["favorite", "watched", "good", "bad", "trash"] {
            assert_eq!(status.get(flag), Some(&json!(false)));
        }
    }

    #[test]
    fn test_build_enrichment_map_seeds_missing_status() {
        let rows: Result<Vec<EnrichmentRow>, sqlx::Error> = Ok(vec![
            (
                Uuid::parse_str(MOVIE_GUID).unwrap(),
                Some("2010-07-16".to_string()),
                None,
            ),
            (
                Uuid::parse_str(TV_GUID).unwrap(),
                None,
                Some(json!({"favorite": true})),
            ),
        ]);
        let map = build_enrichment_map(rows, "movie");
        let movie = map.get(&Uuid::parse_str(MOVIE_GUID).unwrap()).unwrap();
        assert_eq!(movie.year, "2010-07-16");
        assert_eq!(movie.status.get("favorite"), Some(&json!(false)));
        let tv = map.get(&Uuid::parse_str(TV_GUID).unwrap()).unwrap();
        assert_eq!(tv.year, "");
        assert_eq!(tv.status.get("favorite"), Some(&json!(true)));
    }
}
