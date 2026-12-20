use std::borrow::Cow;

use crate::AppState;
use crate::mk_lib_database;
use askama::Template;
use axum::extract::{Form, Path, State};
use axum::{
    Json,
    extract::Query,
    http::{Method, StatusCode},
    response::{Html, IntoResponse, Redirect},
};
use axum_flash::Flash;
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use mk_lib_common::mk_lib_common_enum_media_type::DLMediaType;
use mk_lib_rabbitmq;
use mk_lib_share::mk_lib_file_smb::{classify_smbclient_browse_error, is_smb_ls_date};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::postgres::PgPool;
use tokio::process::Command;

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
}

/// Display row for the Library Info table: a library row joined with the
/// network share path it points at, so the template can show the share path
/// without any lookup of its own.
#[derive(Debug)]
struct LibraryRowDisplay {
    mm_media_dir_guid: uuid::Uuid,
    mm_media_dir_path: String,
    mm_media_dir_class_enum: i16,
    mm_media_dir_last_scanned: chrono::DateTime<chrono::Utc>,
    mm_network_share_path: Option<String>,
}

/// Human-readable name for a `DLMediaType` media class value, covering the
/// core classes and their subtypes (e.g. `MOVIE_HOME` -> "Movie"). Values
/// that are not a known `DLMediaType` fall back to the raw number.
pub(crate) fn media_class_description(value: i16) -> Cow<'static, str> {
    let name: Option<&'static str> = match value {
        DLMediaType::MOVIE
        | DLMediaType::MOVIE_HOME
        | DLMediaType::MOVIE_EXTRAS
        | DLMediaType::MOVIE_SOUNDTRACK
        | DLMediaType::MOVIE_SUBTITLE
        | DLMediaType::MOVIE_THEME
        | DLMediaType::MOVIE_TRAILER => Some("Movie"),
        DLMediaType::TV
        | DLMediaType::TV_EPISODE
        | DLMediaType::TV_EXTRAS
        | DLMediaType::TV_SEASON
        | DLMediaType::TV_SUBTITLE
        | DLMediaType::TV_THEME
        | DLMediaType::TV_TRAILER => Some("TV"),
        DLMediaType::PERSON => Some("Person"),
        DLMediaType::SPORTS => Some("Sports"),
        DLMediaType::GAME
        | DLMediaType::GAME_CHD
        | DLMediaType::GAME_CINEMATICS
        | DLMediaType::GAME_TRAILER
        | DLMediaType::GAME_ISO
        | DLMediaType::GAME_ROM
        | DLMediaType::GAME_SPEEDRUN
        | DLMediaType::GAME_SUPERPLAY => Some("Game"),
        DLMediaType::PUBLICATION
        | DLMediaType::PUBLICATION_BOOK
        | DLMediaType::PUBLICATION_COMIC
        | DLMediaType::PUBLICATION_COMIC_STRIP
        | DLMediaType::PUBLICATION_MAGAZINE
        | DLMediaType::PUBLICATION_GRAPHIC_NOVEL => Some("Publication"),
        DLMediaType::PICTURE => Some("Picture"),
        DLMediaType::ANIME => Some("Anime"),
        DLMediaType::MUSIC
        | DLMediaType::MUSIC_ALBUM
        | DLMediaType::MUSIC_LYRICS
        | DLMediaType::MUSIC_SONG
        | DLMediaType::MUSIC_VIDEO => Some("Music"),
        DLMediaType::ADULT | DLMediaType::ADULT_IMAGE | DLMediaType::ADULT_SCENE => Some("Adult"),
        DLMediaType::COLLECTION => Some("Collection"),
        _ => None,
    };
    name.map_or_else(|| Cow::Owned(value.to_string()), Cow::Borrowed)
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_library.html")]
struct TemplateAdminLibraryContext<'a> {
    template_data_share: &'a Vec<mk_lib_database::mk_lib_database_network_share::DBShareList>,
    template_data_libary: &'a Vec<LibraryRowDisplay>,
    template_data_share_user:
        &'a Vec<mk_lib_database::mk_lib_database_network_share::DBShareAuthUserList>,
    template_data_exists: &'a bool,
    page_title: Option<String>,
    signed_in: bool,
}

