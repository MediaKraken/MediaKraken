//! Admin performance page: PostgreSQL query performance views.
//!
//! `GET /admin/performance` renders two sections:
//! - Currently running statements: the live active queries from
//!   `pg_stat_activity` (client backends only, the querying backend
//!   excluded).
//! - Top slowest queries: the 50 highest average-execution-time entries
//!   of `pg_stat_statements` for the current database, with a reset
//!   button. `pg_stat_statements` is per-database and schema-agnostic, so
//!   the table covers every schema of mkdatabase (public, musicbrainz,
//!   mediakraken, cover_art_archive, ...) in one list.
//!
//! Both sections run on the admin (superuser) pool when the deployment
//! provides POSTGRES_USER_ADMIN/POSTGRES_PASSWORD_ADMIN (the cluster
//! deployment does): a non-superuser only sees its own role's backends in
//! `pg_stat_activity`, and `pg_stat_statements_reset()` requires
//! superuser. The slowest-queries view itself is readable by any role
//! (the extension grants SELECT to PUBLIC), so without the admin
//! credentials the page still works, degraded to the application role's
//! own backends.
//!
//! Stats and activity are per PostgreSQL instance: the page reads and
//! resets through the rw pooler, i.e. the cluster writer. Queries served
//! by the read replicas accumulate in each replica's own stats file.
//!
//! `pg_stat_statements` must be installed in the database: the CNPG
//! cluster preloads it (`shared_preload_libraries`, see
//! k8s/environment/config/cloudnative.yml) and the mkinit admin setup
//! creates the extension. When it is missing the page still renders the
//! running-statements section and shows a banner where the stats table
//! would be. The view and the reset function are referenced through the
//! extension's schema as recorded in `pg_extension` (mkinit installs it
//! into pg_catalog; a hand-created one stays wherever its CREATE
//! EXTENSION ran, which the hardcoded schema would miss).
//!
//! `POST /admin/performance/reset` calls `pg_stat_statements_reset()`
//! (resets the whole cluster-wide stats file, the standard behaviour) and
//! redirects back to the page. It is a plain form post; the same-origin
//! middleware covers CSRF like the other state-changing admin routes.

use crate::AppState;
use crate::mk_lib_database;
use askama::Template;
use axum::{
    extract::State,
    http::{Method, StatusCode},
    response::{Html, IntoResponse, Redirect},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use sqlx::{FromRow, postgres::PgPool};

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
}

/// How many slowest queries the page shows.
const SLOW_QUERY_LIMIT: i64 = 50;

/// Pool the page reads with: the admin (superuser) pool when configured,
/// the application ro pool otherwise. The superuser sees every role's
/// backends in `pg_stat_activity`; a non-superuser only sees its own
/// role's.
fn read_pool(state: &AppState) -> &PgPool {
    state
        .sqlx_pool_admin
        .as_ref()
        .unwrap_or(&state.sqlx_pool_ro)
}

/// Pool the reset runs on: the admin (superuser) pool when configured, the
/// application rw pool otherwise. `pg_stat_statements_reset()` requires
/// superuser rights the application role does not have. Reads and reset
/// share the admin pool so the counters the page shows are the counters
/// the button clears (stats are per instance).
fn reset_pool(state: &AppState) -> &PgPool {
    state
        .sqlx_pool_admin
        .as_ref()
        .unwrap_or(&state.sqlx_pool_rw)
}

/// One active `pg_stat_activity` row, as queried (every column is
/// COALESCEd to a non-null value in SQL).
#[derive(Debug, FromRow)]
struct RunningStatementRow {
    pid: i32,
    usename: String,
    application_name: String,
    wait_event: String,
    runtime_seconds: f64,
    query: String,
}

/// One running statement for the template, with the runtime pre-formatted
/// into a display string.
struct TemplateRunningStatement {
    pid: i32,
    user: String,
    application: String,
    wait: String,
    runtime: String,
    query: String,
}

