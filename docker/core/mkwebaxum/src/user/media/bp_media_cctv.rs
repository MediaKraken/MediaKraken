use crate::AppState;
use crate::mk_lib_database;
use askama::Template;
use axum::{
    extract::State,
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use sqlx::postgres::PgPool;

#[derive(Template)]
#[template(path = "bss_error/bss_error_401.html")]
struct TemplateError401Context {
    signed_in: bool,
}

#[derive(Debug)]
struct TemplateCctvCamera {
    template_camera_name: String,
    template_camera_feed: String,
    /// MJPEG feeds render through an <img> (a <video> element only decodes
    /// them as a stalled first frame); everything else (HLS and friends)
    /// goes to the <video> element.
    template_camera_is_mjpeg: bool,
}

/// The CCTV grid shows at most nine cameras (a 3x3 wall).
const CCTV_MAX_CAMERAS: usize = 9;

/// True for browser-playable MJPEG endpoints (".../mjpg/video.mjpg" and
/// friends); case-insensitive, query strings ignored.
fn is_mjpeg_feed(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let lowered = path.to_ascii_lowercase();
    lowered.ends_with(".mjpg") || lowered.ends_with(".mjpeg")
}

#[derive(Template)]
#[template(path = "bss_user/media/bss_user_media_cctv.html")]
struct TemplateCctvContext<'a> {
    template_data: &'a Vec<TemplateCctvCamera>,
    template_data_exists: &'a bool,
    page_title: Option<String>,
    is_admin: bool,
}

pub async fn user_media_cctv(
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
        // Saved ONVIF cameras (hardware page manages them), name order,
        // capped at the 3x3 grid. A failed read degrades to the empty
        // state — the page still renders with its hint.
        let saved = mk_lib_database::mk_lib_database_hardware_device::
            mk_lib_database_hardware_device_onvif_list(&state.sqlx_pool_ro)
            .await
            .unwrap_or_else(|error| {
                eprintln!("ONVIF camera list read failed: {error}");
                Vec::new()
            });
        let camera_list: Vec<TemplateCctvCamera> = saved
            .iter()
            .take(CCTV_MAX_CAMERAS)
            .map(|device| TemplateCctvCamera {
                template_camera_name: device.device_name.clone(),
                template_camera_feed: device.device_stream_url.clone(),
                template_camera_is_mjpeg: is_mjpeg_feed(&device.device_stream_url),
            })
            .collect();
        let mut template_data_exists = false;
        if !camera_list.is_empty() {
            template_data_exists = true;
        }
        let template = TemplateCctvContext {
            is_admin: current_user.is_authenticated()
                && current_user.permissions.contains("Admin::View"),
            template_data: &camera_list,
            template_data_exists: &template_data_exists,
            page_title: Some("MediaKraken CCTV".to_string()),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}