impl TemplateAdminLibraryContext<'_> {
    fn share_user_matches(
        &self,
        share: &mk_lib_database::mk_lib_database_network_share::DBShareList,
        auth_user: &mk_lib_database::mk_lib_database_network_share::DBShareAuthUserList,
    ) -> bool {
        matches!(
            share.mm_share_auth_user.as_deref(),
            Some(user) if user == auth_user.mm_share_auth_user
        )
    }

    /// Display name for a media class enum value (see the shared
    /// `media_class_description` free function).
    fn media_class_description(&self, value: &i16) -> Cow<'static, str> {
        media_class_description(*value)
    }
}

#[derive(Deserialize)]
pub struct AddShareLibraryInput {
    share_guid: uuid::Uuid,
    subdirectory: String,
    media_class: i16,
}

#[derive(Deserialize)]
pub struct ShareDirectoryBrowseQuery {
    share_guid: uuid::Uuid,
    path: Option<String>,
}

#[derive(Serialize)]
pub struct ShareDirectoryBrowseResponse {
    current_path: String,
    parent_path: Option<String>,
    directories: Vec<String>,
}

pub async fn admin_library(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
) -> impl IntoResponse {
    if let Err(error) = mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(json!({
        "level": "info",
        "message": "Admin library request received",
        "module": module_path!(),
        "function": "admin_library",
        "payload": {},
    }))
    .await
    {
        eprintln!("loki push error: {error}");
    }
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
        let share_list =
            mk_lib_database::mk_lib_database_network_share::mk_lib_database_network_share_read(
                &state.sqlx_pool_ro,
            )
            .await
            .unwrap();
        let library_list =
            mk_lib_database::mk_lib_database_library::mk_lib_database_library_path_audit_read(
                &state.sqlx_pool_ro,
            )
            .await
            .unwrap();
        let share_path_by_guid: std::collections::HashMap<uuid::Uuid, &str> = share_list
            .iter()
            .map(|share| {
                (
                    share.mm_network_share_guid,
                    share.mm_network_share_path.as_str(),
                )
            })
            .collect();
        let library_rows: Vec<LibraryRowDisplay> = library_list
            .iter()
            .map(|library| LibraryRowDisplay {
                mm_media_dir_guid: library.mm_media_dir_guid,
                mm_media_dir_path: library.mm_media_dir_path.clone(),
                mm_media_dir_class_enum: library.mm_media_dir_class_enum,
                mm_media_dir_last_scanned: library.mm_media_dir_last_scanned,
                mm_network_share_path: share_path_by_guid
                    .get(&library.mm_media_dir_share_guid)
                    .map(|path| (*path).to_string()),
            })
            .collect();
        let share_user_list =
        mk_lib_database::mk_lib_database_network_share::mk_lib_database_network_share_user_read(
           &state.sqlx_pool_ro,
        )
        .await
        .unwrap();
        let mut template_data_exists: bool = false;
        if !library_list.is_empty() {
            template_data_exists = true;
        }
        let template = TemplateAdminLibraryContext {
            template_data_share: &share_list,
            template_data_libary: &library_rows,
            template_data_share_user: &share_user_list,
            template_data_exists: &template_data_exists,
            page_title: Some("MediaKraken Admin Library".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

pub async fn admin_library_media_scan(
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    // POST route (the library page triggers it via fetch): queueing a scan
    // mutates state, so it sits behind the same-origin CSRF check.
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
            "mkmediascanner",
            json!({"Type": "Library Scan"}).to_string(),
        )
        .await,
        Ok(())
    );
    let _ =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_close(rabbit_channel, rabbit_connection).await;
    if !publish_ok {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to queue the media scan.",
        )
            .into_response();
    }
    // The library page reloads on success.
    StatusCode::NO_CONTENT.into_response()
}

pub async fn admin_library_share_add(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    flash: Flash,
    Form(input_data): Form<AddShareLibraryInput>,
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
        Redirect::to("/error/403?admin=true")
    } else {
        let subdirectory = input_data.subdirectory.trim().trim_matches('/');
        if subdirectory.is_empty() {
            flash.error("Directory is required.");
            return Redirect::to("/admin/library");
        }

        let _share_info = match mk_lib_database::mk_lib_database_network_share::mk_lib_database_network_share_detail(
            &state.sqlx_pool_ro,
            input_data.share_guid,
        )
        .await
        {
            Ok(data) => data,
            Err(_) => {
                flash.error("Unable to read share information.");
                return Redirect::to("/admin/library");
            }
        };

        let library_path = subdirectory.to_string();

        match mk_lib_database::mk_lib_database_library::mk_lib_database_library_path_exists(
            &state.sqlx_pool_ro,
            &library_path,
        )
        .await
        {
            Ok(true) => {
                flash.error("Path already exists in library.");
                Redirect::to("/admin/library")
            }
            Ok(false) => {
                match mk_lib_database::mk_lib_database_library::mk_lib_database_library_path_insert(
                    &state.sqlx_pool_rw,
                    &library_path,
                    input_data.media_class,
                    input_data.share_guid,
                )
                .await
                {
                    Ok(_) => Redirect::to("/admin/library"),
                    Err(_) => {
                        flash.error("Unable to add library path.");
                        Redirect::to("/admin/library")
                    }
                }
            }
            Err(_) => {
                flash.error("Unable to validate library path.");
                Redirect::to("/admin/library")
            }
        }
    }
}

