use crate::AppState;
use crate::mk_lib_database;
use crate::user_preferences;
use askama::Template;
use axum::{
    extract::{Path, Query, State},
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use mk_lib_common::mk_lib_common_pagination;
use serde::Deserialize;
use sqlx::{FromRow, postgres::PgPool};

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

#[derive(Debug, Deserialize, FromRow)]
struct MetadataCollectionRow {
    mm_metadata_collection_guid: uuid::Uuid,
    mm_metadata_collection_name: String,
    mm_metadata_collection_imagelocal_json: serde_json::Value,
}

#[derive(Template)]
#[template(path = "bss_user/metadata/bss_user_metadata_movie_collection.html")]
struct TemplateMediaCollectionContext<'a> {
    template_data: &'a Vec<MetadataCollectionRow>,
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

/// Count collections matching the A-Z / digit / `#` filter.
///
/// The display name is extracted from the jsonb `mm_metadata_collection_name`
/// column: the sync writes an object (`{"name": ...}`), so prefer
/// `->>'name'`, falling back to `#>> '{}'` so a scalar-string row still
/// yields its unquoted value; a NULL name becomes `''`.
/// The letter/digit branch is an equality on the first character of the
/// lowercased display name, which stays exact under any database
/// collation. `mm_metadata_collection` is a small table, so a plain
/// scan is fine and no index is added.
async fn metadata_collection_count(pool: &PgPool, starts_with: &str) -> Result<i64, sqlx::Error> {
    let first_char = starts_with.to_ascii_lowercase();
    sqlx::query_scalar(
        r#"
        select count(*)::bigint
          from mm_metadata_collection
         where (
            $1 = ''
            or (
                $1 = '#'
                and left(lower(case
                    when jsonb_typeof(mm_metadata_collection_name) = 'object'
                    then coalesce(mm_metadata_collection_name->>'name', '')
                    else coalesce(mm_metadata_collection_name #>> '{}', '')
                end), 1) !~ '^[a-z0-9]'
            )
            or (
                $1 <> '#'
                and left(lower(case
                    when jsonb_typeof(mm_metadata_collection_name) = 'object'
                    then coalesce(mm_metadata_collection_name->>'name', '')
                    else coalesce(mm_metadata_collection_name #>> '{}', '')
                end), 1) = $2
            )
         )
        "#,
    )
    .bind(starts_with)
    .bind(&first_char)
    .fetch_one(pool)
    .await
}

async fn metadata_collection_read(
    pool: &PgPool,
    starts_with: &str,
    db_offset: i64,
    pagination_count: i64,
) -> Result<Vec<MetadataCollectionRow>, sqlx::Error> {
    let first_char = starts_with.to_ascii_lowercase();
    sqlx::query_as(
        r#"
        select mm_metadata_collection_guid,
               case
                    when jsonb_typeof(mm_metadata_collection_name) = 'object'
                    then coalesce(mm_metadata_collection_name->>'name', '')
                    else coalesce(mm_metadata_collection_name #>> '{}', '')
                end as mm_metadata_collection_name,
               mm_metadata_collection_imagelocal_json
          from mm_metadata_collection
         where (
            $1 = ''
            or (
                $1 = '#'
                and left(lower(case
                    when jsonb_typeof(mm_metadata_collection_name) = 'object'
                    then coalesce(mm_metadata_collection_name->>'name', '')
                    else coalesce(mm_metadata_collection_name #>> '{}', '')
                end), 1) !~ '^[a-z0-9]'
            )
            or (
                $1 <> '#'
                and left(lower(case
                    when jsonb_typeof(mm_metadata_collection_name) = 'object'
                    then coalesce(mm_metadata_collection_name->>'name', '')
                    else coalesce(mm_metadata_collection_name #>> '{}', '')
                end), 1) = $2
            )
         )
         order by mm_metadata_collection_name asc
         limit $3 offset $4
        "#,
    )
    .bind(starts_with)
    .bind(&first_char)
    .bind(pagination_count)
    .bind(db_offset)
    .fetch_all(pool)
    .await
}

pub async fn user_media_collection(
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
        let db_offset: i64 = (page * pagination_count) - pagination_count;
        let total_pages: i64 = match metadata_collection_count(
            &state.sqlx_pool_ro,
            &starts_with.clone().unwrap_or_default(),
        )
        .await
        {
            Ok(total) => total,
            Err(_) => {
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
        let pagination_html = mk_lib_common_pagination::mk_lib_common_paginate(
            total_pages,
            page,
            "/user/metadata/collection".to_string(),
            starts_with.as_deref(),
            pagination_count,
        )
        .await
        .unwrap_or_default();
        let collection_list = match metadata_collection_read(
            &state.sqlx_pool_ro,
            &starts_with.clone().unwrap_or_default(),
            db_offset,
            pagination_count,
        )
        .await
        {
            Ok(rows) => rows,
            Err(_) => {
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
        let template_data_exists = !collection_list.is_empty();
        let page_usize = page as usize;
        let template = TemplateMediaCollectionContext {
            template_data: &collection_list,
            template_data_exists: &template_data_exists,
            pagination_bar: &pagination_html,
            #[allow(dead_code)]
            page: &page_usize,
            page_title: Some("MediaKraken Collections".to_string()),
            current: starts_with,
            genre_filter: None,
            genre_filter_query: None,
            primary_language_filter: None,
            status_filter: None,
            base_path: "/user/metadata/collection".to_string(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

#[derive(sqlx::FromRow)]
struct MediaCollectionDetailRow {
    mm_metadata_collection_json: serde_json::Value,
    cover_path: String,
}

#[derive(Template)]
#[template(path = "bss_user/metadata/bss_user_metadata_movie_collection_detail.html")]
struct TemplateMediaCollectionDetailContext {
    template_data: serde_json::Value,
    template_data_exists: bool,
    page_title: Option<String>,
}

pub async fn user_media_collection_detail(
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
        let row = sqlx::query_as::<_, MediaCollectionDetailRow>(
            r#"select mm_metadata_collection_json,
                      COALESCE(mm_metadata_collection_imagelocal->>'Poster',
                               mm_metadata_collection_imagelocal->'Images'->>'Poster', '') as cover_path
               from mm_metadata_collection
               where mm_metadata_collection_guid = $1"#,
        )
        .bind(guid)
        .fetch_optional(&state.sqlx_pool_ro)
        .await;
        let template_data = match row {
            Ok(Some(row)) => crate::user::detail_map::collection(
                &row.mm_metadata_collection_json,
                &row.cover_path,
            ),
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    Html(String::from("Not found")).into_response(),
                );
            }
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")).into_response(),
                );
            }
        };
        let template = TemplateMediaCollectionDetailContext {
            template_data,
            template_data_exists: true,
            page_title: Some("MediaKraken Collection Detail".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

/*

@blueprint_user_media_collection.route('/user_media_movie_collection', methods=['GET', 'POST'])
@common_global.jinja_template.template('bss_user/metadata/bss_user_metadata_movie_collection.html')
@common_global.auth.login_required
pub async fn url_bp_user_metadata_movie_collection(request):
    """
    Display movie collection metadata
    """
    page, offset = common_pagination_bootstrap.com_pagination_page_calc(request)
    media = []
    db_connection = await request.app.db_pool.acquire()
    for row_data in await request.app.db_functions.db_collection_list(offset,
                                                                      int(request.ctx.session[
                                                                              'per_page']),
                                                                      request.ctx.session[
                                                                          'search_text'],
                                                                      db_connection):
        if 'Poster' in row_data['mm_metadata_collection_imagelocal_json']:
            media.append((row_data['mm_metadata_collection_guid'],
                          row_data['mm_metadata_collection_name'],
                          row_data['mm_metadata_collection_imagelocal_json']['Poster']))
        else:
            media.append((row_data['mm_metadata_collection_guid'],
                          row_data['mm_metadata_collection_name'], None))
    request.ctx.session['search_page'] = 'meta_movie_collection'
    pagination = common_pagination_bootstrap.com_pagination_boot_html(page,
                                                                      url='/user/user_media_movie_collection',
                                                                      item_count=await request.app.db_functions.db_collection_list_count(
                                                                          search_value=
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


@blueprint_user_media_collection.route('/user_media_movie_collection_detail/<guid>')
@common_global.jinja_template.template(
    'bss_user/metadata/bss_user_metadata_movie_collection_detail.html')
@common_global.auth.login_required
pub async fn url_bp_user_metadata_movie_collection_detail(request, guid):
    """
    Display movie collection metadata detail
    """
    db_connection = await request.app.db_pool.acquire()
    data_metadata = await request.app.db_functions.db_collection_read_by_guid(guid,
                                                                              db_connection=db_connection)
    await request.app.db_pool.release(db_connection)
    json_metadata = data_metadata['mm_metadata_collection_json']
    json_imagedata = data_metadata['mm_metadata_collection_imagelocal_json']
    # poster image
    try:
        if json_imagedata['Poster'] != None:
            data_poster_image = json_imagedata['Poster']
        else:
            data_poster_image = None
    except:
        data_poster_image = None
    # background image
    try:
        if json_imagedata['Backdrop'] != None:
            data_background_image = json_imagedata['Backdrop']
        else:
            data_background_image = None
    except:
        data_background_image = None
    return {
        'data_name': json_metadata['name'],
        'data_poster_image': data_poster_image,
        'data_background_image': data_background_image,
        'json_metadata': json_metadata,
    }

 */
