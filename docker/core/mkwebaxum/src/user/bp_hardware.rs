use crate::AppState;
use crate::mk_lib_database;
use askama::Template;
use axum::extract::State;
use axum::{
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use sqlx::postgres::PgPool;
use std::time::Duration;
use tokio::time::timeout;

#[derive(Template)]
#[template(path = "bss_error/bss_error_401.html")]
struct TemplateError401Context {
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_user/hardware/bss_user_hardware.html")]
struct TemplateUserHardwareContext<'a> {
    template_data_phue_exists: &'a bool,
    page_title: Option<String>,
    is_admin: bool,
}

pub async fn user_hardware(
    State(_state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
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
        let phue_exists: bool = true;
        let template = TemplateUserHardwareContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data_phue_exists: &phue_exists,
            page_title: Some("MediaKraken Hardware".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

#[derive(Template)]
#[template(path = "bss_user/hardware/bss_user_hardware_phue.html")]
struct TemplateUserHardwarePhueContext {
    template_data_phue: i32,
    page_title: Option<String>,
    is_admin: bool,
}

pub async fn user_hardware_phue(
    State(_state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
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
        let template = TemplateUserHardwarePhueContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data_phue: 0,
            page_title: Some("MediaKraken Hardware".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

/// One discovered Chromecast from the mDNS scan.
#[derive(Debug)]
struct ChromecastRow {
    hostname: String,
    address: String,
    /// The address without its port, for the saved-device record.
    ip: String,
}

#[derive(Template)]
#[template(path = "bss_user/hardware/bss_user_hardware_chromecast.html")]
struct TemplateUserHardwareChromecastContext<'a> {
    template_data_devices: &'a Vec<ChromecastRow>,
    template_data_saved:
        &'a Vec<mk_lib_database::mk_lib_database_hardware_device::DBChromecastDevice>,
    template_data_note: &'a String,
    page_title: Option<String>,
    is_admin: bool,
}

/// Live mDNS scan for Chromecast devices. The library listens for a fixed
/// 15 second window, so this page intentionally takes up to ~15s; the
/// template tells the user it is a network scan.
pub async fn user_hardware_chromecast(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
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
        let mut note = String::new();
        let devices: Vec<ChromecastRow> =
            match mk_lib_hardware::mk_lib_hardware_chromecast::mk_hardware_chromecast_discover()
                .await
            {
                Ok(found) => found
                    .into_iter()
                    .map(|d| {
                        let ip = d
                            .address
                            .split_once(':')
                            .map_or(d.address.clone(), |(host, _)| host.to_string());
                        ChromecastRow {
                            hostname: d.hostname,
                            address: d.address,
                            ip,
                        }
                    })
                    .collect(),
                Err(error) => {
                    eprintln!("Chromecast discovery failed: {error}");
                    note = "Chromecast discovery failed; multicast may be unavailable in this network.".to_string();
                    Vec::new()
                }
            };
        let saved = mk_lib_database::mk_lib_database_hardware_device::
            mk_lib_database_hardware_device_chromecast_list(&state.sqlx_pool_ro)
            .await
            .unwrap_or_else(|error| {
                eprintln!("Saved Chromecast read failed: {error}");
                Vec::new()
            });

        let template = TemplateUserHardwareChromecastContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data_devices: &devices,
            template_data_saved: &saved,
            template_data_note: &note,
            page_title: Some("MediaKraken Hardware - Chromecast".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

/// Body of the Add / Remove requests from the Chromecast page.
#[derive(serde::Deserialize)]
pub struct ChromecastDeviceForm {
    pub name: String,
    pub ip: String,
}

/// Save a discovered Chromecast into mm_hardware_device so the Cast button
/// on media pages can target it. Duplicate name+IP rows are ignored.
pub async fn user_hardware_chromecast_add(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    axum::Json(form): axum::Json<ChromecastDeviceForm>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        StatusCode::UNAUTHORIZED.into_response()
    } else {
        match mk_lib_database::mk_lib_database_hardware_device::
            mk_lib_database_hardware_device_chromecast_add(
                &state.sqlx_pool_rw,
                form.name,
                form.ip,
            )
            .await
        {
            Ok(_inserted) => StatusCode::OK.into_response(),
            Err(error) => {
                tracing::error!(%error, "chromecast device add failed");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }
}

/// Remove a saved Chromecast from mm_hardware_device.
pub async fn user_hardware_chromecast_delete(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    axum::extract::Path(guid): axum::extract::Path<uuid::Uuid>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        StatusCode::UNAUTHORIZED.into_response()
    } else {
        match mk_lib_database::mk_lib_database_hardware_device::
            mk_lib_database_hardware_device_delete_by_guid(&state.sqlx_pool_rw, guid)
            .await
        {
            Ok(()) => StatusCode::OK.into_response(),
            Err(error) => {
                tracing::error!(%error, "chromecast device delete failed");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }
}

/// One discovered HDHomeRun channel: (guide number, guide name, stream url).
type TvtunerChannelRow = (String, String, String);

#[derive(Template)]
#[template(path = "bss_user/hardware/bss_user_hardware_tvtuner.html")]
struct TemplateUserHardwareTvtunerContext<'a> {
    template_data_tuners: &'a Vec<String>,
    template_data_channels: &'a Vec<TvtunerChannelRow>,
    template_data_note: &'a String,
    page_title: Option<String>,
    is_admin: bool,
}

/// Live SSDP scan for HDHomeRun tuners, followed by a per-tuner lineup fetch
/// (capped so unresponsive tuners cannot stall the page).
pub async fn user_hardware_tvtuner(
    State(_state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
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
        let mut note = String::new();
        let tuners: Vec<String> =
            mk_lib_hardware::mk_lib_hardware_hdhomerun::mk_lib_hardware_hdhomerun_discover()
                .await
                .into_iter()
                .map(|location| location.to_string())
                .collect();

        let mut channels: Vec<TvtunerChannelRow> = Vec::new();
        if !tuners.is_empty() {
            match timeout(
                Duration::from_secs(15),
                mk_lib_hardware::mk_lib_hardware_hdhomerun::mk_lib_hardware_hdhomerun_channel_discover(),
            )
            .await
            {
                Ok(found) => {
                    channels = found
                        .into_iter()
                        .map(|c| (c.guide_number, c.guide_name, c.stream_url))
                        .collect()
                }
                Err(_) => {
                    note = "Fetching the channel lineups timed out.".to_string();
                }
            }
        }

        let template = TemplateUserHardwareTvtunerContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data_tuners: &tuners,
            template_data_channels: &channels,
            template_data_note: &note,
            page_title: Some("MediaKraken Hardware - TV Tuner".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

#[derive(Template)]
#[template(path = "bss_user/hardware/bss_user_hardware_globalcache.html")]
struct TemplateUserHardwareGlobalcacheContext<'a> {
    template_data_devices: &'a Vec<mk_lib_database::mk_lib_database_hardware_device::DBDeviceList>,
    template_data_total: usize,
    template_data_note: &'a String,
    page_title: Option<String>,
    is_admin: bool,
}

/// The GlobalCache hardware catalog (mm_hardware_model), imported by the
/// mkglobalcache app. Capped client-side so a large import cannot stall the
/// page render.
pub async fn user_hardware_globalcache(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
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
        const MAX_ROWS: usize = 200;
        let mut note = String::new();
        let all_devices =
            match mk_lib_database::mk_lib_database_hardware_device::mk_lib_database_hardware_device_read(
                &state.sqlx_pool_ro,
            )
            .await
            {
                Ok(rows) => rows,
                Err(error) => {
                    eprintln!("GlobalCache hardware read failed: {error}");
                    note = "Reading the GlobalCache hardware database failed.".to_string();
                    Vec::new()
                }
            };
        let total = all_devices.len();
        let devices: Vec<mk_lib_database::mk_lib_database_hardware_device::DBDeviceList> =
            all_devices.into_iter().take(MAX_ROWS).collect();

        let template = TemplateUserHardwareGlobalcacheContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data_devices: &devices,
            template_data_total: total,
            template_data_note: &note,
            page_title: Some("MediaKraken Hardware - GlobalCache".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

#[derive(Template)]
#[template(path = "bss_user/hardware/bss_user_hardware_dlna.html")]
struct TemplateUserHardwareDlnaContext {
    page_title: Option<String>,
    is_admin: bool,
}

/// DLNA renderer discovery is not wired up yet: the library's discover
/// function logs findings instead of returning them, and no database table
/// stores discovered renderers. The page shows that state honestly.
pub async fn user_hardware_dlna(
    State(_state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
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
        let template = TemplateUserHardwareDlnaContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            page_title: Some("MediaKraken Hardware - DLNA".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

#[derive(Template)]
#[template(path = "bss_user/hardware/bss_user_hardware_onvif.html")]
struct TemplateUserHardwareOnvifContext<'a> {
    template_data_saved: &'a Vec<mk_lib_database::mk_lib_database_hardware_device::DBOnvifDevice>,
    page_title: Option<String>,
    is_admin: bool,
}

/// Saved OnVif cameras, for management. In-page discovery is not wired up:
/// the library's onvif module is not compiled in the published crate (the
/// hardware scanner's WS-Discovery sweep stays log-only), so cameras are
/// added manually with the stream URL the CCTV grid plays.
pub async fn user_hardware_onvif(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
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
        let saved = mk_lib_database::mk_lib_database_hardware_device::
            mk_lib_database_hardware_device_onvif_list(&state.sqlx_pool_ro)
            .await
            .unwrap_or_else(|error| {
                eprintln!("Saved OnVif read failed: {error}");
                Vec::new()
            });
        let template = TemplateUserHardwareOnvifContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data_saved: &saved,
            page_title: Some("MediaKraken Hardware - OnVif Cameras".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

/// Body of the Add request from the OnVif page. `model` and `stream_url`
/// are optional (the CCTV tile shows "No stream configured" without one).
#[derive(serde::Deserialize)]
pub struct OnvifCameraForm {
    pub name: String,
    pub model: String,
    pub ip: String,
    pub stream_url: String,
}

/// Save an OnVif camera into mm_hardware_device so the CCTV grid can render
/// it. Duplicate name+IP rows are ignored.
pub async fn user_hardware_onvif_add(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    axum::Json(form): axum::Json<OnvifCameraForm>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        StatusCode::UNAUTHORIZED.into_response()
    } else {
        let name = form.name.trim().to_string();
        if name.is_empty() || form.ip.trim().is_empty() {
            return StatusCode::BAD_REQUEST.into_response();
        }
        match mk_lib_database::mk_lib_database_hardware_device::
            mk_lib_database_hardware_device_onvif_add(
                &state.sqlx_pool_rw,
                name,
                form.model.trim().to_string(),
                form.ip.trim().to_string(),
                form.stream_url.trim().to_string(),
            )
            .await
        {
            Ok(_inserted) => StatusCode::OK.into_response(),
            Err(error) => {
                tracing::error!(%error, "onvif device add failed");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }
}

/// Remove a saved OnVif camera from mm_hardware_device.
pub async fn user_hardware_onvif_delete(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    axum::extract::Path(guid): axum::extract::Path<uuid::Uuid>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        StatusCode::UNAUTHORIZED.into_response()
    } else {
        match mk_lib_database::mk_lib_database_hardware_device::
            mk_lib_database_hardware_device_delete_by_guid(&state.sqlx_pool_rw, guid)
            .await
        {
            Ok(()) => StatusCode::OK.into_response(),
            Err(error) => {
                tracing::error!(%error, %guid, "onvif device delete failed");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }
}
