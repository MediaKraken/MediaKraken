use crate::AppState;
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
use chrono::{DateTime, Utc};
use mk_lib_common::mk_lib_common_pagination;
use serde::Deserialize;
use sqlx::FromRow;
use sqlx::postgres::PgPool;

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
}

/// One row of the admin user page: the user itself plus two derived flags.
/// - `is_admin`: holds the `Admin::View` token in mm_axum_user_permissions.
/// - `is_active`: has an unexpired mm_session row for this user (signed in).
#[derive(Debug, FromRow)]
pub struct AdminUserRow {
    pub id: i64,
    pub anonymous: bool,
    pub username: String,
    pub email: Option<String>,
    pub last_signin: Option<DateTime<Utc>>,
    pub last_signoff: Option<DateTime<Utc>>,
    pub is_admin: bool,
    pub is_active: bool,
}

// The session JSON in mm_session is written by axum_session (serde_json), so
// it is always valid jsonb; the authenticated user id lives under
// `data.user_auth_session_id` (the default AuthConfig session_id key used in
// main.rs).
const ADMIN_USER_LIST_SQL: &str = r#"
    select u.id, u.anonymous, u.username, u.email, u.last_signin, u.last_signoff,
        exists (select 1 from mm_axum_user_permissions p
                where p.user_id = u.id and p.token = 'Admin::View') as is_admin,
        exists (select 1 from mm_session s
                where s.expires > extract(epoch from now())::bigint
                  and s.session::jsonb -> 'data' ->> 'user_auth_session_id' = u.id::text) as is_active
    from mm_axum_users u
    order by lower(u.username)
    offset $1 limit $2
"#;

const ADMIN_USER_ONE_SQL: &str = r#"
    select u.id, u.anonymous, u.username, u.email, u.last_signin, u.last_signoff,
        exists (select 1 from mm_axum_user_permissions p
                where p.user_id = u.id and p.token = 'Admin::View') as is_admin,
        exists (select 1 from mm_session s
                where s.expires > extract(epoch from now())::bigint
                  and s.session::jsonb -> 'data' ->> 'user_auth_session_id' = u.id::text) as is_active
    from mm_axum_users u
    where u.id = $1
"#;

async fn admin_user_read_rows(
    pool: &PgPool,
    offset: i64,
    limit: i64,
) -> Result<Vec<AdminUserRow>, sqlx::Error> {
    sqlx::query_as(ADMIN_USER_LIST_SQL)
        .bind(offset)
        .bind(limit)
        .fetch_all(pool)
        .await
}

async fn admin_user_read_one(
    pool: &PgPool,
    user_id: i64,
) -> Result<Option<AdminUserRow>, sqlx::Error> {
    sqlx::query_as(ADMIN_USER_ONE_SQL)
        .bind(user_id)
        .fetch_optional(pool)
        .await
}

async fn admin_user_count_admins(pool: &PgPool) -> Result<i64, sqlx::Error> {
    let (count,): (i64,) = sqlx::query_as(
        r#"select count(*) from mm_axum_user_permissions p
           join mm_axum_users u on u.id = p.user_id
           where p.token = 'Admin::View'"#,
    )
    .fetch_one(pool)
    .await?;
    Ok(count)
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_user.html")]
struct TemplateAdminUserContext<'a> {
    template_data: &'a Vec<AdminUserRow>,
    pagination_bar: &'a String,
    page: &'a usize,
    page_title: Option<String>,
    signed_in: bool,
}

