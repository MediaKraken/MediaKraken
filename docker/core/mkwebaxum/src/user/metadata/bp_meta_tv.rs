use crate::AppState;
use crate::axum_custom_filters::filters;
use crate::mk_lib_database;
use crate::user_preferences;
use askama::Template;
use axum::extract::Query;
use axum::extract::State;
use axum::response::Redirect;
use axum::{
    extract::Path,
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use serde::Deserialize;
use sqlx::postgres::PgPool;
use std::collections::HashMap;

#[derive(Template)]
#[template(path = "bss_error/bss_error_401.html")]
struct TemplateError401Context {
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_user/metadata/bss_user_metadata_tv.html")]
struct TemplateMetaTVContext<'a> {
    template_data:
        &'a Vec<mk_lib_database::database_metadata::mk_lib_database_metadata_tv::DBMetaTVShowList>,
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
    pub genre_options: &'a Vec<super::bp_meta_movie::FilterOption>,
    /// Per-show episode progress for the "half lit" watched badge; shows
    /// without local episode media are absent.
    pub template_watched_badges: &'a HashMap<uuid::Uuid, TVWatchedBadge>,
    pub base_path: String,
    is_admin: bool,
}

/// Watched-badge state for one show on the metadata TV list: the episode
/// counts plus the progress ring's arc length (the template's ring is a
/// 20x20 viewBox with r=8, so the full circumference is 2*pi*8 ~= 50.27).
#[derive(Debug)]
struct TVWatchedBadge {
    watched: i64,
    total: i64,
    dash: String,
}

#[derive(Debug, Deserialize)]
pub struct FilterQuery {
    pub starts_with: Option<String>,
    pub genre: Option<String>,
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

pub async fn user_metadata_tv(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(page): Path<i64>,
    Query(params): Query<FilterQuery>,
) -> impl IntoResponse {
    let starts_with = normalize_starts_with(params.starts_with.as_deref());
    let genre = super::bp_meta_movie::normalize_string_filter(params.genre.as_deref());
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
        let total_pages: i64 =
        mk_lib_database::database_metadata::mk_lib_database_metadata_tv::mk_lib_database_metadata_tv_count(
           &state.sqlx_pool_ro,
            starts_with.clone().unwrap_or_default(),
            genre.clone().unwrap_or_default(),
        )
        .await
        .unwrap();
        // The movie module's paginator: same markup as mk_lib_common_paginate
        // but it carries the genre filter through the page links (the TV list
        // has no language/status filters, so those pass None).
        let pagination_html = super::bp_meta_movie::build_movie_pagination(
            "/user/metadata/tv",
            total_pages,
            page,
            pagination_count,
            starts_with.as_deref(),
            genre.as_deref(),
            None,
            None,
            &number_format_language,
        )
        .unwrap();
        // The rw pool on purpose: the genre list reads a materialized view
        // the function rebuilds when its refresh stamp ages (version 101),
        // and the rebuild writes.
        let genre_options: Vec<super::bp_meta_movie::FilterOption> =
            mk_lib_database::database_metadata::mk_lib_database_metadata_tv::
                mk_lib_database_metadata_tv_genres(&state.sqlx_pool_rw)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|value| super::bp_meta_movie::FilterOption {
                    label: value.clone(),
                    query_value: value,
                })
                .collect();
        let tv_list = mk_lib_database::database_metadata::mk_lib_database_metadata_tv::mk_lib_database_metadata_tv_read(
           &state.sqlx_pool_ro,
            starts_with.clone().unwrap_or_default(),
            genre.clone().unwrap_or_default(),
            db_offset,
            pagination_count,
        )
        .await
        .unwrap();
        let mut template_data_exists = false;
        if !tv_list.is_empty() {
            template_data_exists = true;
        }
        // Episode progress for the "half lit" watched badge: one aggregate
        // query for the whole page. A failed lookup degrades to no badges —
        // the list still renders.
        let show_guids: Vec<uuid::Uuid> = tv_list
            .iter()
            .map(|row| row.mm_metadata_tvshow_guid)
            .collect();
        let progress_rows =
            mk_lib_database::database_metadata::mk_lib_database_metadata_tv::
                mk_lib_database_metadata_tv_watched_progress(
                    &state.sqlx_pool_ro,
                    current_user.id,
                    &show_guids,
                )
                .await
                .unwrap_or_default();
        let mut watched_badges: HashMap<uuid::Uuid, TVWatchedBadge> = HashMap::new();
        for row in progress_rows {
            if row.total_episodes <= 0 {
                continue;
            }
            let fraction = row.watched_episodes as f64 / row.total_episodes as f64;
            watched_badges.insert(
                row.show_guid,
                TVWatchedBadge {
                    watched: row.watched_episodes,
                    total: row.total_episodes,
                    dash: format!("{:.2}", fraction * 50.27),
                },
            );
        }
        let page_usize = page as usize;
        let template = TemplateMetaTVContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data: &tv_list,
            template_data_exists: &template_data_exists,
            pagination_bar: &pagination_html,
            #[allow(dead_code)]
            page: &page_usize,
            page_title: Some("MediaKraken Metadata TV Shows".to_string()),
            current: starts_with,
            genre_filter: genre.clone(),
            genre_filter_query: genre
                .as_ref()
                .map(|value| urlencoding::encode(value).into_owned()),
            primary_language_filter: None,
            status_filter: None,
            genre_options: &genre_options,
            template_watched_badges: &watched_badges,
            base_path: "/user/metadata/tv".to_string(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

#[derive(Template)]
#[template(path = "bss_user/metadata/bss_user_metadata_tv_detail.html")]
struct TemplateMetaTVDetailContext<'a> {
    template_data: &'a serde_json::Value,
    /// The show's local episode files with the current user's status slots,
    /// serialized as a JSON array for the template's Alpine state (the
    /// season grouping and toggles happen client-side). `<` is pre-escaped
    /// as `<` so a file name can never close the script tag.
    template_episodes_json: &'a str,
    /// The current user's show-level status document (favorite/watched/
    /// good/bad/trash booleans) for the header toggle row.
    template_show_status: &'a serde_json::Value,
    /// Metadata TV-show guid from the route; the template's "invalid
    /// metadata match" report button posts it back.
    template_metadata_guid: uuid::Uuid,
    page_title: Option<String>,
    is_admin: bool,
}

/// One episode file for the detail page: the parsed season/episode numbers
/// (None when the file name does not parse), the display label and the
/// current user's status slots.
#[derive(Debug, Clone, serde::Serialize)]
struct TVEpisodeUi {
    guid: String,
    file_name: String,
    label: String,
    season: Option<i32>,
    episode: Option<i32>,
    watched: bool,
    good: bool,
    bad: bool,
}

/// Turn the raw episode rows into template/UI rows: parse season and
/// episode out of each file path (parse_torrent_title — the same parser the
/// admin unmatched-media report uses), build the `SxxExx`-style label and
/// map the stored `Rating` string onto the good/bad flags. Pure so the
/// parsing and ordering can be unit-tested without a database.
fn tv_episode_ui_rows(
    rows: &[mk_lib_database::database_media::mk_lib_database_media_tv::DBMediaTVEpisodeRow],
) -> Vec<TVEpisodeUi> {
    let mut episode_rows: Vec<TVEpisodeUi> = rows
        .iter()
        .map(|row| {
            // The parser works on file names (see metadata_guessit): feed
            // it the path's last component so directory names ("Season 01")
            // do not leak into the parsed fields.
            let file_name = std::path::Path::new(&row.mm_media_path)
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or(&row.mm_media_path)
                .to_string();
            let parsed = parse_torrent_title::parse(&file_name);
            let season = parsed.season().and_then(|value| i32::try_from(value).ok());
            let episode = parsed.episode().and_then(|value| i32::try_from(value).ok());
            let label = match (season, episode) {
                (Some(season), Some(episode)) => format!("S{season:02}E{episode:02}"),
                (None, Some(episode)) => format!("E{episode:02}"),
                _ => std::path::Path::new(&file_name)
                    .file_stem()
                    .and_then(std::ffi::OsStr::to_str)
                    .unwrap_or(&file_name)
                    .to_string(),
            };
            TVEpisodeUi {
                guid: row.mm_media_guid.to_string(),
                file_name,
                label,
                season,
                episode,
                watched: row.watched,
                good: row.rating.as_deref() == Some("good"),
                bad: row.rating.as_deref() == Some("bad"),
            }
        })
        .collect();
    // Season order first (unparsed files last), then episode order within
    // the season (unparsed last), then path order for stable output.
    episode_rows.sort_by(|left, right| {
        left.season
            .unwrap_or(i32::MAX)
            .cmp(&right.season.unwrap_or(i32::MAX))
            .then(
                left.episode
                    .unwrap_or(i32::MAX)
                    .cmp(&right.episode.unwrap_or(i32::MAX)),
            )
            .then(left.file_name.cmp(&right.file_name))
    });
    episode_rows
}

/// The show's episode files with the current user's status slots, plus the
/// user's show-level status document. A failed episode lookup degrades to
/// an empty list (the page still renders); a failed status read degrades to
/// the all-false default.
async fn tv_detail_episode_state(
    state: &AppState,
    show_guid: uuid::Uuid,
    user_id: i64,
) -> (String, serde_json::Value) {
    let episodes =
        mk_lib_database::database_media::mk_lib_database_media_tv::mk_lib_database_media_tv_episodes_by_show(
            &state.sqlx_pool_ro,
            show_guid,
            user_id,
        )
        .await
        .unwrap_or_default();
    let episode_rows = tv_episode_ui_rows(&episodes);
    let episodes_json = serde_json::to_string(&episode_rows)
        .unwrap_or_else(|_| String::from("[]"))
        .replace('<', "\\u003c");
    let show_status =
        mk_lib_database::database_metadata::mk_lib_database_metadata_tv::mk_lib_database_metadata_tv_status_by_guid(
            &state.sqlx_pool_ro,
            show_guid,
            user_id,
        )
        .await
        .unwrap_or_else(|_| {
            serde_json::json!({
                "guid": show_guid,
                "favorite": false,
                "watched": false,
                "good": false,
                "bad": false,
                "trash": false,
            })
        });
    (episodes_json, show_status)
}

pub async fn user_metadata_tv_detail(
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
        let row = mk_lib_database::database_metadata::mk_lib_database_metadata_tv::
            mk_lib_database_metadata_tv_detail_by_guid(&state.sqlx_pool_ro, guid)
            .await;
        let template_data = match row {
            Ok(Some(row)) => crate::user::detail_map::tv(
                &row.mm_metadata_tvshow_json,
                &row.show_name,
                &row.cover_path,
                &row.backdrop_path,
            ),
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    Html(String::from("Not found")).into_response(),
                );
            }
            Err(error) => {
                tracing::error!(%error, guid = ?guid, "tv detail query failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")).into_response(),
                );
            }
        };
        // The show's local episode files with the user's status slots and
        // the user's show-level status document (one helper so the detail
        // page and any future caller degrade the same way).
        let (episodes_json, show_status) =
            tv_detail_episode_state(&state, guid, current_user.id).await;
        let template = TemplateMetaTVDetailContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data: &template_data,
            template_episodes_json: &episodes_json,
            template_show_status: &show_status,
            template_metadata_guid: guid,
            page_title: Some("MediaKraken Metadata TV Show Detail".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

pub async fn user_metadata_tv_status(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(guid): Path<uuid::Uuid>,
    Path(event_type): Path<String>,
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
        Redirect::to("/error/401")
    } else {
        mk_lib_database::database_metadata::mk_lib_database_metadata_tv::mk_lib_database_metadata_tv_status(
            &state.sqlx_pool_rw, guid, event_type, current_user.id
        )
        .await
        .unwrap();
        let target = format!("/user/metadata/tv_detail/{}", guid);
        Redirect::to(target.as_str())
    }
}

