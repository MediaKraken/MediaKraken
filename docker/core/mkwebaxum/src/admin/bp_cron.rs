use crate::AppState;
use crate::axum_custom_filters::filters;
use crate::mk_lib_database;
use askama::Template;
use axum::{
    extract::{Form, Path, State},
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use serde::Deserialize;
use sqlx::postgres::PgPool;

const ALLOWED_CRON_SCHEDULE_TYPES: [&str; 4] = ["Week(s)", "Day(s)", "Hour(s)", "Minute(s)"];

/// A manually triggered housekeeping script.
///
/// Housekeeping scripts are static and are intentionally not populated from
/// the database. Add new entries to `HOUSEKEEPING_SCRIPTS`.
struct HousekeepingScript {
    name: &'static str,
    description: &'static str,
    queue_name: &'static str,
    payload: &'static str,
}

const HOUSEKEEPING_SCRIPTS: &[HousekeepingScript] = &[];

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_cron.html")]
struct TemplateCronContext<'a> {
    template_data: &'a Vec<mk_lib_database::mk_lib_database_cron::DBCronList>,
    template_data_exists: &'a bool,
    housekeeping_data: &'a [HousekeepingScript],
    housekeeping_exists: &'a bool,
    page_title: Option<String>,
    signed_in: bool,
}

#[derive(Deserialize)]
pub struct CronUpdateInput {
    guid: uuid::Uuid,
    name: String,
    description: String,
    enabled: Option<String>,
    schedule_type: String,
    schedule_time: i16,
    cron_json: String,
}

fn validate_cron_update(
    input_data: &CronUpdateInput,
) -> Result<(String, String, bool, String, i16, serde_json::Value), &'static str> {
    let cron_name = input_data.name.trim();
    if cron_name.is_empty() {
        return Err("Cron name is required.");
    }

    let schedule_type = input_data.schedule_type.trim();
    if !ALLOWED_CRON_SCHEDULE_TYPES.contains(&schedule_type) {
        return Err("Invalid schedule type.");
    }

    if input_data.schedule_time < 1 {
        return Err("Schedule time must be at least 1.");
    }

    let cron_json: serde_json::Value = serde_json::from_str(input_data.cron_json.trim())
        .map_err(|_| "Cron JSON must be valid JSON.")?;

    if cron_json
        .get("route_key")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .is_none()
    {
        return Err("Cron JSON must include a non-empty route_key.");
    }

    Ok((
        cron_name.to_string(),
        input_data.description.trim().to_string(),
        input_data.enabled.is_some(),
        schedule_type.to_string(),
        input_data.schedule_time,
        cron_json,
    ))
}

async fn user_can_view_admin_cron(
    method: &Method,
    auth: &AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
) -> bool {
    let current_user = auth.current_user.clone().unwrap_or_default();
    Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::GET, Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("Admin::View")]))
    .validate(&current_user, method, None)
    .await
}

