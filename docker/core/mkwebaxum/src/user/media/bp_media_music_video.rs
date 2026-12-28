use crate::AppState;
use crate::mk_lib_database;
use crate::user_preferences;
use askama::Template;
use axum::extract::State;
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
#[template(path = "bss_user/media/bss_user_media_music_video.html")]
struct TemplateMediaMusicVideoContext<'a> {
    template_data: &'a Vec<
        mk_lib_database::database_media::mk_lib_database_media_music_video::DBMediaMusicVideoList,
    >,
    template_data_exists: &'a bool,
    pagination_bar: &'a String,
    #[allow(dead_code)]
    page: &'a usize,
    page_title: Option<String>,
    is_admin: bool,
}

pub async fn user_media_music_video(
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
            match mk_lib_database::database_media::mk_lib_database_media_music_video::
                mk_lib_database_media_music_video_count(&state.sqlx_pool_ro, String::new())
                    .await
            {
                Ok(total) => total,
                Err(error) => {
                    tracing::error!(%error, "media music video count query failed");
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
            "/user/media/music_video".to_string(),
            None,
            pagination_count,
        )
        .await
        {
            Ok(html) => html,
            Err(error) => {
                tracing::error!(%error, "media music video pagination build failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")).into_response(),
                );
            }
        };
        let music_video_list =
            match mk_lib_database::database_media::mk_lib_database_media_music_video::
                mk_lib_database_media_music_video_read(
                    &state.sqlx_pool_ro,
                    String::new(),
                    db_offset,
                    pagination_count,
                )
                .await
            {
                Ok(list) => list,
                Err(error) => {
                    tracing::error!(%error, "media music video read query failed");
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Html(String::from("Internal server error")).into_response(),
                    );
                }
            };
        let mut template_data_exists: bool = false;
        if !music_video_list.is_empty() {
            template_data_exists = true;
        }
        let page_usize = page as usize;
        let template = TemplateMediaMusicVideoContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data: &music_video_list,
            template_data_exists: &template_data_exists,
            pagination_bar: &pagination_html,
            #[allow(dead_code)]
            page: &page_usize,
            page_title: Some("MediaKraken Music Videos".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

#[derive(Template)]
#[template(path = "bss_user/media/bss_user_media_music_video_detail.html")]
struct TemplateMediaMusicVideoDetailContext {
    template_data: serde_json::Value,
    page_title: Option<String>,
    is_admin: bool,
}

pub async fn user_media_music_video_detail(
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
        let row =
            mk_lib_database::database_metadata::mk_lib_database_metadata_music_video::
                mk_lib_database_metadata_music_video_detail_by_guid(&state.sqlx_pool_ro, guid)
                    .await;
        let template_data = match row {
            Ok(Some(row)) => crate::user::detail_map::music_video(
                &row.mm_metadata_music_video_json,
                &row.band,
                &row.song,
                &row.cover_path,
            ),
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    Html(String::from("Not found")).into_response(),
                );
            }
            Err(error) => {
                tracing::error!(%error, guid = ?guid, "media music video detail query failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")).into_response(),
                );
            }
        };
        let template = TemplateMediaMusicVideoDetailContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data,
            page_title: Some("MediaKraken Music Video Detail".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

/*
@blueprint_user_music_video.route('/user_music_video', methods=['GET'])
@common_global.jinja_template.template('bss_user/media/bss_user_media_music_video.html')
@common_global.auth.login_required
pub async fn url_bp_user_music_video_list(request):
    """
    Display music video page
    """
    page, offset = common_pagination_bootstrap.com_pagination_page_calc(request)
    request.ctx.session['search_page'] = 'media_music_video'
    db_connection = await request.app.db_pool.acquire()
    pagination = common_pagination_bootstrap.com_pagination_boot_html(page,
                                                                      url='/user/user_music_video',
                                                                      item_count=await request.app.db_functions.db_music_video_list_count(
                                                                          request.ctx.session[
                                                                              'search_text'],
                                                                          db_connection=db_connection),
                                                                      client_items_per_page=
                                                                      int(request.ctx.session[
                                                                              'per_page']),
                                                                      format_number=True)
    media_data = await request.app.db_functions.db_music_video_list(offset,
                                                                    int(request.ctx.session[
                                                                            'per_page']),
                                                                    request.ctx.session[
                                                                        'search_text'],
                                                                    db_connection=db_connection)
    await request.app.db_pool.release(db_connection)
    return {
        'media_person': media_data,
        'pagination_bar': pagination,
    }
 */