/// One `pg_stat_statements` row for the template. Execution times are
/// milliseconds (COALESCEd to 0 in SQL, so plain floats).
#[derive(Debug, FromRow)]
struct TemplateSlowQuery {
    query: String,
    calls: i64,
    mean_exec_time: f64,
    total_exec_time: f64,
    max_exec_time: f64,
    rows: i64,
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_performance.html")]
struct AdminPerformanceTemplate<'a> {
    /// Whether the pg_stat_statements extension is installed; the slowest
    /// queries section shows a banner instead of the table when it is not.
    template_statements_extension: bool,
    template_running: &'a Vec<TemplateRunningStatement>,
    template_running_error: &'a Option<String>,
    template_slow: &'a Vec<TemplateSlowQuery>,
    template_slow_error: &'a Option<String>,
    page_title: Option<String>,
    signed_in: bool,
}

/// Format an elapsed-seconds value for display: one decimal under ten
/// seconds, then minutes+seconds, then hours+minutes.
fn format_runtime(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "NA".to_string();
    }
    if seconds < 10.0 {
        format!("{seconds:.1}s")
    } else if seconds < 3600.0 {
        let minutes = (seconds / 60.0).floor() as i64;
        let secs = seconds - (minutes as f64) * 60.0;
        format!("{minutes}m {secs:.0}s")
    } else {
        let hours = (seconds / 3600.0).floor() as i64;
        let minutes = ((seconds - (hours as f64) * 3600.0) / 60.0).floor() as i64;
        format!("{hours}h {minutes}m")
    }
}

/// The active client backends, longest-running first. `pg_stat_activity`
/// always exists, so this section never needs the extension.
async fn fetch_running_statements(
    pool: &PgPool,
) -> Result<Vec<TemplateRunningStatement>, sqlx::Error> {
    let rows: Vec<RunningStatementRow> = sqlx::query_as(
        r#"SELECT pid,
                  COALESCE(usename, '') AS usename,
                  COALESCE(application_name, '') AS application_name,
                  COALESCE(NULLIF(concat_ws(': ', wait_event_type, wait_event), ''), 'CPU')
                      AS wait_event,
                  COALESCE(EXTRACT(EPOCH FROM (now() - query_start)), 0)::float8
                      AS runtime_seconds,
                  COALESCE(query, '') AS query
             FROM pg_stat_activity
            WHERE state = 'active'
              AND backend_type = 'client backend'
              AND pid <> pg_backend_pid()
              AND query <> ''
            ORDER BY query_start"#,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| TemplateRunningStatement {
            pid: row.pid,
            user: row.usename,
            application: row.application_name,
            wait: row.wait_event,
            runtime: format_runtime(row.runtime_seconds),
            query: row.query,
        })
        .collect())
}

/// The schema the pg_stat_statements extension is installed in, resolved
/// from the catalogs. The view (and the reset function) live wherever the
/// extension's CREATE EXTENSION ran: the mkinit admin setup installs it
/// into pg_catalog, but an extension created by hand or by an older setup
/// stays in its original schema, and CREATE EXTENSION IF NOT EXISTS does
/// not move it — a hardcoded pg_catalog reference fails on exactly that.
/// None when the extension is not installed.
async fn pg_stat_statements_schema(pool: &PgPool) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        r#"SELECT n.nspname
             FROM pg_extension e
             JOIN pg_namespace n ON n.oid = e.extnamespace
            WHERE e.extname = 'pg_stat_statements'"#,
    )
    .fetch_optional(pool)
    .await
}

