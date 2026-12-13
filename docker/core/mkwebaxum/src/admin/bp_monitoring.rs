use crate::axum_custom_filters::filters;
use crate::mk_lib_database;
use askama::Template;
use axum::{
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use reqwest::Client;
use serde::Deserialize;
use sqlx::postgres::PgPool;
use std::env;
use std::fs;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_postgres::{Config, NoTls, SimpleQueryMessage};

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
}

// ---------------------------------------------------------------------------
// Monitoring page sources (RabbitMQ, CNPG, pgbouncer, Dragonfly)
// ---------------------------------------------------------------------------

const K8S_SERVICE_ACCOUNT_TOKEN_PATH: &str = "/var/run/secrets/kubernetes.io/serviceaccount/token";
const K8S_SERVICE_ACCOUNT_CA_PATH: &str = "/var/run/secrets/kubernetes.io/serviceaccount/ca.crt";
const K8S_API_SERVER: &str = "https://kubernetes.default.svc";
const DEFAULT_RABBIT_MGMT_URL: &str = "http://mkstack-rabbitmq-production.rabbitmq-system:15672";
const DEFAULT_CNPG_NAMESPACE: &str = "cnpg-system";
const DEFAULT_PGBOUNCER_RW_HOST: &str = "pgcluster-with-metrics-pgbouncer-rw.cnpg-system";
const DEFAULT_PGBOUNCER_RO_HOST: &str = "pgcluster-with-metrics-pgbouncer-ro.cnpg-system";
const DEFAULT_PGBOUNCER_PORT: &str = "6432";
const DEFAULT_PGBOUNCER_USER: &str = "pgbouncer";
const DEFAULT_DRAGONFLY_HOST: &str = "mkstack-dragonfly.dragonflydb";
const DEFAULT_DRAGONFLY_PORT: &str = "6379";
/// Per-source budget so one wedged dependency cannot stall the page.
const MONITOR_FETCH_TIMEOUT: Duration = Duration::from_secs(5);
/// Cap on rows rendered per pgbouncer SHOW table (Clients can hold
/// thousands of rows on a busy pooler).
const MAX_STAT_ROWS: usize = 100;

/// pgbouncer admin tables shown per pooler, in display order.
const PGBOUNCER_ADMIN_QUERIES: &[(&str, &str)] = &[
    ("Pools", "SHOW POOLS"),
    ("Stats", "SHOW STATS"),
    ("Clients", "SHOW CLIENTS"),
    ("Servers", "SHOW SERVERS"),
];

fn env_or(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_string())
}

/// One CloudNativePG pod as reported in the cluster CR status.
#[derive(Debug)]
struct TemplateCnpgPod {
    template_name: String,
    template_role: String,
    template_phase: String,
    template_ready: bool,
    template_lag: Option<String>,
}

/// One CloudNativePG cluster (the CR status view).
#[derive(Debug)]
struct TemplateCnpgCluster {
    template_name: String,
    template_phase: String,
    template_instances: u32,
    template_ready_instances: u32,
    template_primary: String,
    template_image: String,
    template_pods: Vec<TemplateCnpgPod>,
}

/// One pgbouncer admin table (SHOW POOLS / STATS / CLIENTS / SERVERS).
/// Rows are kept as raw text because pgbouncer column sets vary between
/// versions; the template renders them generically.
#[derive(Debug)]
struct TemplatePgbouncerTable {
    template_title: String,
    template_columns: Vec<String>,
    template_rows: Vec<Vec<String>>,
    template_truncated: usize,
}

/// The pgbouncer admin view for one pooler (rw or ro).
#[derive(Debug)]
struct TemplatePgbouncerPooler {
    template_name: String,
    template_tables: Vec<TemplatePgbouncerTable>,
    template_error: Option<String>,
}

/// RabbitMQ object totals from the management API /api/overview.
#[derive(Debug)]
struct TemplateRabbitOverview {
    template_node: String,
    template_queues: u64,
    template_exchanges: u64,
    template_connections: u64,
    template_channels: u64,
    template_consumers: u64,
}

/// One RabbitMQ queue row from the management API /api/queues.
#[derive(Debug)]
struct TemplateRabbitQueue {
    template_name: String,
    template_messages: u64,
    template_ready: u64,
    template_unacked: u64,
    template_consumers: u64,
    template_memory: u64,
    template_state: String,
}

