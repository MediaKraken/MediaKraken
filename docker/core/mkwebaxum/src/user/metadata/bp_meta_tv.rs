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
    template_data_media_seasons_exists: &'a bool,
    /// Metadata TV-show guid from the route; the template's "invalid
    /// metadata match" report button posts it back.
    template_metadata_guid: uuid::Uuid,
    page_title: Option<String>,
    is_admin: bool,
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
        let seasons_exists = false;
        let template = TemplateMetaTVDetailContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data: &template_data,
            template_data_media_seasons_exists: &seasons_exists,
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
