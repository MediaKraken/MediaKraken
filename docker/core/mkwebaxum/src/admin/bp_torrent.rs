use crate::axum_custom_filters::filters;
use crate::mk_lib_database;
use crate::user_playback::bp_video::MediaFileStream;
use askama::Template;
use axum::{
    body::Body,
    extract::{Form, Path},
    http::{HeaderMap, HeaderValue, Method, StatusCode},
    response::{Html, IntoResponse, Response},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use mk_lib_network;
use serde::Deserialize;
use sqlx::postgres::PgPool;

/// Root of the transmission downloads volume (see k8s chart): the
/// transmission daemon writes completed torrents here, the web app mounts
/// the same PVC read-only to serve admin downloads.
const TRANSMISSION_DOWNLOADS_ROOT: &str = "/transmission/downloads";

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_error/bss_error_404.html")]
struct TemplateError404Context {
    is_admin: bool,
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_torrent.html")]
struct AdminTorrentTemplate<'a> {
    template_data_json: &'a str,
    page_title: Option<String>,
    signed_in: bool,
}

/// One row of the torrent download directory listing. `link` is the fully
/// percent-encoded child path under `/admin/torrent_download`.
struct TorrentDownloadItem {
    name: String,
    size: String,
    is_dir: bool,
    link: String,
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_torrent_download.html")]
struct AdminTorrentDownloadTemplate {
    items: Vec<TorrentDownloadItem>,
    current_path: String,
    page_title: Option<String>,
    signed_in: bool,
}

#[derive(Deserialize)]
pub struct TorrentAddInput {
    file_url: String,
}

async fn user_can_admin_torrent(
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

pub async fn admin_torrent(
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !user_can_admin_torrent(&method, &auth).await {
        let template = TemplateError403Context {
            is_admin: true,
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        return (StatusCode::FORBIDDEN, Html(reply_html).into_response());
    }
    let transmission_client =
        match mk_lib_network::mk_lib_network_transmission::mk_network_transmission_login().await {
            Ok(client) => client,
            Err(err) => {
                tracing::warn!(error = %err, "transmission login failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unable to connect to transmission.".into_response(),
                );
            }
        };
    let transmission_torrents =
        match mk_lib_network::mk_lib_network_transmission::mk_network_transmission_list_torrents(
            transmission_client,
        )
        .await
        {
            Ok(torrents) => torrents,
            Err(err) => {
                tracing::warn!(error = %err, "transmission list torrents failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unable to list torrents.".into_response(),
                );
            }
        };
    let transmission_torrents_json = match serde_json::to_string(&transmission_torrents) {
        Ok(value) => value,
        Err(_) => "[]".to_string(),
    };
    let template = AdminTorrentTemplate {
        template_data_json: &transmission_torrents_json,
        page_title: Some("MediaKraken Admin Torrent".to_string()),
        signed_in: current_user.is_authenticated(),
    };
    let reply_html = template.render().unwrap();
    (StatusCode::OK, Html(reply_html).into_response())
}

/// A requested subpath is safe to join onto the downloads root only when it
/// is relative and free of `.`/`..` segments; anything else is rejected
/// before it touches the filesystem.
fn valid_download_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && path
            .split('/')
            .all(|segment| segment != "." && segment != "..")
}

/// Percent-encodes each `/`-separated segment of a relative path, keeping
/// the separators intact.
fn encode_path_segments(path: &str) -> String {
    path.split('/')
        .map(|segment| urlencoding::encode(segment))
        .collect::<Vec<_>>()
        .join("/")
}

/// Human-readable size for the directory listing (mirrors the JS
/// `formatBytes` used on the torrent table).
fn format_file_size(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".to_string();
    }
    let sizes = ["B", "KB", "MB", "GB", "TB"];
    let index = (bytes as f64).log(1024.0).floor() as usize;
    let index = index.min(sizes.len() - 1);
    format!(
        "{:.2} {}",
        bytes as f64 / 1024f64.powi(index as i32),
        sizes[index]
    )
}

/// Serves completed torrent files to admins. The web app mounts the
/// transmission downloads PVC read-only; a file path streams the file as an
/// attachment, a directory path renders a listing of its children.
pub async fn admin_torrent_download(
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(path): Path<String>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !user_can_admin_torrent(&method, &auth).await {
        let template = TemplateError403Context {
            is_admin: true,
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        return (StatusCode::FORBIDDEN, Html(reply_html)).into_response();
    }
    if !valid_download_path(&path) {
        return (StatusCode::BAD_REQUEST, Html(String::from("Bad request"))).into_response();
    }
    // The catch-all captures a trailing slash as part of the value
    // (`/foo/` yields `foo/`); drop it before touching the filesystem.
    let path = path.trim_end_matches('/').to_string();

    let file_path = std::path::Path::new(TRANSMISSION_DOWNLOADS_ROOT).join(&path);
    let file_metadata = match tokio::fs::metadata(&file_path).await {
        Ok(metadata) => metadata,
        Err(_) => {
            let template = TemplateError404Context {
                is_admin: true,
                signed_in: current_user.is_authenticated(),
            };
            let reply_html = template.render().unwrap();
            return (StatusCode::NOT_FOUND, Html(reply_html)).into_response();
        }
    };

    if file_metadata.is_dir() {
        let mut items: Vec<TorrentDownloadItem> = Vec::new();
        let mut entries = match tokio::fs::read_dir(&file_path).await {
            Ok(entries) => entries,
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Unable to list directory.")),
                )
                    .into_response();
            }
        };
        // A directory-read error ends the listing; a metadata error skips
        // the entry.
        while let Ok(Some(entry)) = entries.next_entry().await {
            let entry_metadata = match entry.metadata().await {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            let name = entry.file_name().to_string_lossy().to_string();
            let child_rel = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}/{name}")
            };
            let child_link = format!(
                "/admin/torrent_download/{}",
                encode_path_segments(&child_rel)
            );
            items.push(TorrentDownloadItem {
                size: format_file_size(entry_metadata.len()),
                is_dir: entry_metadata.is_dir(),
                name,
                link: child_link,
            });
        }
        items.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let template = AdminTorrentDownloadTemplate {
            items,
            current_path: path,
            page_title: Some("MediaKraken Torrent Download".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html)).into_response()
    } else {
        let file_size = file_metadata.len();
        let stream = match MediaFileStream::open(&file_path.to_string_lossy(), 0, file_size).await {
            Ok(stream) => stream,
            Err(_) => {
                let template = TemplateError404Context {
                    is_admin: true,
                    signed_in: current_user.is_authenticated(),
                };
                let reply_html = template.render().unwrap();
                return (StatusCode::NOT_FOUND, Html(reply_html)).into_response();
            }
        };
        let file_name = file_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("download");
        // RFC 6266: ASCII names go in `filename`, non-ASCII in `filename*`.
        let content_disposition = if file_name.is_ascii() {
            format!(
                "attachment; filename=\"{}\"",
                file_name.replace(['"', '\\'], "_")
            )
        } else {
            format!(
                "attachment; filename*=UTF-8''{}",
                urlencoding::encode(file_name)
            )
        };
        let mut response = Response::new(Body::from_stream(stream));
        *response.status_mut() = StatusCode::OK;
        let headers: &mut HeaderMap<HeaderValue> = response.headers_mut();
        headers.insert(
            "content-type",
            HeaderValue::from_static("application/octet-stream"),
        );
        headers.insert("content-length", HeaderValue::from(file_size));
        headers.insert(
            "content-disposition",
            HeaderValue::from_str(&content_disposition).unwrap(),
        );
        headers.insert("cache-control", HeaderValue::from_static("no-store"));
        response
    }
}