/// One Dragonfly `INFO` section (# Server, # Clients, # Memory, ...).
#[derive(Debug)]
struct TemplateDragonflySection {
    template_title: String,
    template_entries: Vec<(String, String)>,
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_monitoring.html")]
struct AdminMonitoringTemplate<'a> {
    template_error: &'a Option<String>,
    template_nodes: &'a Vec<mk_lib_k8s::resources::NodeResources>,
    template_usage_available: &'a bool,
    template_usage_error: &'a Option<String>,
    template_cnpg: &'a Vec<TemplateCnpgCluster>,
    /// The CloudNativePG operator version (image tag of the operator
    /// pod), shown next to the section heading; `None` when it could
    /// not be read.
    template_cnpg_operator_version: &'a Option<String>,
    template_cnpg_error: &'a String,
    template_pgbouncer: &'a Vec<TemplatePgbouncerPooler>,
    template_rabbit_overview: &'a Option<TemplateRabbitOverview>,
    template_rabbit_queues: &'a Vec<TemplateRabbitQueue>,
    template_rabbit_error: &'a String,
    template_dragonfly: &'a Vec<TemplateDragonflySection>,
    template_dragonfly_error: &'a String,
    page_title: Option<String>,
    signed_in: bool,
}

/// Admin monitoring page: cluster node resources (role, capacity, requests,
/// live usage when metrics.k8s.io is present), plus live views of the
/// in-cluster services: the CNPG Postgres cluster, the CNPG pgbouncer
/// poolers, RabbitMQ queues, and Dragonfly. Each source degrades to a
/// per-section error note on failure.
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

        // The four service sources are independent: fetch them in parallel,
        // each with its own timeout, so one wedged dependency cannot stall
        // the page and a failure degrades to that section only.
        let (cnpg_result, pgbouncer_result, rabbit_result, dragonfly_result) = tokio::join!(
            with_monitor_timeout(fetch_cnpg_clusters()),
            with_monitor_timeout(fetch_pgbouncer_stats()),
            with_monitor_timeout(fetch_rabbit_stats()),
            with_monitor_timeout(fetch_dragonfly_info()),
        );
        let (cnpg_section, template_cnpg_error) = resolve_section(cnpg_result, "cnpg");
        let (template_cnpg, template_cnpg_operator_version) = cnpg_section;
        let template_pgbouncer = match pgbouncer_result {
            Ok(poolers) => poolers,
            Err(error) => {
                tracing::warn!(%error, "failed to read pgbouncer stats");
                Vec::new()
            }
        };
        let (rabbit_overview, rabbit_queues, template_rabbit_error) = match rabbit_result {
            Ok((overview, queues)) => (overview, queues, String::new()),
            Err(error) => {
                tracing::warn!(%error, "failed to read RabbitMQ stats");
                (None, Vec::new(), error)
            }
        };
        let (template_dragonfly, template_dragonfly_error) =
            resolve_section(dragonfly_result, "dragonfly");

        let usage_available = nodes.iter().any(|node| node.cpu_usage.is_some());
        let template = AdminMonitoringTemplate {
            template_error: &error_message,
            template_nodes: &nodes,
            template_usage_available: &usage_available,
            template_usage_error: &usage_error,
            template_cnpg: &template_cnpg,
            template_cnpg_operator_version: &template_cnpg_operator_version,
            template_cnpg_error: &template_cnpg_error,
            template_pgbouncer: &template_pgbouncer,
            template_rabbit_overview: &rabbit_overview,
            template_rabbit_queues: &rabbit_queues,
            template_rabbit_error: &template_rabbit_error,
            template_dragonfly: &template_dragonfly,
            template_dragonfly_error: &template_dragonfly_error,
            page_title: Some("MediaKraken Admin Monitoring".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap_or_default();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

/// Collapse a timed-out / failed section fetch into (data, error note).
fn resolve_section<T>(result: Result<T, String>, source: &str) -> (T, String)
where
    T: Default,
{
    match result {
        Ok(data) => (data, String::new()),
        Err(error) => {
            tracing::warn!(%error, source, "monitoring source unavailable");
            (T::default(), error)
        }
    }
}

async fn with_monitor_timeout<T>(
    future: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    match tokio::time::timeout(MONITOR_FETCH_TIMEOUT, future).await {
        Ok(result) => result,
        Err(_) => Err(format!(
            "timed out after {}s",
            MONITOR_FETCH_TIMEOUT.as_secs()
        )),
    }
}

// ---------------------------------------------------------------------------
// CNPG cluster status (Kubernetes API, same SA-token pattern as the CNPG
// backup listing on the admin backup page)
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct CnpgClusterList {
    #[serde(default)]
    items: Vec<CnpgClusterRaw>,
}

#[derive(Deserialize, Default)]
struct CnpgClusterRaw {
    #[serde(default)]
    metadata: CnpgMetadata,
    #[serde(default)]
    spec: CnpgSpecRaw,
    #[serde(default)]
    status: CnpgStatusRaw,
}

#[derive(Deserialize, Default)]
struct CnpgMetadata {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize, Default)]
struct CnpgSpecRaw {
    #[serde(default, rename = "imageName")]
    image_name: Option<String>,
}

#[derive(Deserialize, Default)]
struct CnpgStatusRaw {
    #[serde(default)]
    phase: Option<String>,
    #[serde(default)]
    instances: Option<u32>,
    #[serde(default, rename = "readyInstances")]
    ready_instances: Option<u32>,
    #[serde(default, rename = "primaryInstance")]
    primary_instance: Option<String>,
    #[serde(default, rename = "podStatuses")]
    pod_statuses: Option<Vec<CnpgPodStatusRaw>>,
}

#[derive(Deserialize, Default)]
struct CnpgPodStatusRaw {
    #[serde(default)]
    name: String,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    phase: Option<String>,
    #[serde(default)]
    ready: bool,
    #[serde(default)]
    lag: Option<f64>,
}

/// A `GET /api/v1/namespaces/<ns>/pods` response, trimmed to the
/// container images (the operator version lives in the operator pod's
/// image tag).
#[derive(Deserialize, Default)]
struct CnpgPodList {
    #[serde(default)]
    items: Vec<CnpgPodItem>,
}

#[derive(Deserialize, Default)]
struct CnpgPodItem {
    #[serde(default)]
    spec: CnpgPodSpec,
}

#[derive(Deserialize, Default)]
struct CnpgPodSpec {
    #[serde(default)]
    containers: Vec<CnpgPodContainer>,
}

#[derive(Deserialize, Default)]
struct CnpgPodContainer {
    #[serde(default)]
    image: Option<String>,
}

/// The CloudNativePG operator version out of a pod list: the tag of the
/// first container image whose repository is named `cloudnative-pg`
/// (the operator image; the database pods use `postgresql`/`postgis`),
/// ignoring any `@sha256:` digest and any registry port. `None` when no
/// container matches or the matching image carries no tag.
fn cnpg_operator_version(pods: &[CnpgPodItem]) -> Option<String> {
    for pod in pods {
        for container in &pod.spec.containers {
            let Some(image) = container.image.as_deref() else {
                continue;
            };
            // registry[:port]/repo[:tag][@digest] — the tag is after the
            // last ':' of the last '/'-separated segment.
            let reference = image.split('@').next().unwrap_or(image);
            let last_segment = reference.rsplit('/').next().unwrap_or(reference);
            let (repository, tag) = match last_segment.split_once(':') {
                Some((repository, tag)) => (repository, Some(tag)),
                None => (last_segment, None),
            };
            if repository != "cloudnative-pg" {
                continue;
            }
            if let Some(tag) = tag.filter(|tag| !tag.is_empty()) {
                return Some(tag.to_string());
            }
        }
    }
    None
}

fn map_cnpg_cluster(raw: CnpgClusterRaw) -> TemplateCnpgCluster {
    TemplateCnpgCluster {
        template_name: raw.metadata.name,
        template_phase: raw.status.phase.unwrap_or_default(),
        template_instances: raw.status.instances.unwrap_or(0),
        template_ready_instances: raw.status.ready_instances.unwrap_or(0),
        template_primary: raw.status.primary_instance.unwrap_or_default(),
        template_image: raw.spec.image_name.unwrap_or_default(),
        template_pods: raw
            .status
            .pod_statuses
            .unwrap_or_default()
            .into_iter()
            .map(|pod| TemplateCnpgPod {
                template_name: pod.name,
                template_role: pod.role.unwrap_or_default(),
                template_phase: pod.phase.unwrap_or_default(),
                template_ready: pod.ready,
                template_lag: pod.lag.map(|lag| format!("{lag:.0} s")),
            })
            .collect(),
    }
}

async fn fetch_cnpg_clusters() -> Result<(Vec<TemplateCnpgCluster>, Option<String>), String> {
    let namespace = env_or("CNPG_NAMESPACE", DEFAULT_CNPG_NAMESPACE);
    let token = fs::read_to_string(K8S_SERVICE_ACCOUNT_TOKEN_PATH)
        .map_err(|e| format!("k8s service account token unavailable: {e}"))?;
    let ca_cert_pem =
        fs::read(K8S_SERVICE_ACCOUNT_CA_PATH).map_err(|e| format!("k8s CA unavailable: {e}"))?;
    let ca_cert =
        reqwest::Certificate::from_pem(&ca_cert_pem).map_err(|e| format!("k8s CA parse: {e}"))?;
    let client = Client::builder()
        .add_root_certificate(ca_cert)
        .build()
        .map_err(|e| e.to_string())?;
    let token = token.trim().to_string();
    let response = client
        .get(format!(
            "{K8S_API_SERVER}/apis/postgresql.cnpg.io/v1/namespaces/{namespace}/clusters"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!(
            "k8s API returned {} for CNPG clusters (check the webapp RBAC in cnpg-system)",
            response.status()
        ));
    }
    let list: CnpgClusterList = response.json().await.map_err(|e| e.to_string())?;
    let clusters = list.items.into_iter().map(map_cnpg_cluster).collect();
    // Best effort: a missing operator version must not sink the section.
    let operator_version = fetch_cnpg_operator_version(&client, &token, &namespace).await;
    Ok((clusters, operator_version))
}

/// The CloudNativePG operator version, read from the operator pod's
/// container image in the CNPG namespace (the image tag is the release
/// version). Uses the same SA-token k8s client as the cluster list; the
/// existing webapp RBAC already allows listing pods cluster-wide, so no
/// new permissions are needed. Every failure mode (unreachable, rejected,
/// undecodable, no operator pod with a tagged image) degrades to `None`
/// with a warn log instead of the section's error path.
async fn fetch_cnpg_operator_version(
    client: &Client,
    token: &str,
    namespace: &str,
) -> Option<String> {
    let response = match client
        .get(format!(
            "{K8S_API_SERVER}/api/v1/namespaces/{namespace}/pods"
        ))
        .bearer_auth(token)
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(%error, "CNPG operator pod list unreachable");
            return None;
        }
    };
    if !response.status().is_success() {
        tracing::warn!(
            status = %response.status(),
            "CNPG operator pod list rejected (check the webapp RBAC for pods in {namespace})"
        );
        return None;
    }
    let pods: CnpgPodList = match response.json().await {
        Ok(pods) => pods,
        Err(error) => {
            tracing::warn!(%error, "CNPG operator pod list decode failed");
            return None;
        }
    };
    match cnpg_operator_version(&pods.items) {
        Some(version) => Some(version),
        None => {
            tracing::warn!(
                namespace,
                "no cloudnative-pg operator pod image with a tag found"
            );
            None
        }
    }
}

