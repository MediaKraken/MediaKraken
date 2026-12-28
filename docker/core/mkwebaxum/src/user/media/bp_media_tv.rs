use crate::AppState;
use crate::axum_custom_filters::filters;
use crate::mk_lib_database;
use crate::user_preferences;
use askama::Template;
use axum::extract::State;
use axum::response::Redirect;
use axum::{
    extract::Path,
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use sqlx::postgres::PgPool;

#[derive(Template)]
#[template(path = "bss_error/bss_error_401.html")]
struct TemplateError401Context {
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_user/media/bss_user_media_tv.html")]
struct TemplateMediaTVContext<'a> {
    template_data:
        &'a Vec<mk_lib_database::database_media::mk_lib_database_media_tv::DBMediaTVShowList>,
    template_data_exists: &'a bool,
    pagination_bar: &'a String,
    #[allow(dead_code)]
    page: &'a usize,
    page_title: Option<String>,
    is_admin: bool,
}

pub async fn user_media_tv(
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
            match mk_lib_database::database_media::mk_lib_database_media_tv::
                mk_lib_database_media_tv_count(&state.sqlx_pool_ro, String::new())
                    .await
            {
                Ok(total) => total,
                Err(error) => {
                    tracing::error!(%error, "media tv count query failed");
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Html(String::from("Internal server error")).into_response(),
                    );
                }
            };
        let pagination_html = match user_preferences::paginate_for_user(
            &state.sqlx_pool_ro,
            current_user.id,
            total_pages,
            page,
            "/user/media/tv".to_string(),
            None,
            pagination_count,
        )
        .await
        {
            Ok(html) => html,
            Err(error) => {
                tracing::error!(%error, "media tv pagination build failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")).into_response(),
                );
            }
        };
        let tv_list =
            match mk_lib_database::database_media::mk_lib_database_media_tv::
                mk_lib_database_media_tv_read(
                    &state.sqlx_pool_ro,
                    String::new(),
                    db_offset,
                    pagination_count,
                )
                .await
            {
                Ok(list) => list,
                Err(error) => {
                    tracing::error!(%error, "media tv read query failed");
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Html(String::from("Internal server error")).into_response(),
                    );
                }
            };
        let mut template_data_exists = false;
        if !tv_list.is_empty() {
            template_data_exists = true;
        }
        let page_usize = page as usize;
        let template = TemplateMediaTVContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data: &tv_list,
            template_data_exists: &template_data_exists,
            pagination_bar: &pagination_html,
            #[allow(dead_code)]
            page: &page_usize,
            page_title: Some("MediaKraken TV Shows".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

#[derive(Template)]
#[template(path = "bss_user/media/bss_user_media_tv_detail.html")]
struct TemplateMediaTVDetailContext {
    template_data: serde_json::Value,
    template_data_exists: bool,
    /// Metadata TV-show guid from the route; the template's "invalid
    /// metadata match" report button posts it back.
    template_metadata_guid: uuid::Uuid,
    page_title: Option<String>,
    is_admin: bool,
}

pub async fn user_media_tv_detail(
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
                tracing::error!(%error, guid = ?guid, "media tv detail query failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")).into_response(),
                );
            }
        };
        let template = TemplateMediaTVDetailContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data,
            template_data_exists: true,
            template_metadata_guid: guid,
            page_title: Some("MediaKraken TV Show Detail".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

pub async fn user_media_tv_status(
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
        let target = format!("/user/media/tv_detail/{}", guid);
        Redirect::to(target.as_str())
    }
}