#[derive(Deserialize)]
pub struct ShareScanInput {
    /// Three-octet subnet prefix to scan for shares (e.g. `192.168.1`).
    pub subnet: String,
}

pub async fn admin_library_share_scan(
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Form(input_data): Form<ShareScanInput>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    // POST route (the library page triggers it via fetch): queueing a scan
    // mutates state, so it sits behind the same-origin CSRF check.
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
    let subnet = input_data.subnet.trim().to_string();
    // The scanner appends ".0/24" to the prefix it is handed
    // (mk_network_share_scan_port_rustscan), so require exactly three
    // octets here instead of letting rustscan choke on e.g.
    // "192.168.1.0.0/24".
    let octets: Vec<&str> = subnet.split('.').collect();
    if octets.len() != 3 || !octets.iter().all(|octet| octet.parse::<u8>().is_ok()) {
        return (
            StatusCode::BAD_REQUEST,
            "Subnet must be three octets (e.g. 192.168.1).",
        )
            .into_response();
    }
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
            "mksharescanner",
            json!({"Type": "Share Scan", "Data": subnet}).to_string(),
        )
        .await,
        Ok(())
    );
    let _ =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_close(rabbit_channel, rabbit_connection).await;
    if !publish_ok {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to queue the share scan.",
        )
            .into_response();
    }
    // The library page reloads on success.
    StatusCode::NO_CONTENT.into_response()
}

/// Admin action: remove a discovered network share. Library rows that
/// pointed at it are kept — `mm_library_dir` has no foreign key to
/// `mm_network_shares`, and the library table already renders a missing
/// share path as "Unknown". Redirects back to the library page.
pub async fn admin_library_share_delete(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(share_guid): Path<uuid::Uuid>,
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
    match mk_lib_database::mk_lib_database_network_share::mk_lib_database_network_share_delete(
        &state.sqlx_pool_rw,
        share_guid,
    )
    .await
    {
        Ok(()) => {
            tracing::info!(%share_guid, "admin deleted network share");
            Redirect::to("/admin/library").into_response()
        }
        Err(error) => {
            tracing::error!(?error, %share_guid, "admin share delete failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Unable to delete the share.",
            )
                .into_response()
        }
    }
}