// ---------------------------------------------------------------------------
// pgbouncer stats (CNPG pooler admin interface).
//
// pgbouncer's admin console only speaks the simple query protocol (it
// rejects Parse/Bind/Execute), and sqlx 0.9 only exposes the extended
// protocol, so these queries run through tokio-postgres' simple_query.
// The admin user is the CNPG pooler secret user ("pgbouncer" by default);
// its password is CNPG-generated, so it must be provided via env.
// ---------------------------------------------------------------------------

async fn fetch_pgbouncer_stats() -> Result<Vec<TemplatePgbouncerPooler>, String> {
    let port_raw = env_or("PGBOUNCER_PORT", DEFAULT_PGBOUNCER_PORT);
    let port: u16 = port_raw
        .parse()
        .map_err(|_| format!("PGBOUNCER_PORT {port_raw} is not a number"))?;
    let user = env_or("PGBOUNCER_USER", DEFAULT_PGBOUNCER_USER);
    let poolers = [
        (
            "rw",
            env_or("PGBOUNCER_RW_HOST", DEFAULT_PGBOUNCER_RW_HOST),
            env::var("PGBOUNCER_RW_ADMIN_PASSWORD").unwrap_or_default(),
        ),
        (
            "ro",
            env_or("PGBOUNCER_RO_HOST", DEFAULT_PGBOUNCER_RO_HOST),
            env::var("PGBOUNCER_RO_ADMIN_PASSWORD").unwrap_or_default(),
        ),
    ];
    let mut result = Vec::new();
    for (label, host, password) in poolers {
        let name = format!("{label} ({host})");
        if password.is_empty() {
            result.push(TemplatePgbouncerPooler {
                template_name: name,
                template_tables: Vec::new(),
                template_error: Some(format!(
                    "admin password not configured (set the PGBOUNCER_{label}_ADMIN_PASSWORD env var)"
                )),
            });
            continue;
        }
        match fetch_pgbouncer_pooler(&host, port, &user, &password).await {
            Ok(tables) => result.push(TemplatePgbouncerPooler {
                template_name: name,
                template_tables: tables,
                template_error: None,
            }),
            Err(error) => {
                tracing::warn!(pooler = label, %error, "pgbouncer admin query failed");
                result.push(TemplatePgbouncerPooler {
                    template_name: name,
                    template_tables: Vec::new(),
                    template_error: Some(error),
                });
            }
        }
    }
    Ok(result)
}