/*

@blueprint_user_tv.route("/user_tv", methods=['GET', 'POST'])
@common_global.jinja_template.template('bss_user/media/bss_user_media_tv.html')
@common_global.auth.login_required
pub async fn url_bp_user_tv(request):
    """
    Display tv shows page
    """
    page, offset = common_pagination_bootstrap.com_pagination_page_calc(request)
    # list_type, list_genre = None, list_limit = 500000, group_collection = False, offset = 0
    media = []
    db_connection = await request.app.db_pool.acquire()
    for row_data in await request.app.db_functions.db_media_tv_list(offset,
                                                                    int(request.ctx.session[
                                                                            'per_page']),
                                                                    request.ctx.session[
                                                                        'search_text'],
                                                                    db_connection=db_connection):
        # 0 - mm_metadata_tvshow_name, 1 - mm_metadata_tvshow_guid, 2 - count(*) mm_count,
        # 3 - mm_metadata_tvshow_localimage_json
        try:
            media.append((row_data['mm_metadata_tvshow_name'],
                          row_data['mm_metadata_tvshow_guid'],
                          row_data['mm_metadata_tvshow_localimage_json'],
                          common_internationalization.com_inter_number_format(
                              row_data['mm_count'])))
        except:
            media.append((row_data['mm_metadata_tvshow_name'],
                          row_data['mm_metadata_tvshow_guid'],
                          None, common_internationalization.com_inter_number_format(
                row_data['mm_count'])))
    request.ctx.session['search_page'] = 'media_tv'
    pagination = common_pagination_bootstrap.com_pagination_boot_html(page,
                                                                      url='/user/user_tv',
                                                                      item_count=await request.app.db_functions.db_media_tv_list_count(
                                                                          None, None,
                                                                          request.ctx.session[
                                                                              'search_text'],
                                                                          db_connection=db_connection),
                                                                      client_items_per_page=
                                                                      int(request.ctx.session[
                                                                              'per_page']),
                                                                      format_number=True)
    await request.app.db_pool.release(db_connection)
    return {
        'media': media,
        'pagination_bar': pagination,
    }


@blueprint_user_tv.route("/user_tv_show_detail/<guid>", methods=['GET', 'POST'])
@common_global.jinja_template.template('bss_user/media/bss_user_media_tv_show_detail.html')
@common_global.auth.login_required(user_keyword='user')
pub async fn url_bp_user_tv_show_detail(request, user, guid):
    """
    Display tv show detail page
    """
    db_connection = await request.app.db_pool.acquire()
    if request.method == 'POST':
        # do NOT need to check for play video here,
        # it's routed by the event itself in the html via the 'action' clause
        if request.form['status'] == 'Watched':
            await request.app.db_functions.db_meta_tv_status_update(guid, user.id, False,
                                                                    db_connection=db_connection)
            return redirect(
                request.app.url_for('name_blueprint_user_tv.url_bp_user_tv_show_detail', guid=guid))
        else if request.form['status'] == 'Unwatched':
            await request.app.db_functions.db_meta_tv_status_update(guid, user.id, True,
                                                                    db_connection=db_connection)
            return redirect(
                request.app.url_for('name_blueprint_user_tv.url_bp_user_tv_show_detail', guid=guid))
    else:
        # guid, name, id, metajson
        data_metadata = await request.app.db_functions.db_meta_tv_detail(guid,
                                                                         db_connection=db_connection)
        json_metadata = data_metadata['mm_metadata_tvshow_json']
        if 'tvmaze' in json_metadata['Meta']:
            # data_runtime = json_metadata.get(['Meta']['tvmaze']['runtime'], None)
            if 'runtime' in json_metadata['Meta']['tvmaze']:
                data_runtime = json_metadata['Meta']['tvmaze']['runtime']
            else:
                data_runtime = None
            if 'rating' in json_metadata['Meta']['tvmaze']:
                data_rating = json_metadata['Meta']['tvmaze']['rating']['average']
            else:
                data_rating = None
            if 'premiered' in json_metadata['Meta']['tvmaze']:
                data_first_aired = json_metadata['Meta']['tvmaze']['premiered']
            else:
                data_first_aired = None
            if 'summary' in json_metadata['Meta']['tvmaze']:
                data_overview = json_metadata['Meta']['tvmaze']['summary'].replace('<p>',
                                                                                   '').replace(
                    '</p>', '')
            else:
                data_overview = None
            # build gen list
            data_genres_list = ''
            if 'genres' in json_metadata['Meta']['tvmaze']:
                for ndx in json_metadata['Meta']['tvmaze']['genres']:
                    data_genres_list += (ndx + ', ')
        else if 'thetvdb' in json_metadata['Meta']:
            if 'Runtime' in json_metadata['Meta']['thetvdb']['Meta']['Series']:
                data_runtime = json_metadata['Meta']['thetvdb']['Meta']['Series']['Runtime']
            else:
                data_runtime = None
            if 'ContentRating' in json_metadata['Meta']['thetvdb']['Meta']['Series']:
                data_rating = json_metadata['Meta']['thetvdb']['Meta']['Series']['ContentRating']
            else:
                data_rating = None
            if 'FirstAired' in json_metadata['Meta']['thetvdb']['Meta']['Series']:
                data_first_aired = json_metadata['Meta']['thetvdb']['Meta']['Series']['FirstAired']
            else:
                data_first_aired = None
            if 'Overview' in json_metadata['Meta']['thetvdb']['Meta']['Series']:
                data_overview = json_metadata['Meta']['thetvdb']['Meta']['Series']['Overview']
            else:
                data_overview = None
            # build gen list
            data_genres_list = ''
            if 'Genre' in json_metadata['Meta']['thetvdb']['Meta']['Series']:
                for ndx in json_metadata['Meta']['thetvdb']['Meta']['Series']['Genre'].split("|"):
                    data_genres_list += (ndx + ', ')
                # since | is at first and end....chop off first and last comma
                data_genres_list = data_genres_list[2:-2]

        # vote count format
        # common_internationlzia.('%d', json_metadata['vote_count'], True)
        data_vote_count = 0

        # build production list
        production_list = ''
        # for ndx in range(0,len(json_metadata['production_companies'])):
        #    production_list += (json_metadata['production_companies'][ndx]['name'] + ', ')
        # poster image
        try:
            data_poster_image = data_metadata[3]
        except:
            data_poster_image = None
        # background image
        try:
            if json_metadata['LocalImages']['Backdrop'] != None:
                data_background_image = json_metadata['LocalImages']['Backdrop']
            else:
                data_background_image = None
        except:
            data_background_image = None
        # grab reviews
        review = await request.app.db_functions.db_review_list_by_tmdb_guid(guid,
                                                                            db_connection=db_connection)
        data_season_data = await request.app.db_functions.db_meta_tv_eps_season(guid,
                                                                                db_connection=db_connection)
        data_season_count = sorted(data_season_data.iterkeys())
        # calculate a better runtime
        minutes, seconds = divmod((float(data_runtime) * 60), 60)
        hours, minutes = divmod(minutes, 60)
        # set watched
        try:
            watched_status = json_metadata['UserStats'][user.id]
        except:
            watched_status = False
        await request.app.db_pool.release(db_connection)
        return {

            'data': data_metadata[0],
            'json_metadata': json_metadata,
            'data_genres': data_genres_list[:-2],
            'data_production': production_list[:-2],
            'data_guid': guid,
            'data_overview': data_overview,
            'data_rating': data_rating,
            'data_first_aired': data_first_aired,
            # data_review=review,
            'data_poster_image': data_poster_image,
            'data_background_image': data_background_image,
            'data_vote_count': data_vote_count,
            'data_watched_status': watched_status,
            'data_season_data': data_season_data,
            'data_season_count': data_season_count,
            'data_runtime': "%02dH:%02dM:%02dS" % (
                hours, minutes, seconds)
        }
    await request.app.db_pool.release(db_connection)


@blueprint_user_tv.route("/user_tv_show_season_detail/<guid>/<season>", methods=['GET', 'POST'])
@common_global.jinja_template.template('bss_user/media/bss_user_media_tv_show_season_detail.html')
@common_global.auth.login_required
pub async fn url_bp_user_tv_show_season_detail_page(request, guid, season):
    """
    Display tv season detail page
    """
    db_connection = await request.app.db_pool.acquire()
    data_metadata = await request.app.db_functions.db_meta_tv_detail(guid,
                                                                     db_connection=db_connection)
    json_metadata = data_metadata['mm_metadata_tvshow_json']
    if 'tvmaze' in json_metadata['Meta']:
        if 'runtime' in json_metadata['Meta']['tvmaze']:
            data_runtime = json_metadata['Meta']['tvmaze']['runtime']
        else:
            data_runtime = None
        if 'rating' in json_metadata['Meta']['tvmaze']:
            data_rating = json_metadata['Meta']['tvmaze']['rating']['average']
        else:
            data_rating = None
        if 'premiered' in json_metadata['Meta']['tvmaze']:
            data_first_aired = json_metadata['Meta']['tvmaze']['premiered']
        else:
            data_first_aired = None
        if 'summary' in json_metadata['Meta']['tvmaze']:
            data_overview \
                = json_metadata['Meta']['tvmaze']['summary'].replace('<p>', '').replace('</p>', '')
        else:
            data_overview = None
        # build gen list
        data_genres_list = ''
        if 'genres' in json_metadata['Meta']['tvmaze']:
            for ndx in json_metadata['Meta']['tvmaze']['genres']:
                data_genres_list += (ndx + ', ')
    else if 'thetvdb' in json_metadata['Meta']:
        if 'Runtime' in json_metadata['Meta']['thetvdb']['Meta']['Series']:
            data_runtime = json_metadata['Meta']['thetvdb']['Meta']['Series']['Runtime']
        else:
            data_runtime = None
        if 'ContentRating' in json_metadata['Meta']['thetvdb']['Meta']['Series']:
            data_rating = json_metadata['Meta']['thetvdb']['Meta']['Series']['ContentRating']
        else:
            data_rating = None
        if 'FirstAired' in json_metadata['Meta']['thetvdb']['Meta']['Series']:
            data_first_aired = json_metadata['Meta']['thetvdb']['Meta']['Series']['FirstAired']
        else:
            data_first_aired = None
        if 'Overview' in json_metadata['Meta']['thetvdb']['Meta']['Series']:
            data_overview = json_metadata['Meta']['thetvdb']['Meta']['Series']['Overview']
        else:
            data_overview = None
        # build gen list
        data_genres_list = ''
        if 'Genre' in json_metadata['Meta']['thetvdb']['Meta']['Series']:
            for ndx in json_metadata['Meta']['thetvdb']['Meta']['Series']['Genre'].split("|"):
                data_genres_list += (ndx + ', ')
            # since | is at first and end....chop off first and last comma
            data_genres_list = data_genres_list[2:-2]
    data_episode_count = await request.app.db_functions.db_meta_tv_season_eps_list(guid,
                                                                                   int(season),
                                                                                   db_connection=db_connection)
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
        if json_metadata['LocalImages']['Backdrop'] != None:
            data_background_image = json_metadata['LocalImages']['Backdrop']
        else:
            data_background_image = None
    except:
        data_background_image = None
    return {
        'data': data_metadata[0],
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


@blueprint_user_tv.route("/user_tv_show_episode_detail/<guid>/<season>/<episode>",
                         methods=['GET', 'POST'])
@common_global.jinja_template.template('bss_user/media/bss_user_media_tv_show_episode_detail.html')
@common_global.auth.login_required
pub async fn url_bp_user_tv_show_episode_detail_page(request, guid, season, episode):
    """
    Display tv episode detail page
    """
    db_connection = await request.app.db_pool.acquire()
    data_episode_detail = await request.app.db_functions.db_meta_tv_episode(guid, season, episode,
                                                                            db_connection=db_connection)
    await request.app.db_pool.release(db_connection)
    # poster image
    try:
        data_poster_image = data_episode_detail[3]
    except:
        data_poster_image = None
    # background image
    try:
        if data_episode_detail['LocalImages']['Backdrop'] != None:
            data_background_image = data_episode_detail['LocalImages']['Backdrop']
        else:
            data_background_image = None
    except:
        data_background_image = None
    return {
        'data': data_episode_detail,
        'data_poster_image': data_poster_image,
        'data_background_image': data_background_image,
    }

 */