pub async fn admin_torrent_add(
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Form(input_data): Form<TorrentAddInput>,
) -> impl IntoResponse {
    if !user_can_admin_torrent(&method, &auth).await {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let file_url = input_data.file_url.trim().to_string();
    if file_url.is_empty() {
        return (StatusCode::BAD_REQUEST, "file_url is required.").into_response();
    }
    let transmission_client =
        match mk_lib_network::mk_lib_network_transmission::mk_network_transmission_login().await {
            Ok(client) => client,
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unable to connect to transmission.",
                )
                    .into_response();
            }
        };
    match mk_lib_network::mk_lib_network_transmission::mk_network_transmission_add_torrent(
        transmission_client,
        file_url,
    )
    .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => (StatusCode::BAD_GATEWAY, "Transmission rejected add.").into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Unable to add torrent.").into_response(),
    }
}

pub async fn admin_torrent_start(
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(torrent_id): Path<i64>,
) -> impl IntoResponse {
    if !user_can_admin_torrent(&method, &auth).await {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let transmission_client =
        match mk_lib_network::mk_lib_network_transmission::mk_network_transmission_login().await {
            Ok(client) => client,
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unable to connect to transmission.",
                )
                    .into_response();
            }
        };
    match mk_lib_network::mk_lib_network_transmission::mk_network_transmission_start_torrent(
        transmission_client,
        torrent_id,
    )
    .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => (StatusCode::BAD_GATEWAY, "Transmission rejected start.").into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to start torrent.",
        )
            .into_response(),
    }
}

pub async fn admin_torrent_stop(
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(torrent_id): Path<i64>,
) -> impl IntoResponse {
    if !user_can_admin_torrent(&method, &auth).await {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let transmission_client =
        match mk_lib_network::mk_lib_network_transmission::mk_network_transmission_login().await {
            Ok(client) => client,
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unable to connect to transmission.",
                )
                    .into_response();
            }
        };
    match mk_lib_network::mk_lib_network_transmission::mk_network_transmission_stop_torrent(
        transmission_client,
        torrent_id,
    )
    .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => (StatusCode::BAD_GATEWAY, "Transmission rejected stop.").into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Unable to stop torrent.").into_response(),
    }
}

pub async fn admin_torrent_delete(
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(torrent_id): Path<i64>,
) -> impl IntoResponse {
    if !user_can_admin_torrent(&method, &auth).await {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let transmission_client =
        match mk_lib_network::mk_lib_network_transmission::mk_network_transmission_login().await {
            Ok(client) => client,
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unable to connect to transmission.",
                )
                    .into_response();
            }
        };
    match mk_lib_network::mk_lib_network_transmission::mk_network_transmission_remove_torrent(
        transmission_client,
        torrent_id,
    )
    .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => (StatusCode::BAD_GATEWAY, "Transmission rejected delete.").into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to delete torrent.",
        )
            .into_response(),
    }
}