async fn fetch_pgbouncer_pooler(
    host: &str,
    port: u16,
    user: &str,
    password: &str,
) -> Result<Vec<TemplatePgbouncerTable>, String> {
    // The admin user may connect to any (virtual) database, so "postgres"
    // works even when it is not a configured pool.
    let mut config = Config::new();
    config.host(host);
    config.port(port);
    config.user(user);
    config.password(password);
    config.dbname("postgres");
    let (client, connection) = config.connect(NoTls).await.map_err(|e| e.to_string())?;
    let connection_handle = tokio::spawn(connection);
    let mut tables = Vec::new();
    for (title, query) in PGBOUNCER_ADMIN_QUERIES {
        let messages = client
            .simple_query(query)
            .await
            .map_err(|e| format!("{query} failed: {e}"))?;
        let mut columns: Vec<String> = Vec::new();
        let mut rows: Vec<Vec<String>> = Vec::new();
        for message in messages {
            match message {
                SimpleQueryMessage::RowDescription(cols) => {
                    columns = cols.iter().map(|col| col.name().to_string()).collect();
                }
                SimpleQueryMessage::Row(row) => {
                    let mut cells = Vec::new();
                    for i in 0..row.len() {
                        cells.push(
                            row.try_get(i)
                                .map_err(|e| format!("{query} row decode: {e}"))?
                                .unwrap_or_default()
                                .to_string(),
                        );
                    }
                    rows.push(cells);
                }
                _ => {}
            }
        }
        let truncated = rows.len().saturating_sub(MAX_STAT_ROWS);
        rows.truncate(MAX_STAT_ROWS);
        tables.push(TemplatePgbouncerTable {
            template_title: (*title).to_string(),
            template_columns: columns,
            template_rows: rows,
            template_truncated: truncated,
        });
    }
    // Drop the background connection task cleanly.
    connection_handle.abort();
    Ok(tables)
}