pub async fn admin_user(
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
        let db_offset: i64 = (page * pagination_count) - pagination_count;
        let total_pages: i64 = mk_lib_database::mk_lib_database_user::mk_lib_database_user_count(
            &state.sqlx_pool_ro,
            String::new(),
        )
        .await
        .unwrap();
        let pagination_html = mk_lib_common_pagination::mk_lib_common_paginate(
            total_pages,
            page,
            "/admin/user".to_string(),
            None,
            pagination_count,
        )
        .await
        .unwrap();
        let user_list =
            match admin_user_read_rows(&state.sqlx_pool_ro, db_offset, pagination_count).await {
                Ok(rows) => rows,
                Err(error) => {
                    tracing::error!(%error, "admin user list query failed");
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Html(String::from("Internal server error")).into_response(),
                    );
                }
            };
        let page_usize = page as usize;
        let template = TemplateAdminUserContext {
            template_data: &user_list,
            pagination_bar: &pagination_html,
            page: &page_usize,
            page_title: Some("MediaKraken Admin User".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_user_detail.html")]
struct TemplateAdminUserDetailContext {
    page_title: Option<String>,
    signed_in: bool,
}

pub async fn admin_user_detail(
    State(_state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(_guid): Path<uuid::Uuid>,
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
        let template = TemplateAdminUserDetailContext {
            page_title: Some("MediaKraken Admin User".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_user_edit.html")]
struct TemplateAdminUserEditContext<'a> {
    template_user: &'a AdminUserRow,
    template_error: Option<String>,
    page_title: Option<String>,
    signed_in: bool,
}

pub async fn admin_user_edit(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(user_id): Path<i64>,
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
        return (StatusCode::FORBIDDEN, Html(reply_html).into_response());
    }
    let row = match admin_user_read_one(&state.sqlx_pool_ro, user_id).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            let template = TemplateError403Context {
                is_admin: true,
                signed_in: current_user.is_authenticated(),
            };
            let reply_html = template.render().unwrap();
            return (StatusCode::NOT_FOUND, Html(reply_html).into_response());
        }
        Err(error) => {
            tracing::error!(%error, user_id, "admin user edit load failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html(String::from("Internal server error")).into_response(),
            );
        }
    };
    let template = TemplateAdminUserEditContext {
        template_user: &row,
        template_error: None,
        page_title: Some("MediaKraken Admin User Edit".to_string()),
        signed_in: current_user.is_authenticated(),
    };
    let reply_html = template.render().unwrap();
    (StatusCode::OK, Html(reply_html).into_response())
}

#[derive(Deserialize)]
pub struct AdminUserEditForm {
    pub username: String,
    pub email: String,
    // Optional password change; empty means keep the current password.
    pub new_password: Option<String>,
    // Checkbox: absent when unchecked, so it deserializes to None.
    pub is_admin: Option<bool>,
}

pub async fn admin_user_edit_post(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(user_id): Path<i64>,
    Form(input): Form<AdminUserEditForm>,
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

    // Load the target user first so we can re-render the form on validation errors.
    let row = match admin_user_read_one(&state.sqlx_pool_ro, user_id).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            let template = TemplateError403Context {
                is_admin: true,
                signed_in: current_user.is_authenticated(),
            };
            let reply_html = template.render().unwrap();
            return (StatusCode::NOT_FOUND, Html(reply_html).into_response()).into_response();
        }
        Err(error) => {
            tracing::error!(%error, user_id, "admin user edit load failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html(String::from("Internal server error")).into_response(),
            )
                .into_response();
        }
    };

    let edit_form_error =
        |row: &AdminUserRow, message: String| -> (StatusCode, axum::response::Response) {
            let template = TemplateAdminUserEditContext {
                template_user: row,
                template_error: Some(message),
                page_title: Some("MediaKraken Admin User Edit".to_string()),
                signed_in: current_user.is_authenticated(),
            };
            let reply_html = template.render().unwrap();
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Html(reply_html).into_response(),
            )
        };

    let username = input.username.trim();
    if username.is_empty() {
        return edit_form_error(&row, String::from("Username is required.")).into_response();
    }
    // Username must stay unique across the other users.
    let taken: (bool,) = match sqlx::query_as(
        "select exists(select 1 from mm_axum_users where username = $1 and id <> $2)",
    )
    .bind(username)
    .bind(user_id)
    .fetch_one(&state.sqlx_pool_ro)
    .await
    {
        Ok(row) => row,
        Err(error) => {
            tracing::error!(%error, user_id, "admin user uniqueness check failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html(String::from("Internal server error")).into_response(),
            )
                .into_response();
        }
    };
    if taken.0 {
        return edit_form_error(&row, String::from("Username is already taken.")).into_response();
    }

    let email = input.email.trim();
    let email_opt: Option<String> = if email.is_empty() {
        None
    } else {
        Some(email.to_string())
    };
    let new_password = input
        .new_password
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let want_admin = input.is_admin.unwrap_or(false);

    // Never allow demoting the last remaining admin.
    if !want_admin && row.is_admin {
        let admin_count = match admin_user_count_admins(&state.sqlx_pool_ro).await {
            Ok(count) => count,
            Err(error) => {
                tracing::error!(%error, user_id, "admin user admin count failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")).into_response(),
                )
                    .into_response();
            }
        };
        if admin_count <= 1 {
            return edit_form_error(
                &row,
                String::from("Cannot remove admin from the last remaining admin."),
            )
            .into_response();
        }
    }

    if let Err(error) = if let Some(password) = &new_password {
        sqlx::query(
            r#"update mm_axum_users
               set username = $1, email = $2, password = crypt($3, gen_salt('bf', 10))
               where id = $4"#,
        )
        .bind(username)
        .bind(&email_opt)
        .bind(password)
        .bind(user_id)
        .execute(&state.sqlx_pool_rw)
        .await
        .map(|_| ())
    } else {
        sqlx::query(r#"update mm_axum_users set username = $1, email = $2 where id = $3"#)
            .bind(username)
            .bind(&email_opt)
            .bind(user_id)
            .execute(&state.sqlx_pool_rw)
            .await
            .map(|_| ())
    } {
        tracing::error!(%error, user_id, "admin user update failed");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Html(String::from("Internal server error")).into_response(),
        )
            .into_response();
    }

    // Apply the admin toggle only when it changed.
    if want_admin != row.is_admin {
        let result = if want_admin {
            mk_lib_database::mk_lib_database_user::mk_lib_database_user_set_admin(
                &state.sqlx_pool_rw,
                user_id,
            )
            .await
        } else {
            sqlx::query(
                "delete from mm_axum_user_permissions where user_id = $1 and token = 'Admin::View'",
            )
            .bind(user_id)
            .execute(&state.sqlx_pool_rw)
            .await
            .map(|_| ())
        };
        if let Err(error) = result {
            tracing::error!(%error, user_id, want_admin, "admin user permission update failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html(String::from("Internal server error")).into_response(),
            )
                .into_response();
        }
    }

    tracing::info!(
        user_id,
        username,
        is_admin = want_admin,
        "admin user updated"
    );
    Redirect::to("/admin/user/1").into_response()
}