/// Persist the current user's per-show status flags (favorite, watched,
/// good, bad, trash) — the TV-show twin of `user_metadata_movie_status`,
/// used by the status toggles on the search result cards. The row is keyed
/// by the unique (mm_status_user_id, mm_status_type_tvshow) index and the
/// stored document has the same shape as `MediaStatusUpdatePayload`, which
/// is what the list filters and detail pages read.
pub async fn user_metadata_tv_status_update(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    axum::Json(payload): axum::Json<mk_lib_database::mk_lib_database::MediaStatusUpdatePayload>,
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
        StatusCode::UNAUTHORIZED.into_response()
    } else {
        match sqlx::query(
            r#"INSERT INTO mm_metadata_user_status (
                   mm_status_guid,
                   mm_status_user_id,
                   mm_status_user_json,
                   mm_status_type_tvshow
               )
               VALUES ($1, $2, $3, $4)
               ON CONFLICT (mm_status_user_id, mm_status_type_tvshow)
               DO UPDATE
               SET mm_status_user_json = EXCLUDED.mm_status_user_json"#,
        )
        .bind(uuid::Uuid::now_v7())
        .bind(current_user.id)
        .bind(sqlx::types::Json(&payload))
        .bind(payload.guid)
        .execute(&state.sqlx_pool_rw)
        .await
        {
            Ok(_) => StatusCode::OK.into_response(),
            Err(error) => {
                tracing::error!(?error, "tv show status update failed");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }
}