// ---------------------------------------------------------------------------
// RabbitMQ management API
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct RabbitOverviewRaw {
    /// The overview's `node` is the node name itself (a JSON string,
    /// e.g. "rabbit@e22e2a2dc1b4"), not a node object — the {name}
    /// shape belongs to /api/nodes/<node>. Modelling it as a struct
    /// made every overview response fail to decode.
    #[serde(default)]
    node: Option<String>,
    #[serde(default, rename = "object_totals")]
    object_totals: Option<RabbitObjectTotalsRaw>,
}

#[derive(Deserialize, Default)]
struct RabbitObjectTotalsRaw {
    #[serde(default)]
    queues: Option<u64>,
    #[serde(default)]
    exchanges: Option<u64>,
    #[serde(default)]
    connections: Option<u64>,
    #[serde(default)]
    channels: Option<u64>,
    #[serde(default)]
    consumers: Option<u64>,
}

#[derive(Deserialize, Default)]
struct RabbitQueueRaw {
    #[serde(default)]
    name: String,
    #[serde(default)]
    messages: Option<u64>,
    #[serde(default, rename = "messages_ready")]
    messages_ready: Option<u64>,
    #[serde(default, rename = "messages_unacknowledged")]
    messages_unacknowledged: Option<u64>,
    #[serde(default)]
    consumers: Option<u64>,
    #[serde(default)]
    memory: Option<u64>,
    #[serde(default)]
    state: Option<String>,
}

fn map_rabbit_queue(raw: RabbitQueueRaw) -> TemplateRabbitQueue {
    TemplateRabbitQueue {
        template_name: raw.name,
        template_messages: raw.messages.unwrap_or(0),
        template_ready: raw.messages_ready.unwrap_or(0),
        template_unacked: raw.messages_unacknowledged.unwrap_or(0),
        template_consumers: raw.consumers.unwrap_or(0),
        template_memory: raw.memory.unwrap_or(0),
        template_state: raw.state.unwrap_or_default(),
    }
}

async fn fetch_rabbit_stats()
-> Result<(Option<TemplateRabbitOverview>, Vec<TemplateRabbitQueue>), String> {
    let base_url = env_or("RABBITMQ_MGMT_URL", DEFAULT_RABBIT_MGMT_URL);
    let user = env_or("RABBITMQ_USER", "guest");
    let password = env_or("RABBITMQ_PASSWORD", "guest");
    let client = Client::new();
    let overview: RabbitOverviewRaw = client
        .get(format!("{base_url}/api/overview"))
        .basic_auth(&user, Some(&password))
        .send()
        .await
        .map_err(|e| format!("RabbitMQ management API unreachable: {e}"))?
        .error_for_status()
        .map_err(|e| format!("RabbitMQ management API rejected the request: {e}"))?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let queues: Vec<RabbitQueueRaw> = client
        .get(format!("{base_url}/api/queues"))
        .basic_auth(&user, Some(&password))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let node_name = overview.node.unwrap_or_default();
    let overview = overview.object_totals.map(|totals| TemplateRabbitOverview {
        template_node: node_name,
        template_queues: totals.queues.unwrap_or(0),
        template_exchanges: totals.exchanges.unwrap_or(0),
        template_connections: totals.connections.unwrap_or(0),
        template_channels: totals.channels.unwrap_or(0),
        template_consumers: totals.consumers.unwrap_or(0),
    });
    Ok((overview, queues.into_iter().map(map_rabbit_queue).collect()))
}