/// The 50 highest average-execution-time statements of the current
/// database. `pg_stat_statements` tracks the whole database regardless of
/// schema, so queries against every schema (public, musicbrainz,
/// mediakraken, cover_art_archive, ...) land in this one list. Only
/// called once the extension check has passed; a failure here (e.g. a
/// half-installed extension) degrades to the section's error note.
async fn fetch_slow_queries(pool: &PgPool) -> Result<Vec<TemplateSlowQuery>, sqlx::Error> {
    let Some(schema) = pg_stat_statements_schema(pool).await? else {
        return Ok(Vec::new());
    };
    // The schema name is an identifier from the system catalogs (never
    // client input); doubling embedded quotes makes it safe to embed.
    // Identifiers cannot be bind parameters, so this is the one place the
    // SQL is assembled at runtime.
    let schema = schema.replace('"', "\"\"");
    let sql = format!(
        r#"SELECT query,
                  calls,
                  COALESCE(mean_exec_time, 0)::float8 AS mean_exec_time,
                  COALESCE(total_exec_time, 0)::float8 AS total_exec_time,
                  COALESCE(max_exec_time, 0)::float8 AS max_exec_time,
                  rows
             FROM "{schema}".pg_stat_statements
            WHERE dbid = (SELECT oid FROM pg_database WHERE datname = current_database())
            ORDER BY mean_exec_time DESC
            LIMIT $1"#,
    );
    let rows = sqlx::query_as::<_, TemplateSlowQuery>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(SLOW_QUERY_LIMIT)
        .fetch_all(pool)
        .await?;
    Ok(rows)
}

pub async fn admin_performance(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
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
        let reply_html = template.render().unwrap_or_default();
        (StatusCode::FORBIDDEN, Html(reply_html).into_response())
    } else {
        // The extension check gates the stats table; a failing check (or a
        // missing extension) renders the banner instead of erroring the
        // whole page.
        let statements_extension: bool = sqlx::query_scalar::<_, i64>(
            r#"SELECT count(*) FROM pg_extension WHERE extname = 'pg_stat_statements'"#,
        )
        .fetch_one(read_pool(&state))
        .await
        .map(|count| count > 0)
        .unwrap_or(false);

        let (template_running, template_running_error) =
            match fetch_running_statements(read_pool(&state)).await {
                Ok(rows) => (rows, None),
                Err(error) => {
                    tracing::error!(%error, "performance: running statements query failed");
                    (
                        Vec::new(),
                        Some("Unable to read pg_stat_activity".to_string()),
                    )
                }
            };

        let (template_slow, template_slow_error) = if !statements_extension {
            (Vec::new(), None)
        } else {
            match fetch_slow_queries(read_pool(&state)).await {
                Ok(rows) => (rows, None),
                Err(error) => {
                    tracing::error!(%error, "performance: pg_stat_statements query failed");
                    (
                        Vec::new(),
                        Some("Unable to read pg_stat_statements".to_string()),
                    )
                }
            }
        };

        let template = AdminPerformanceTemplate {
            template_statements_extension: statements_extension,
            template_running: &template_running,
            template_running_error: &template_running_error,
            template_slow: &template_slow,
            template_slow_error: &template_slow_error,
            page_title: Some("MediaKraken Admin Performance".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap_or_default();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

/// Reset the pg_stat_statements counters and go back to the page. The
/// reset covers the whole cluster-wide stats file (the standard
/// `pg_stat_statements_reset()` behaviour); a failing reset (e.g. missing
/// extension) is logged and the redirect still happens — the page then
/// shows its banner.
pub async fn admin_performance_reset(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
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
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    // Same schema resolution as the stats table: the reset function lives
    // in the extension's schema, which is not necessarily on the
    // connection's search_path. An unresolvable schema (or a missing
    // extension) falls back to the unqualified call, which fails the same
    // way it always did: logged, and the redirect still happens.
    let reset_sql = match pg_stat_statements_schema(reset_pool(&state)).await {
        Ok(Some(schema)) => {
            let schema = schema.replace('"', "\"\"");
            format!("SELECT \"{schema}\".pg_stat_statements_reset()")
        }
        _ => "SELECT pg_stat_statements_reset()".to_string(),
    };
    if let Err(error) = sqlx::query(sqlx::AssertSqlSafe(reset_sql.as_str()))
        .execute(reset_pool(&state))
        .await
    {
        tracing::error!(%error, "performance: pg_stat_statements_reset failed");
    }
    Redirect::to("/admin/performance").into_response()
}