pub async fn admin_cron(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !user_can_view_admin_cron(&method, &auth).await {
        let template = TemplateError403Context {
            is_admin: true,
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::FORBIDDEN, Html(reply_html).into_response())
    } else {
        let cron_list = mk_lib_database::mk_lib_database_cron::mk_lib_database_cron_service_read(
            &state.sqlx_pool_ro,
        )
        .await
        .unwrap();
        let cron_data = !cron_list.is_empty();
        let housekeeping_data = HOUSEKEEPING_SCRIPTS;
        let housekeeping_data_exists = !housekeeping_data.is_empty();
        let template = TemplateCronContext {
            template_data: &cron_list,
            template_data_exists: &cron_data,
            housekeeping_data,
            housekeeping_exists: &housekeeping_data_exists,
            page_title: Some("MediaKraken Admin Cron".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

pub async fn admin_cron_run(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(guid): Path<uuid::Uuid>,
) -> impl IntoResponse {
    if !user_can_view_admin_cron(&method, &auth).await {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let row_data = match mk_lib_database::mk_lib_database_cron::mk_lib_database_cron_service_json(
        &state.sqlx_pool_rw,
        guid,
    )
    .await
    {
        Ok(value) => value,
        Err(error) => {
            tracing::error!(%error, cron_uuid = %guid, "cron run: job lookup failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Unable to load the cron job.",
            )
                .into_response();
        }
    };
    // The queue routing key lives in the job's JSON; a row without one is a
    // misconfiguration, not something to panic over (the release profile
    // builds with panic=abort, so an unwrap here would take the whole
    // process down).
    let Some(route_key) = row_data["route_key"]
        .as_str()
        .filter(|value| !value.is_empty())
    else {
        tracing::error!(cron_uuid = %guid, "cron run: job JSON has no route_key");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cron job is misconfigured (no route_key).",
        )
            .into_response();
    };
    let (rabbit_connection, rabbit_channel) =
        match mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_connect("mkwebapp").await {
            Ok(value) => value,
            Err(error) => {
                tracing::error!(%error, "cron run: queue connection failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unable to connect to the message queue.",
                )
                    .into_response();
            }
        };
    // Collapse the publish result before the next await: the error type
    // (Box<dyn std::error::Error>) is not Send and must not live across it.
    let publish_ok = matches!(
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_publish_with_retry(
            &rabbit_connection,
            route_key,
            row_data.to_string(),
        )
        .await,
        Ok(())
    );
    let _ =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_close(rabbit_channel, rabbit_connection).await;
    if !publish_ok {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to queue the cron job.",
        )
            .into_response();
    }
    if let Err(error) = mk_lib_database::mk_lib_database_cron::mk_lib_database_cron_time_update(
        &state.sqlx_pool_rw,
        guid,
    )
    .await
    {
        // The job already ran; failing to stamp the last-run time is worth
        // a log line, not a 500 for the admin who just triggered it.
        tracing::error!(%error, cron_uuid = %guid, "cron run: last-run update failed");
    }
    // The cron page triggers this via fetch and reloads on success.
    StatusCode::NO_CONTENT.into_response()
}

pub async fn admin_housekeeping_run(
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(script_name): Path<String>,
) -> impl IntoResponse {
    if !user_can_view_admin_cron(&method, &auth).await {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }

    let script = match HOUSEKEEPING_SCRIPTS
        .iter()
        .find(|item| item.name == script_name.as_str())
    {
        Some(item) => item,
        None => return (StatusCode::NOT_FOUND, "Housekeeping script not found.").into_response(),
    };

    let (rabbit_connection, rabbit_channel) =
        match mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_connect("mkwebapp").await {
            Ok(connection) => connection,
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unable to connect to the message queue.",
                )
                    .into_response();
            }
        };

    // Collapse the publish result before the next await: the error type
    // (Box<dyn std::error::Error>) is not Send and must not live across it.
    let publish_ok = matches!(
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_publish_with_retry(
            &rabbit_connection,
            script.queue_name,
            script.payload.to_string(),
        )
        .await,
        Ok(())
    );

    let _ =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_close(rabbit_channel, rabbit_connection).await;

    if publish_ok {
        // The cron page triggers this via fetch and reloads on success.
        StatusCode::NO_CONTENT.into_response()
    } else {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to queue the housekeeping script.",
        )
            .into_response()
    }
}

pub async fn admin_cron_update(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Form(input_data): Form<CronUpdateInput>,
) -> impl IntoResponse {
    if !user_can_view_admin_cron(&method, &auth).await {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }

    let (cron_name, cron_description, cron_enabled, schedule_type, schedule_time, cron_json) =
        match validate_cron_update(&input_data) {
            Ok(validated) => validated,
            Err(message) => return (StatusCode::BAD_REQUEST, message).into_response(),
        };

    let update_result = mk_lib_database::mk_lib_database_cron::mk_lib_database_cron_update(
        &state.sqlx_pool_rw,
        &cron_name,
        &cron_description,
        cron_enabled,
        &schedule_type,
        schedule_time,
        &cron_json,
        input_data.guid,
    )
    .await;

    match update_result {
        Ok(1) => StatusCode::NO_CONTENT.into_response(),
        Ok(_) => (StatusCode::NOT_FOUND, "Cron entry not found.").into_response(),
        Err(error) => {
            tracing::error!(%error, cron_uuid = ?input_data.guid, "cron update failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Unable to update cron entry.",
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cron page embeds each job's JSON in a
    /// `<script type="application/json">` block. A job whose JSON contains
    /// `</script>` must not be able to terminate that block and inject
    /// markup: `json_script_safe` escapes `<`, `>` and `&` as `\uXXXX`
    /// sequences, which JSON.parse decodes back transparently.
    #[test]
    fn cron_json_cannot_break_out_of_script_block() {
        let hostile = serde_json::json!({
            "route_key": "</script><script>alert('pwned')</script>"
        });
        let true_exists = true;
        let false_exists = false;
        let cron_list = vec![mk_lib_database::mk_lib_database_cron::DBCronList {
            mm_cron_guid: uuid::Uuid::now_v7(),
            mm_cron_name: "hostile".to_string(),
            mm_cron_description: String::new(),
            mm_cron_enabled: true,
            mm_cron_schedule_type: "Hour(s)".to_string(),
            mm_cron_schedule_time: 1,
            mm_cron_last_run: None,
            mm_cron_json: hostile,
        }];
        let template = TemplateCronContext {
            template_data: &cron_list,
            template_data_exists: &true_exists,
            housekeeping_data: HOUSEKEEPING_SCRIPTS,
            housekeeping_exists: &false_exists,
            page_title: None,
            signed_in: true,
        };
        let html = template.render().unwrap();
        // The injected script tag must not survive as raw markup...
        assert!(!html.contains("<script>alert"));
        // ...it only appears in JSON-escaped form inside the data block.
        assert!(html.contains("\\u003c/script\\u003e"));
        // The data block's own closing tag is still present (exactly one
        // per embedded script element, never an injected one).
        assert!(html.contains("</script>"));
    }
}