// ---------------------------------------------------------------------------
// Dragonfly (Redis-compatible) INFO
// ---------------------------------------------------------------------------

async fn fetch_dragonfly_info() -> Result<Vec<TemplateDragonflySection>, String> {
    let host = env_or("DRAGONFLY_HOST", DEFAULT_DRAGONFLY_HOST);
    let port_raw = env_or("DRAGONFLY_PORT", DEFAULT_DRAGONFLY_PORT);
    let port: u16 = port_raw
        .parse()
        .map_err(|_| "DRAGONFLY_PORT is not a number".to_string())?;
    let password = env::var("DRAGONFLY_PASSWORD").unwrap_or_default();
    let stream = TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|e| format!("dragonfly {host}:{port} unreachable: {e}"))?;
    // Writes go through the buffered reader: tokio's BufReader forwards
    // AsyncWrite to the underlying stream.
    let mut reader = BufReader::new(stream);
    if !password.is_empty() {
        reader
            .write_all(format!("AUTH {password}\r\n").as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        let reply = read_dragonfly_reply(&mut reader).await?;
        if !reply.starts_with("+OK") {
            return Err(format!("dragonfly AUTH failed: {reply}"));
        }
    }
    reader
        .write_all(b"INFO\r\n")
        .await
        .map_err(|e| e.to_string())?;
    let reply = read_dragonfly_reply(&mut reader).await?;
    Ok(parse_dragonfly_info(&reply))
}

