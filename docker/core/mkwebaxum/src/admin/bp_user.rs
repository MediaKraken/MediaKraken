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
use serde::Deserialize;
use sqlx::postgres::PgPool;

// One row of the admin user page: the user itself plus two derived flags
// (`is_admin`/`is_active`), provided by the database library.
pub use mk_lib_database::mk_lib_database_user::DBAdminUserRow as AdminUserRow;

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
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
        let db_offset: i64 = (page.max(1) * pagination_count) - pagination_count;
        let total_pages: i64 = mk_lib_database::mk_lib_database_user::mk_lib_database_user_count(
            &state.sqlx_pool_ro,
            String::new(),
        )
        .await
        .unwrap();
        let pagination_html = user_preferences::paginate_for_user(
            &state.sqlx_pool_ro,
            current_user.id,
            total_pages,
            page,
            "/admin/user".to_string(),
            None,
            pagination_count,
        )
        .await
        .unwrap();
        let user_list =
            match mk_lib_database::mk_lib_database_user::mk_lib_database_admin_user_list(
                &state.sqlx_pool_ro,
                db_offset,
                pagination_count,
            )
            .await
            {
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
    let row = match mk_lib_database::mk_lib_database_user::mk_lib_database_admin_user_by_id(
        &state.sqlx_pool_ro,
        user_id,
    )
    .await
    {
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
    let row = match mk_lib_database::mk_lib_database_user::mk_lib_database_admin_user_by_id(
        &state.sqlx_pool_ro,
        user_id,
    )
    .await
    {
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
    let taken = match mk_lib_database::mk_lib_database_user::mk_lib_database_user_username_taken(
        &state.sqlx_pool_ro,
        username,
        user_id,
    )
    .await
    {
        Ok(taken) => taken,
        Err(error) => {
            tracing::error!(%error, user_id, "admin user uniqueness check failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html(String::from("Internal server error")).into_response(),
            )
                .into_response();
        }
    };
    if taken {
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
        let admin_count =
            match mk_lib_database::mk_lib_database_user::mk_lib_database_admin_user_admin_count(
                &state.sqlx_pool_ro,
            )
            .await
            {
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
        mk_lib_database::mk_lib_database_user::mk_lib_database_user_update_with_password(
            &state.sqlx_pool_rw,
            user_id,
            username,
            &email_opt,
            password,
        )
        .await
    } else {
        mk_lib_database::mk_lib_database_user::mk_lib_database_user_update(
            &state.sqlx_pool_rw,
            user_id,
            username,
            &email_opt,
        )
        .await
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
            mk_lib_database::mk_lib_database_user::mk_lib_database_user_remove_admin(
                &state.sqlx_pool_rw,
                user_id,
            )
            .await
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

    let row = match mk_lib_database::mk_lib_database_user::mk_lib_database_admin_user_by_id(
        &state.sqlx_pool_ro,
        user_id,
    )
    .await
    {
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
        let admin_count =
            match mk_lib_database::mk_lib_database_user::mk_lib_database_admin_user_admin_count(
                &state.sqlx_pool_ro,
            )
            .await
            {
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