pub async fn admin_library_share_directories(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Query(query): Query<ShareDirectoryBrowseQuery>,
) -> impl IntoResponse {
    if let Err(error) = mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(json!({
        "level": "info",
        "message": "Browsing share directories request received",
        "module": module_path!(),
        "function": "admin_library_share_directories",
        "payload": {},
    }))
    .await
    {
        eprintln!("loki push error: {error}");
    }
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::GET],
        false,
    )
    .requires(Rights::any([Rights::permission("Admin::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error": "Not authorized"})),
        );
    }
    if let Err(error) = mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(json!({
        "level": "info",
        "message": "Share directory request authorized",
        "module": module_path!(),
        "function": "admin_library_share_directories",
        "payload": {},
    }))
    .await
    {
        eprintln!("loki push error: {error}");
    }
    let share_info =
        match mk_lib_database::mk_lib_database_network_share::mk_lib_database_network_share_detail(
            &state.sqlx_pool_ro,
            query.share_guid,
        )
        .await
        {
            Ok(data) => data,
            Err(_) => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error": "Share information not found"})),
                );
            }
        };
    if let Err(error) = mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(json!({
        "level": "info",
        "message": "Loaded share details for directory browse",
        "module": module_path!(),
        "function": "admin_library_share_directories",
        "payload": {"share_guid": query.share_guid.to_string()},
    }))
    .await
    {
        eprintln!("loki push error: {error}");
    }
    let requested_path = query.path.unwrap_or_default();
    let cleaned_path = requested_path
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string();
    if cleaned_path.split('/').any(|segment| segment == "..") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Invalid path"})),
        );
    }
    // The path becomes part of an smbclient `-c` script (commands joined with
    // `;`, paths quoted with `"`). Reject characters that could break out of
    // the quoted `cd` argument and inject additional commands.
    if cleaned_path.contains([';', '"', '\n', '\r']) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Invalid path"})),
        );
    }

    let share_name = match mk_lib_database::mk_lib_database_network_share::parse_share_name(
        &share_info.mm_network_share_path,
    ) {
        Some(name) => name,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "Share path is not a valid UNC path"})),
            );
        }
    };
    let share_uri = format!("//{}/{}", share_info.mm_network_share_ip, share_name);

    if let Err(error) = mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(json!({
        "level": "info",
        "message": "Loaded share_uri",
        "module": module_path!(),
        "function": "admin_library_share_directories",
        "payload": {"share_uri": &share_uri},
    }))
    .await
    {
        eprintln!("loki push error: {error}");
    }

    // Use an in-script `cd` rather than the `-D` flag. Some smbclient builds
    // process `-D` inconsistently when combined with `-c`, leaving the working
    // directory at the share root and returning the same top-level listing
    // regardless of the requested subdirectory. `cd "path"` inside `-c`
    // matches the working pattern in mk_lib_smb::mk_file_smb_client_tree_smbclient.
    //
    // Do NOT prepend `recurse OFF` / `prompt OFF`: in many smbclient builds
    // `recurse` is a no-arg toggle that ignores trailing tokens, so
    // `recurse OFF` actually flips recursion from OFF (the default) to ON.
    // That makes `ls` enumerate every subdirectory in the share and surface
    // them all in the picker regardless of the requested cwd.
    let mut smb_commands: Vec<String> = Vec::new();
    if !cleaned_path.is_empty() {
        smb_commands.push(format!("cd \"{}\"", cleaned_path));
    }
    smb_commands.push(String::from("ls"));

    let mut smb_command = Command::new("smbclient");
    smb_command
        .arg(share_uri.clone())
        .arg("-g")
        .arg("-c")
        .arg(smb_commands.join(";"));
    if let Some(workgroup) = share_info.mm_network_share_workgroup.as_deref()
        && !workgroup.is_empty()
    {
        smb_command.arg("-W").arg(workgroup);
    }
    if let Some(user) = share_info.mm_share_auth_user.as_deref() {
        let pass = share_info
            .mm_share_auth_password
            .as_deref()
            .unwrap_or_default();
        // The password goes through the PASSWD environment variable, not
        // `-U user%pass`: argv is world-readable via /proc on the host and
        // smbclient only scrubs the process title after startup (a race).
        // The env is readable only by the same user, and smbclient checks
        // PASSWD whenever no password is given on the command line.
        smb_command.arg("-U").arg(user).env("PASSWD", pass);
    } else {
        smb_command.arg("-N");
    }
    if let Err(error) = mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(json!({
        "level": "info",
        "message": "Running smbclient directory listing command",
        "module": module_path!(),
        "function": "admin_library_share_directories",
        // Log a credential-free summary: never the Command's Debug (it can
        // include env, which now carries PASSWD). The share URI and the
        // `cd`/`ls` script contain no secrets (the path was validated
        // above).
        "payload": {
            "command": "smbclient",
            "share_uri": share_uri,
            "script": smb_commands.join(";"),
        },
    }))
    .await
    {
        eprintln!("loki push error: {error}");
    }
    let smb_output = match smb_command.output().await {
        Ok(data) => data,
        Err(error) => {
            if let Err(loki_error) =
                mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(json!({
                    "level": "error",
                    "message": "smbclient execution failed",
                    "module": module_path!(),
                    "function": "admin_library_share_directories",
                    "payload": {"error": error.to_string()},
                }))
                .await
            {
                eprintln!("loki push error: {loki_error}");
            }
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({"error": "Unable to run smbclient"})),
            );
        }
    };

    if !smb_output.status.success() {
        let stdout_output = String::from_utf8_lossy(&smb_output.stdout).to_string();
        let stderr_output = String::from_utf8_lossy(&smb_output.stderr).to_string();
        let details_output = if stderr_output.is_empty() {
            stdout_output.clone()
        } else {
            stderr_output.clone()
        };
        let (status_u16, error_message) =
            classify_smbclient_browse_error(&stdout_output, &stderr_output);
        let status_code = StatusCode::from_u16(status_u16).unwrap_or(StatusCode::BAD_GATEWAY);
        if let Err(loki_error) = mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(json!({
            "level": "error",
            "message": "smbclient failed",
            "module": module_path!(),
            "function": "admin_library_share_directories",
            "payload": {
                "status_code": smb_output.status.code(),
                "classified_status": status_u16,
                "classified_message": error_message,
                "stdout": stdout_output,
                "stderr": stderr_output,
            },
        }))
        .await
        {
            eprintln!("loki push error: {loki_error}");
        }
        return (
            status_code,
            Json(json!({"error": error_message, "details": details_output})),
        );
    }

    let stdout_data = String::from_utf8_lossy(&smb_output.stdout).to_string();
    if let Err(error) = mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(json!({
        "level": "info",
        "message": "smbclient directory listing succeeded",
        "module": module_path!(),
        "function": "admin_library_share_directories",
        "payload": {"stdout_len": stdout_data.len()},
    }))
    .await
    {
        eprintln!("loki push error: {error}");
    }
    let mut directories = Vec::new();
    for line in stdout_data.lines() {
        // smbclient's `ls` is column-formatted regardless of `-g` (the grepable
        // flag only changes `-L` share-list output, not file listings). The
        // emitting format string in samba's display_finfo() is:
        //   "  %-30s%7.7s %8.0f  %s"
        //  = 2 spaces, name padded to >=30 cols, 7-col attrs, " ",
        //    8-col size, "  ", 24-col date "Day Mon DD HH:MM:SS YYYY".
        // Some smbclient builds also emit pipe-separated rows
        // (`<type>|<name>|<size>|<date>`); accept both shapes. Parse the
        // column form by trimming fixed-width fields off the right so internal
        // whitespace inside directory names is preserved verbatim.
        if let Some((type_field, rest)) = line.split_once('|')
            && type_field == "D"
        {
            let name = rest.split('|').next().unwrap_or_default();
            if !name.is_empty() && name != "." && name != ".." {
                directories.push(name.to_string());
                continue;
            }
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        // 2 + 30 + 7 + 1 + 8 + 2 + 24 = 74 minimum bytes.
        if trimmed.len() < 74 {
            continue;
        }
        let date_start = trimmed.len() - 24;
        if !is_smb_ls_date(&trimmed[date_start..]) {
            continue;
        }
        let head = &trimmed[..date_start];
        let head = match head.strip_suffix("  ") {
            Some(rest) => rest,
            None => continue,
        };
        if head.len() < 8 {
            continue;
        }
        // samba's `%8.0f` widens beyond 8 columns for sizes of 100MB+
        // (a 100GB file is 12 digits), so the size is the trailing digit
        // run, not a fixed-width field (mirrors mkmediascanner).
        let size_len = head.bytes().rev().take_while(u8::is_ascii_digit).count();
        if size_len == 0 {
            continue;
        }
        let (head, size_field) = head.split_at(head.len() - size_len);
        if size_field.parse::<u64>().is_err() {
            continue;
        }
        let head = head.trim_end_matches(' ');
        if head.len() < 7 {
            continue;
        }
        let (head, attrs_field) = head.split_at(head.len() - 7);
        let attrs = attrs_field.trim_start();
        if attrs.is_empty()
            || !attrs
                .chars()
                .all(|c| matches!(c, 'D' | 'A' | 'H' | 'S' | 'R' | 'N' | 'V'))
        {
            continue;
        }
        if !attrs.contains('D') {
            continue;
        }
        let name_padded = match head.strip_prefix("  ") {
            Some(rest) => rest,
            None => continue,
        };
        // %-30s right-pads the name with spaces to fill its field; SMB names
        // effectively cannot have trailing spaces (Windows strips them), so
        // dropping trailing ASCII spaces recovers the real name without
        // collapsing any internal whitespace.
        let filename = name_padded.trim_end_matches(' ');
        if filename.is_empty() || filename == "." || filename == ".." {
            continue;
        }
        directories.push(filename.to_string());
    }
    directories.sort_unstable();
    directories.dedup();

    let parent_path = cleaned_path
        .rsplit_once('/')
        .map(|(parent, _)| parent.to_string())
        .or_else(|| {
            if cleaned_path.is_empty() {
                None
            } else {
                Some(String::new())
            }
        });

    (
        StatusCode::OK,
        Json(json!(ShareDirectoryBrowseResponse {
            current_path: cleaned_path,
            parent_path,
            directories,
        })),
    )
}