/// Read one inline RESP reply: a simple string (+OK), an error (-...) or a
/// bulk string ($<len>\r\n<len> bytes\r\n), as returned by `INFO`.
async fn read_dragonfly_reply(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<String, String> {
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .await
        .map_err(|e| format!("dragonfly reply read: {e}"))?;
    let line = line.trim_end();
    match line.as_bytes().first() {
        Some(b'+') => Ok(line.to_string()),
        Some(b'-') => Err(line.to_string()),
        Some(b'$') => {
            let length: usize = line[1..]
                .parse()
                .map_err(|_| "dragonfly sent a malformed bulk length".to_string())?;
            let mut body = vec![0u8; length];
            reader
                .read_exact(&mut body)
                .await
                .map_err(|e| format!("dragonfly reply body: {e}"))?;
            let mut tail = [0u8; 2];
            reader
                .read_exact(&mut tail)
                .await
                .map_err(|e| format!("dragonfly reply tail: {e}"))?;
            String::from_utf8(body).map_err(|_| "dragonfly INFO reply is not UTF-8".to_string())
        }
        _ => Err(format!("dragonfly sent an unexpected reply: {line}")),
    }
}

/// Memory-sized INFO keys rendered human-readable. Everything else is
/// shown verbatim.
const DRAGONFLY_BYTE_KEYS: &[&str] = &[
    "used_memory",
    "used_memory_peak",
    "used_memory_rss",
    "maxmemory",
    "total_net_input_bytes",
    "total_net_output_bytes",
];

fn format_dragonfly_value(key: &str, value: &str) -> String {
    if !DRAGONFLY_BYTE_KEYS.contains(&key) {
        return value.to_string();
    }
    if let Ok(bytes) = value.parse::<u64>() {
        return mk_lib_common::mk_lib_common_bytesize::mk_lib_common_bytesize(bytes)
            .unwrap_or_else(|_| value.to_string());
    }
    value.to_string()
}

/// Split a Dragonfly `INFO` payload into (section, key/value) rows.
/// Lines starting with `# ` open a section; `key:value` lines fill it.
/// Keyspace lines (`db0:keys=123,expires=0`) keep their `keys=...` part
/// as the value.
fn parse_dragonfly_info(text: &str) -> Vec<TemplateDragonflySection> {
    let mut sections: Vec<TemplateDragonflySection> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(title) = line.strip_prefix("# ") {
            sections.push(TemplateDragonflySection {
                template_title: title.trim().to_string(),
                template_entries: Vec::new(),
            });
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = format_dragonfly_value(key.trim(), value.trim());
        if let Some(section) = sections.last_mut() {
            section
                .template_entries
                .push((key.trim().to_string(), value));
        }
    }
    sections
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_INFO: &str = "\
# Server
dragonfly_version:1.20.0
mode: cluster
uptime_in_seconds:12345
# Clients
connected_clients:7
maxclients:20000
# Memory
used_memory:1048576
used_memory_peak:2097152
maxmemory:0
# Stats
total_connections_received:4321
instantaneous_ops_per_sec:12
rejected_connections:0
# Keyspace
db0:keys=42,expires=0
";

    #[test]
    fn dragonfly_info_parses_sections() {
        let sections = parse_dragonfly_info(SAMPLE_INFO);
        let titles: Vec<&str> = sections.iter().map(|s| s.template_title.as_str()).collect();
        assert_eq!(
            titles,
            vec!["Server", "Clients", "Memory", "Stats", "Keyspace"]
        );
        let server = &sections[0];
        let version = server
            .template_entries
            .iter()
            .find(|(k, _)| k == "dragonfly_version")
            .map(|(_, v)| v.as_str());
        assert_eq!(version, Some("1.20.0"));
    }

    #[test]
    fn dragonfly_info_formats_byte_keys() {
        let sections = parse_dragonfly_info(SAMPLE_INFO);
        let memory = &sections[2];
        let used = memory
            .template_entries
            .iter()
            .find(|(k, _)| k == "used_memory")
            .map(|(_, v)| v.clone());
        // 1048576 bytes renders human-readable, not as the raw number.
        let used = used.expect("used_memory entry is present");
        assert_ne!(used, "1048576");
        assert!(used.contains('B'), "expected a byte unit in {used:?}");
        // Non-byte keys stay verbatim.
        let maxclients = &sections[1];
        let max = maxclients
            .template_entries
            .iter()
            .find(|(k, _)| k == "maxclients")
            .map(|(_, v)| v.as_str());
        assert_eq!(max, Some("20000"));
    }

    #[test]
    fn dragonfly_info_keeps_keyspace_value_intact() {
        let sections = parse_dragonfly_info(SAMPLE_INFO);
        let keyspace = &sections[4];
        assert_eq!(keyspace.template_entries.len(), 1);
        let (key, value) = &keyspace.template_entries[0];
        assert_eq!(key, "db0");
        assert_eq!(value, "keys=42,expires=0");
    }

    #[test]
    fn dragonfly_info_empty_input() {
        assert!(parse_dragonfly_info("").is_empty());
        assert!(parse_dragonfly_info("garbage without colons").is_empty());
    }

    #[test]
    fn rabbit_overview_json_parses() {
        // The real /api/overview shape: `node` is a plain string (the
        // node name), object_totals holds integer counts. Decoding this
        // used to fail ("error decoding response body") because `node`
        // was modelled as an object.
        let raw: RabbitOverviewRaw = serde_json::from_str(
            r#"{
                "management_version": "3.13.7",
                "rabbitmq_version": "3.13.7",
                "rates_mode": "basic",
                "node": "rabbit@e22e2a2dc1b4",
                "object_totals": {
                    "queue_totals": {
                        "messages": 0,
                        "messages_ready": 0,
                        "messages_unacknowledged": 0
                    },
                    "queues": 8,
                    "exchanges": 10,
                    "connections": 1,
                    "channels": 2,
                    "consumers": 1
                },
                "queue_totals": {
                    "messages": 0,
                    "messages_ready": 0,
                    "messages_unacknowledged": 0
                },
                "listeners": []
            }"#,
        )
        .unwrap();
        assert_eq!(raw.node.as_deref(), Some("rabbit@e22e2a2dc1b4"));
        let totals = raw.object_totals.expect("object_totals is present");
        assert_eq!(totals.queues, Some(8));
        assert_eq!(totals.exchanges, Some(10));
        assert_eq!(totals.connections, Some(1));
        assert_eq!(totals.channels, Some(2));
        assert_eq!(totals.consumers, Some(1));
    }

    #[test]
    fn rabbit_overview_json_missing_fields_default() {
        let raw: RabbitOverviewRaw = serde_json::from_str(r#"{}"#).unwrap();
        assert!(raw.node.is_none());
        assert!(raw.object_totals.is_none());
    }

    #[test]
    fn rabbit_queue_json_parses() {
        let raw: RabbitQueueRaw = serde_json::from_str(
            r#"{
                "name": "mkwebapp",
                "vhost": "/",
                "messages": 5,
                "messages_ready": 3,
                "messages_unacknowledged": 2,
                "consumers": 1,
                "memory": 20480,
                "state": "running"
            }"#,
        )
        .unwrap();
        let queue = map_rabbit_queue(raw);
        assert_eq!(queue.template_name, "mkwebapp");
        assert_eq!(queue.template_messages, 5);
        assert_eq!(queue.template_ready, 3);
        assert_eq!(queue.template_unacked, 2);
        assert_eq!(queue.template_consumers, 1);
        assert_eq!(queue.template_memory, 20480);
        assert_eq!(queue.template_state, "running");
    }

    #[test]
    fn rabbit_queue_json_missing_fields_default() {
        let raw: RabbitQueueRaw = serde_json::from_str(r#"{"name": "empty"}"#).unwrap();
        let queue = map_rabbit_queue(raw);
        assert_eq!(queue.template_messages, 0);
        assert_eq!(queue.template_consumers, 0);
        assert_eq!(queue.template_state, "");
    }

    #[test]
    fn cnpg_cluster_json_parses() {
        let raw: CnpgClusterList = serde_json::from_str(
            r#"{
                "items": [{
                    "metadata": { "name": "pgcluster-with-metrics" },
                    "spec": {
                        "instances": 3,
                        "imageName": "ghcr.io/cloudnative-pg/postgis:18.1"
                    },
                    "status": {
                        "phase": "ClusterPrimaryInstanceIsReady",
                        "instances": 3,
                        "readyInstances": 3,
                        "primaryInstance": "pgcluster-with-metrics-1",
                        "podStatuses": [
                            { "name": "pgcluster-with-metrics-1", "role": "primary", "phase": "PodReady", "ready": true, "lag": 0 },
                            { "name": "pgcluster-with-metrics-2", "role": "replica", "phase": "PodReady", "ready": true, "lag": 0.4 }
                        ]
                    }
                }]
            }"#,
        )
        .unwrap();
        let cluster = map_cnpg_cluster(raw.items.into_iter().next().unwrap());
        assert_eq!(cluster.template_name, "pgcluster-with-metrics");
        assert_eq!(cluster.template_phase, "ClusterPrimaryInstanceIsReady");
        assert_eq!(cluster.template_instances, 3);
        assert_eq!(cluster.template_ready_instances, 3);
        assert_eq!(cluster.template_primary, "pgcluster-with-metrics-1");
        assert_eq!(
            cluster.template_image,
            "ghcr.io/cloudnative-pg/postgis:18.1"
        );
        assert_eq!(cluster.template_pods.len(), 2);
        assert_eq!(cluster.template_pods[0].template_role, "primary");
        assert_eq!(
            cluster.template_pods[0].template_lag,
            Some("0 s".to_string())
        );
        assert_eq!(
            cluster.template_pods[1].template_lag,
            Some("0 s".to_string())
        );
    }

    #[test]
    fn cnpg_operator_version_reads_the_operator_image_tag() {
        // A pod list like `GET /api/v1/namespaces/cnpg-system/pods`
        // returns: a database pod (`postgresql` — must be skipped), an
        // operator pod whose image carries no tag or only a digest
        // (neither may match), and the tagged operator image (must win).
        let pods: CnpgPodList = serde_json::from_str(
            r#"{
                "items": [
                    {
                        "spec": {
                            "containers": [
                                { "name": "postgresql", "image": "ghcr.io/cloudnative-pg/postgresql:16.9" }
                            ]
                        }
                    },
                    {
                        "spec": {
                            "containers": [
                                { "name": "controller", "image": "docker.io/cloudnative-pg/cloudnative-pg" },
                                { "name": "kube-rbac-proxy", "image": "gcr.io/kubebuilder/kube-rbac-proxy:v0.16.0" }
                            ]
                        }
                    },
                    {
                        "spec": {
                            "containers": [
                                { "name": "controller", "image": "registry.cloudnative-pg.io/cloudnative-pg/cloudnative-pg@sha256:abc123" },
                                { "name": "controller", "image": "registry.cloudnative-pg.io/cloudnative-pg/cloudnative-pg:1.25.2" }
                            ]
                        }
                    }
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(
            cnpg_operator_version(&pods.items),
            Some("1.25.2".to_string())
        );
    }

    #[test]
    fn cnpg_operator_version_none_when_nothing_matches() {
        let pods: CnpgPodList = serde_json::from_str(
            r#"{"items": [{"spec": {"containers": [{"image": "nginx:1.27"}]}}]}"#,
        )
        .unwrap();
        assert_eq!(cnpg_operator_version(&pods.items), None);
        // Empty list.
        assert_eq!(cnpg_operator_version(&[]), None);
    }

    #[test]
    fn cnpg_cluster_json_minimal_defaults() {
        let raw: CnpgClusterList =
            serde_json::from_str(r#"{"items": [{"metadata": {"name": "x"}}]}"#).unwrap();
        let cluster = map_cnpg_cluster(raw.items.into_iter().next().unwrap());
        assert_eq!(cluster.template_name, "x");
        assert_eq!(cluster.template_instances, 0);
        assert!(cluster.template_pods.is_empty());
    }
}