pub async fn admin_user_delete(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(user_id): Path<i64>,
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

    let row = match admin_user_read_one(&state.sqlx_pool_ro, user_id).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            let template = TemplateError403Context {
                is_admin: true,
                signed_in: current_user.is_authenticated(),
            };
            let reply_html = template.render().unwrap();
            return (StatusCode::NOT_FOUND, Html(reply_html).into_response()).into_response();
        }
        Err(error) => {
            tracing::error!(%error, user_id, "admin user delete load failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html(String::from("Internal server error")).into_response(),
            )
                .into_response();
        }
    };

    // Guard rails: never let an admin lock themselves out.
    if row.id == current_user.id {
        return (
            StatusCode::FORBIDDEN,
            Html(String::from("Cannot delete your own account.")).into_response(),
        )
            .into_response();
    }
    if row.anonymous {
        return (
            StatusCode::FORBIDDEN,
            Html(String::from("Cannot delete the anonymous user.")).into_response(),
        )
            .into_response();
    }
    if row.is_admin {
        let admin_count = match admin_user_count_admins(&state.sqlx_pool_ro).await {
            Ok(count) => count,
            Err(error) => {
                tracing::error!(%error, user_id, "admin user admin count failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")).into_response(),
                )
                    .into_response();
            }
        };
        if admin_count <= 1 {
            return (
                StatusCode::FORBIDDEN,
                Html(String::from("Cannot delete the last remaining admin.")).into_response(),
            )
                .into_response();
        }
    }

    if let Err(error) = mk_lib_database::mk_lib_database_user::mk_lib_database_user_delete(
        &state.sqlx_pool_rw,
        user_id,
    )
    .await
    {
        tracing::error!(%error, user_id, "admin user delete failed");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Html(String::from("Internal server error")).into_response(),
        )
            .into_response();
    }

    tracing::info!(user_id, "admin user deleted");
    Redirect::to("/admin/user/1").into_response()
}