/// Episode status write payload: one or more of the show's episode file
/// guids plus the status action to apply to all of them. A single-episode
/// toggle sends one guid; the season/series bulk buttons send every guid
/// of the scope — one endpoint serves both, and the server validates the
/// guids against the route's show either way.
#[derive(Debug, Deserialize)]
pub struct TVEpisodeStatusPayload {
    pub guids: Vec<uuid::Uuid>,
    pub status: String,
}

/// Per-episode and bulk watched/rating writes for one show's episode
/// files, stored in each media row's per-user `UserStats` document (the
/// slots the watched-progress badge reads):
///
/// - `watched` / `unwatched` — the boolean watched flag
/// - `good` / `bad` — the `Rating` string
/// - `clear` — removes the rating (JSON null)
///
/// The guid list is validated against the route's show (episode class,
/// linked metadata guid) before the bulk set-based write, so a stale or
/// forged guid list can only ever touch this show's episode files.
pub async fn user_metadata_tv_episode_status(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(guid): Path<uuid::Uuid>,
    axum::Json(payload): axum::Json<TVEpisodeStatusPayload>,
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
        return StatusCode::UNAUTHORIZED.into_response();
    }
    // Map the action onto the UserStats slot it writes.
    let (status_key, status_value) = match payload.status.as_str() {
        "watched" => ("watched", serde_json::json!(true)),
        "unwatched" => ("watched", serde_json::json!(false)),
        "good" => ("Rating", serde_json::json!("good")),
        "bad" => ("Rating", serde_json::json!("bad")),
        "clear" => ("Rating", serde_json::Value::Null),
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    // Only this show's episode files may be written.
    let valid_guids =
        match mk_lib_database::database_media::mk_lib_database_media_tv::mk_lib_database_media_tv_episode_guids_for_show(
            &state.sqlx_pool_ro,
            guid,
            &payload.guids,
        )
        .await
        {
            Ok(valid_guids) if !valid_guids.is_empty() => valid_guids,
            Ok(_) => return StatusCode::BAD_REQUEST.into_response(),
            Err(error) => {
                tracing::error!(?error, "tv episode guid validation failed");
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        };
    match mk_lib_database::database_media::mk_lib_database_media::mk_lib_database_media_user_status_bulk_set(
        &state.sqlx_pool_rw,
        &valid_guids,
        current_user.id,
        status_key,
        &status_value,
    )
    .await
    {
        Ok(_) => StatusCode::OK.into_response(),
        Err(error) => {
            tracing::error!(?error, "tv episode status update failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/*
import natsort

@blueprint_user_metadata_tv.route('/user_meta_tvshow_detail/<guid>')
@common_global.jinja_template.template('bss_user/metadata/bss_user_metadata_tv_detail.html')
@common_global.auth.login_required
pub async fn url_bp_user_metadata_tvshow_detail(request, guid):
    """
    Display metadata of tvshow
    """
    db_connection = await request.app.db_pool.acquire()
    data_metadata = await request.app.db_functions.db_meta_tv_detail(guid,
                                                                     db_connection=db_connection)
    await mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(message_type='info',
                                                                     message_text={
                                                                         'meta tvshow json':
                                                                             data_metadata[
                                                                                 'mm_metadata_tvshow_json']})
    if 'episode_run_time' in data_metadata['mm_metadata_tvshow_json']:
        try:
            data_runtime = data_metadata['mm_metadata_tvshow_json']['episode_run_time'][0]
        except:
            data_runtime = data_metadata['mm_metadata_tvshow_json']['episode_run_time']
    else:
        data_runtime = None
    // there must be sum rating on stuff......
    if 'rating' in data_metadata['mm_metadata_tvshow_json']:
        data_rating = data_metadata['mm_metadata_tvshow_json']['rating']
    else:
        data_rating = None
    if 'first_air_date' in data_metadata['mm_metadata_tvshow_json']:
        data_first_aired = data_metadata['mm_metadata_tvshow_json']['first_air_date']
    else:
        data_first_aired = None
    if 'overview' in data_metadata['mm_metadata_tvshow_json']:
        data_overview = data_metadata['mm_metadata_tvshow_json']['overview']
    else:
        data_overview = None
    # build gen list
    data_genres_list = ''
    if 'genres' in data_metadata['mm_metadata_tvshow_json']:
        for ndx in data_metadata['mm_metadata_tvshow_json']['genres']['name']:
            data_genres_list += (ndx + ', ')
    # poster image
    try:
        data_poster_image = data_metadata[3]
    except:
        data_poster_image = None
    # background image
    try:
        if data_metadata['mm_metadata_tvshow_json']['Backdrop'] != None:
            data_background_image = data_metadata['mm_metadata_tvshow_json']['Backdrop']
        else:
            data_background_image = None
    except:
        data_background_image = None
    data_season_data = await request.app.db_functions.db_meta_tv_eps_season(guid, db_connection)
    #    # build production list
    #    production_list = ''
    #    for ndx in range(0,len(json_metadata['production_companies'])):
    #        production_list += (json_metadata['production_companies'][ndx]['name'] + ', ')
    await request.app.db_pool.release(db_connection)
    return {
        'data_title': data_metadata['mm_metadata_tvshow_name'],
        'data_runtime': data_runtime,
        'data_guid': guid,
        'data_rating': data_rating,
        'data_first_aired': data_first_aired,
        'data_poster_image': data_poster_image,
        'data_background_image': data_background_image,
        'data_overview': data_overview,
        'data_season_data': data_season_data,
        'data_season_count': sorted(data_season_data),
        'data_genres_list': data_genres_list[:-2],
    }


# tv show season detail - show guid then season #
@blueprint_user_metadata_tv.route("/user_meta_tvshow_episode_detail/<guid>/<eps_id>",
                                  methods=['GET', 'POST'])
@common_global.jinja_template.template('bss_user/metadata/bss_metadata_tv_episode_detail.html')
@common_global.auth.login_required
pub async fn url_bp_user_metadata_tvshow_episode_detail(request, guid, eps_id):
    """
    Display tvshow episode metadata detail
    """
    db_connection = await request.app.db_pool.acquire()
    data_metadata = await request.app.db_functions.db_meta_tv_epsisode_by_id(guid, eps_id,
                                                                             db_connection=db_connection)
    await request.app.db_pool.release(db_connection)
    # poster image
    try:
        data_poster_image = data_metadata[3]
    except:
        data_poster_image = None
    # background image
    try:
        if data_metadata['Backdrop'] != None:
            data_background_image = data_metadata['Backdrop']
        else:
            data_background_image = None
    except:
        data_background_image = None
    return {
        'data': data_metadata[0],
        'data_guid': guid,
        'data_title': data_metadata['eps_name'],
        'data_runtime': data_metadata['eps_runtime'],
        'data_overview=': data_metadata['eps_overview'],
        'data_first_aired': data_metadata['eps_first_air'],
        'data_poster_image': data_poster_image,
        'data_background_image': data_background_image,
    }


@blueprint_user_metadata_tv.route('/user_meta_tvshow_list', methods=['GET', 'POST'])
@common_global.jinja_template.template('bss_user/metadata/bss_user_metadata_tv.html')
@common_global.auth.login_required
pub async fn url_bp_user_metadata_tvshow_list(request):
    """
    Display tvshow metadata list
    """
    page, offset = common_pagination_bootstrap.com_pagination_page_calc(request)
    media_tvshow = []
    db_connection = await request.app.db_pool.acquire()
    for row_data in await request.app.db_functions.db_meta_tv_list(offset,
                                                                   int(request.ctx.session[
                                                                           'per_page']),
                                                                   request.ctx.session[
                                                                       'search_text'],
                                                                   db_connection=db_connection):
        media_tvshow.append((row_data['mm_metadata_tvshow_guid'],
                             row_data['mm_metadata_tvshow_name'],
                             row_data['air_date'].replace('"', ''),
                             row_data['image_json']))
    request.ctx.session['search_page'] = 'meta_tv'
    pagination = common_pagination_bootstrap.com_pagination_boot_html(page,
                                                                      url='/user/user_meta_tvshow_list',
                                                                      item_count=await request.app.db_functions.db_meta_tv_list_count(
                                                                          request.ctx.session[
                                                                              'search_text'],
                                                                          db_connection=db_connection),
                                                                      client_items_per_page=
                                                                      int(request.ctx.session[
                                                                              'per_page']),
                                                                      format_number=True)
    await request.app.db_pool.release(db_connection)
    return {
        'media_tvshow': media_tvshow,
        'pagination_bar': pagination,
    }


# tv show season detail - show guid then season #
@blueprint_user_metadata_tv.route("/user_meta_tvshow_season_detail/<guid>/<season>",
                                  methods=['GET', 'POST'])
@common_global.jinja_template.template('bss_user/metadata/bss_user_metadata_tv_season_detail.html')
@common_global.auth.login_required
pub async fn url_bp_user_metadata_tvshow_season_detail(request, guid, season):
    """
    Display metadata of tvshow season detail
    """
    db_connection = await request.app.db_pool.acquire()
    data_metadata = await request.app.db_functions.db_meta_tv_detail(guid,
                                                                     db_connection=db_connection)
    if 'tvmaze' in data_metadata['mm_metadata_tvshow_json']['Meta']:
        if 'runtime' in data_metadata['mm_metadata_tvshow_json']['Meta']['tvmaze']:
            data_runtime = data_metadata['mm_metadata_tvshow_json']['Meta']['tvmaze']['runtime']
        else:
            data_runtime = None
        if 'rating' in data_metadata['mm_metadata_tvshow_json']['Meta']['tvmaze']:
            data_rating = data_metadata['mm_metadata_tvshow_json']['Meta']['tvmaze']['rating'][
                'average']
        else:
            data_rating = None
        if 'premiered' in data_metadata['mm_metadata_tvshow_json']['Meta']['tvmaze']:
            data_first_aired = data_metadata['mm_metadata_tvshow_json']['Meta']['tvmaze'][
                'premiered']
        else:
            data_first_aired = None
        if 'summary' in data_metadata['mm_metadata_tvshow_json']['Meta']['tvmaze']:
            data_overview \
                = data_metadata['mm_metadata_tvshow_json']['Meta']['tvmaze']['summary'].replace(
                '<p>', '').replace('</p>', '')
        else:
            data_overview = None
        # build gen list
        data_genres_list = ''
        if 'genres' in data_metadata['mm_metadata_tvshow_json']['Meta']['tvmaze']:
            for ndx in data_metadata['mm_metadata_tvshow_json']['Meta']['tvmaze']['genres']:
                data_genres_list += (ndx + ', ')
    else if 'thetvdb' in data_metadata['mm_metadata_tvshow_json']['Meta']:
        if 'Runtime' in data_metadata['mm_metadata_tvshow_json']['Meta']['thetvdb']['Meta'][
            'Series']:
            data_runtime = \
                data_metadata['mm_metadata_tvshow_json']['Meta']['thetvdb']['Meta']['Series'][
                    'Runtime']
        else:
            data_runtime = None
        if 'ContentRating' in data_metadata['mm_metadata_tvshow_json']['Meta']['thetvdb']['Meta'][
            'Series']:
            data_rating = \
                data_metadata['mm_metadata_tvshow_json']['Meta']['thetvdb']['Meta']['Series'][
                    'ContentRating']
        else:
            data_rating = None
        if 'FirstAired' in data_metadata['mm_metadata_tvshow_json']['Meta']['thetvdb']['Meta'][
            'Series']:
            data_first_aired = \
                data_metadata['mm_metadata_tvshow_json']['Meta']['thetvdb']['Meta']['Series'][
                    'FirstAired']
        else:
            data_first_aired = None
        if 'Overview' in data_metadata['mm_metadata_tvshow_json']['Meta']['thetvdb']['Meta'][
            'Series']:
            data_overview = \
                data_metadata['mm_metadata_tvshow_json']['Meta']['thetvdb']['Meta']['Series'][
                    'Overview']
        else:
            data_overview = None
        # build gen list
        data_genres_list = ''
        if 'Genre' in data_metadata['mm_metadata_tvshow_json']['Meta']['thetvdb']['Meta']['Series'] \
                and data_metadata['mm_metadata_tvshow_json']['Meta']['thetvdb']['Meta']['Series'][
            'Genre'] != None:
            for ndx in \
            data_metadata['mm_metadata_tvshow_json']['Meta']['thetvdb']['Meta']['Series'][
                'Genre'].split("|"):
                data_genres_list += (ndx + ', ')
            # since | is at first and end....chop off first and last comma
            data_genres_list = data_genres_list[2:-2]
    data_episode_count = await request.app.db_functions.db_meta_tv_season_eps_list(
        guid, int(season), db_connection=db_connection)
    await request.app.db_pool.release(db_connection)
    await mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(message_type='info',
                                                                     message_text={
                                                                         'dataeps': data_episode_count})
    data_episode_keys = natsort.natsorted(data_episode_count)
    await mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(message_type='info',
                                                                     message_text={
                                                                         'dataepskeys': data_episode_keys})
    # poster image
    try:
        data_poster_image = data_metadata[3]
    except:
        data_poster_image = None
    # background image
    try:
        if data_metadata['mm_metadata_tvshow_json']['Backdrop'] != None:
            data_background_image = data_metadata['mm_metadata_tvshow_json']['Backdrop']
        else:
            data_background_image = None
    except:
        data_background_image = None
    return {
        'data': data_metadata['mm_metadata_tvshow_name'],
        'data_guid': guid,
        'data_season': season,
        'data_overview': data_overview,
        'data_rating': data_rating,
        'data_first_aired': data_first_aired,
        'data_runtime': data_runtime,
        'data_poster_image': data_poster_image,
        'data_background_image': data_background_image,
        'data_episode_count': data_episode_count,
        'data_episode_keys': data_episode_keys,
    }

 */

#[cfg(test)]
mod tests {
    use super::*;
    use mk_lib_database::database_media::mk_lib_database_media_tv::DBMediaTVEpisodeRow;

    fn episode_row(path: &str, watched: bool, rating: Option<&str>) -> DBMediaTVEpisodeRow {
        DBMediaTVEpisodeRow {
            mm_media_guid: uuid::Uuid::now_v7(),
            mm_media_path: path.to_string(),
            watched,
            rating: rating.map(str::to_string),
        }
    }

    #[test]
    fn test_episode_ui_parses_season_episode_and_label() {
        let rows = vec![episode_row(
            "TV/Breaking Bad/Season 01/Breaking.Bad.S01E02.1080p.BluRay.mkv",
            false,
            None,
        )];
        let parsed = tv_episode_ui_rows(&rows);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].season, Some(1));
        assert_eq!(parsed[0].episode, Some(2));
        assert_eq!(parsed[0].label, "S01E02");
        assert_eq!(parsed[0].file_name, "Breaking.Bad.S01E02.1080p.BluRay.mkv");
        assert!(!parsed[0].watched);
        assert!(!parsed[0].good);
        assert!(!parsed[0].bad);
    }

    #[test]
    fn test_episode_ui_maps_rating_slots() {
        let good = episode_row("S01E01.mkv", true, Some("good"));
        let bad = episode_row("S01E02.mkv", false, Some("bad"));
        let none = episode_row("S01E03.mkv", false, None);
        let parsed = tv_episode_ui_rows(&[good, bad, none]);
        assert!(parsed.iter().any(|row| row.watched && row.good && !row.bad));
        assert!(
            parsed
                .iter()
                .any(|row| !row.watched && row.bad && !row.good)
        );
        assert!(
            parsed
                .iter()
                .any(|row| !row.watched && !row.good && !row.bad)
        );
    }

    #[test]
    fn test_episode_ui_unparseable_falls_back_to_stem_label() {
        let rows = vec![episode_row("TV/Show/misc_file.mkv", false, None)];
        let parsed = tv_episode_ui_rows(&rows);
        assert_eq!(parsed[0].season, None);
        assert_eq!(parsed[0].episode, None);
        assert_eq!(parsed[0].label, "misc_file");
    }

    #[test]
    fn test_episode_ui_sorts_seasons_then_episodes() {
        let rows = vec![
            episode_row("Show.S02E01.mkv", false, None),
            episode_row("Show.S01E03.mkv", false, None),
            episode_row("unknown_file.mkv", false, None),
            episode_row("Show.S01E01.mkv", false, None),
            episode_row("Show.S01E02.mkv", false, None),
            episode_row("Show.S02E02.mkv", false, None),
        ];
        let parsed = tv_episode_ui_rows(&rows);
        let labels: Vec<&str> = parsed.iter().map(|row| row.label.as_str()).collect();
        // Season 1 episodes first (in episode order), then season 2, with
        // the unparsed file last.
        assert_eq!(
            labels,
            vec![
                "S01E01",
                "S01E02",
                "S01E03",
                "S02E01",
                "S02E02",
                "unknown_file"
            ]
        );
    }
}
