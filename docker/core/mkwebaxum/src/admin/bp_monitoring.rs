use crate::axum_custom_filters::filters;
use crate::mk_lib_database;
use askama::Template;
use axum::{
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use sqlx::postgres::PgPool;

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_monitoring.html")]
struct AdminMonitoringTemplate<'a> {
    template_error: &'a Option<String>,
    template_nodes: &'a Vec<mk_lib_k8s::resources::NodeResources>,
    template_usage_available: &'a bool,
    template_usage_error: &'a Option<String>,
    page_title: Option<String>,
    signed_in: bool,
}

/// Admin monitoring page: cluster node resources (role, capacity, requests,
/// live usage when metrics.k8s.io is present).
pub async fn admin_monitoring(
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
        let (nodes, error_message, usage_error) =
            match mk_lib_k8s::resources::mk_k8s_node_resources().await {
                Ok(report) => (report.nodes, None, report.usage_error),
                Err(err) => {
                    tracing::warn!(error = %err, "failed to read cluster node resources");
                    (
                        Vec::new(),
                        Some("Unable to query cluster node resources".to_string()),
                        None,
                    )
                }
            };
        if let Some(usage_error) = &usage_error {
            tracing::warn!(%usage_error, "live node usage unavailable");
        }

        let usage_available = nodes.iter().any(|node| node.cpu_usage.is_some());
        let template = AdminMonitoringTemplate {
            template_error: &error_message,
            template_nodes: &nodes,
            template_usage_available: &usage_available,
            template_usage_error: &usage_error,
            page_title: Some("MediaKraken Admin Monitoring".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap_or_default();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}
