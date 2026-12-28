use crate::AppState;
use crate::axum_custom_filters::filters;
use crate::mk_lib_database;
use crate::user_preferences;
use askama::Template;
use axum::extract::State;
use axum::{
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use mk_lib_common;
use mk_lib_network;
use serde::Serialize;
use sqlx::Row;
use sqlx::postgres::PgPool;

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
}

#[derive(Serialize)]
struct TemplateHomeStreamListContext {
    template_stream_user: String,
    template_stream_media: String,
    template_stream_device: String,
    template_stream_time: String,
}

#[derive(Serialize)]
struct TemplateHomeScanListContext {
    template_scan_path: String,
    template_scan_status: String,
    template_scan_percentage: String,
}

#[derive(Serialize)]
struct TemplateHomeActiveUserContext {
    template_active_user_name: String,
    template_active_user_expires: String,
    template_active_user_last_ip: String,
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_home.html")]
struct TemplateHomeContext<'a> {
    template_data_server_info_server_name: &'a serde_json::Value,
    template_data_server_uptime: &'a String,
    template_data_server_info_server_ip_external: &'a String,
    template_data_server_info_server_version: &'a String,
    template_data_count_media_files: i64,
    template_data_count_matched_media: i64,
    template_data_count_meta_fetch: i64,
    template_data_count_streamed_media: i64,
    template_data_number_format_language: &'a String,
    template_server_notifications:
        &'a Vec<mk_lib_database::mk_lib_database_notification::DBNotificationList>,
    #[allow(dead_code)]
    template_server_streams: &'a Vec<TemplateHomeStreamListContext>,
    #[allow(dead_code)]
    template_server_users: &'a Vec<mk_lib_database::mk_lib_database_user::DBUserList>,
    template_data_active_users: &'a Vec<TemplateHomeActiveUserContext>,
    template_data_scan_info: &'a Vec<TemplateHomeScanListContext>,
    template_data_scanning_active: bool,
    page_title: Option<String>,
    signed_in: bool,
}

pub async fn admin_home(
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
        let reply_html = template.render().unwrap();
        (StatusCode::FORBIDDEN, Html(reply_html).into_response())
    } else {
        let notification_list =
            mk_lib_database::mk_lib_database_notification::mk_lib_database_notification_read(
                &state.sqlx_pool_ro,
                0,
                9999,
            )
            .await
            .unwrap();
        let user_list = mk_lib_database::mk_lib_database_user::mk_lib_database_user_read(
            &state.sqlx_pool_ro,
            0,
            9999,
        )
        .await
        .unwrap();
        let option_status_row =
            mk_lib_database::mk_lib_database_option_status::mk_lib_database_option_status_read(
                &state.sqlx_pool_ro,
            )
            .await
            .unwrap();
        let option_json: serde_json::Value = option_status_row.get("mm_options_json");
        let _status_json: serde_json::Value = option_status_row.get("mm_status_json");
        let boot_seconds: libc::timeval = sys_info::boottime().unwrap();
        let boot_duration = chrono::Duration::seconds(boot_seconds.tv_sec);
        let external_ip = match mk_lib_network::mk_lib_network::mk_data_from_url(
            "https://myexternalip.com/raw".to_string(),
        )
        .await
        {
            Ok(ip) => ip,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "failed to fetch external IP from myexternalip.com; using fallback"
                );
                "unavailable".to_string()
            }
        };
        let server_streams = Vec::new();
        // A scan is "active" while a library path's status is anything other
        // than the scanner's terminal "File scan complete" value (the column
        // is nullable and the last status is kept after a scan ends).
        let library_statuses =
            mk_lib_database::mk_lib_database_library::mk_lib_database_library_path_status(
                &state.sqlx_pool_ro,
            )
            .await
            .unwrap_or_default();
        let server_scans: Vec<TemplateHomeScanListContext> = library_statuses
            .into_iter()
            .filter_map(|status_row| {
                let status_value: serde_json::Value =
                    serde_json::from_str(&status_row.mm_media_dir_status).unwrap_or_default();
                let status_text = status_value["Status"].as_str()?;
                if status_text == "File scan complete" {
                    return None;
                }
                let percentage = status_value["Pct"].as_f64().unwrap_or(0.0);
                Some(TemplateHomeScanListContext {
                    template_scan_path: status_row.mm_media_dir_path,
                    template_scan_status: status_text.to_string(),
                    template_scan_percentage: format!("{:.0}%", percentage),
                })
            })
            .collect();
        let number_format_language = user_preferences::load_user_number_format_language(
            &state.sqlx_pool_ro,
            current_user.id,
        )
        .await
        .unwrap_or_else(|_| user_preferences::DEFAULT_NUMBER_FORMAT_LANGUAGE.to_string());
        let media_files_count =
            mk_lib_database::database_media::mk_lib_database_media::mk_lib_database_media_known_count(
                &state.sqlx_pool_ro,
            )
            .await
            .unwrap();
        let matched_media_count =
            mk_lib_database::database_media::mk_lib_database_media::mk_lib_database_media_matched_count(
                &state.sqlx_pool_ro,
            )
            .await
            .unwrap();
        let meta_fetch_count = mk_lib_database::database_metadata::mk_lib_database_metadata_download_queue::mk_lib_database_metadata_download_count(
            &state.sqlx_pool_ro,
        )
        .await
        .unwrap();
        // Currently signed-in users: unexpired rows from the axum-session
        // store (mm_session) mapped back to usernames. The session column
        // holds the plain SessionData JSON
        // {"data":{"user_auth_session_id":"<user id>"},"longterm":bool}.
        let mut active_users: Vec<TemplateHomeActiveUserContext> = Vec::new();
        let session_rows =
            mk_lib_database::mk_lib_database_user::mk_lib_database_user_active_sessions(
                &state.sqlx_pool_ro,
            )
            .await
            .unwrap_or_default();
        // First pass: pull the user id out of each session so the last IPs
        // can be fetched for all of them in one query (the recorded login
        // IP outlives the session row, so it also answers "where did this
        // user last connect from" for signed-out users).
        let mut session_user_pairs: Vec<(Option<i64>, i64)> = Vec::new();
        for (expires, session_json) in &session_rows {
            let session_value: serde_json::Value =
                serde_json::from_str(session_json).unwrap_or_default();
            let Some(user_id_str) = session_value["data"]["user_auth_session_id"].as_str() else {
                continue;
            };
            let Ok(user_id) = user_id_str.parse::<i64>() else {
                continue;
            };
            session_user_pairs.push((*expires, user_id));
        }
        let user_ids: Vec<i64> = session_user_pairs.iter().map(|(_, id)| *id).collect();
        let last_ip_map: std::collections::HashMap<i64, String> =
            mk_lib_database::mk_lib_database_user::mk_lib_database_user_last_ips(
                &state.sqlx_pool_ro,
                &user_ids,
            )
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();
        for (expires, user_id) in session_user_pairs {
            let Some(user) =
                mk_lib_database::mk_lib_database_user::User::get_user(user_id, &state.sqlx_pool_ro)
                    .await
                    .ok()
                    .flatten()
            else {
                continue;
            };
            let expires_display = match expires {
                Some(timestamp) => chrono::DateTime::<chrono::Utc>::from_timestamp(timestamp, 0)
                    .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
                    .unwrap_or_else(|| "unknown".to_string()),
                None => "no expiry".to_string(),
            };
            let last_ip_display = last_ip_map
                .get(&user_id)
                .cloned()
                .unwrap_or_else(|| "unknown".to_string());
            active_users.push(TemplateHomeActiveUserContext {
                template_active_user_name: user.username,
                template_active_user_expires: expires_display,
                template_active_user_last_ip: last_ip_display,
            });
        }
        let template = TemplateHomeContext {
            template_data_server_info_server_name: &option_json["MediaKrakenServer"]["Server Name"],
            // following boottime only compiles #[cfg(not(windows))] in this case is fine
            template_data_server_uptime: &format!(
                "{}d {:02}:{:02}:{:02}",
                boot_duration.num_days(),
                boot_duration.num_hours() % 24,
                boot_duration.num_minutes() % 60,
                boot_duration.num_seconds() % 60,
            ),
            template_data_server_info_server_ip_external: &external_ip,
            template_data_server_info_server_version:
                &mk_lib_common::mk_lib_common_version::WEB_VERSION.to_string(),
            template_data_count_media_files: media_files_count,
            template_data_count_matched_media: matched_media_count,
            template_data_count_meta_fetch: meta_fetch_count,
            template_data_count_streamed_media: 0,
            template_data_number_format_language: &number_format_language,
            template_server_notifications: &notification_list,
            template_server_streams: &server_streams,
            template_server_users: &user_list,
            template_data_active_users: &active_users,
            template_data_scan_info: &server_scans,
            template_data_scanning_active: !server_scans.is_empty(),
            page_title: Some("MediaKraken Admin".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

/*
pub async fn url_bp_admin(request):
    data_server_info_server_name = 'Spoots Media'
    nic_data = []
    for key, value in common_network.mk_network_ip_addr().items():
        nic_data.append(key + ' ' + value[0][1])
    data_alerts_dismissable = []
    data_alerts = []
    # read in the notifications
    db_connection = await request.app.db_pool.acquire()
    for row_data in await request.app.db_functions.db_notification_read(
            db_connection=db_connection):
        if row_data['mm_notification_dismissable']:  # check for dismissable
            data_alerts_dismissable.append((row_data['mm_notification_guid'],
                                            row_data['mm_notification_text'],
                                            row_data['mm_notification_time']))
        else:
            data_alerts.append((row_data['mm_notification_guid'],
                                row_data['mm_notification_text'],
                                row_data['mm_notification_time']))
    data_transmission_active = False
    row_data = await request.app.db_functions.db_opt_json_read(db_connection=db_connection)
    if row_data['Docker Instances']['transmission'] is True:
        data_transmission_active = True
    # set the scan info
    data_scan_info = []
    scanning_json = await request.app.db_functions.db_status_json_read(db_connection=db_connection)
    if 'Status' in scanning_json:
        data_scan_info.append(('System', scanning_json['Status'], scanning_json['Pct']))
    for row_data in await request.app.db_functions.db_library_path_status(
            db_connection=db_connection):
        data_scan_info.append((row_data['mm_media_dir_path'],
                               row_data['mm_media_dir_status']['Status'],
                               row_data['mm_media_dir_status']['Pct']))
    if os.environ['SWARMIP'] != 'None':
        mediakraken_ip = os.environ['SWARMIP']
    else:
        mediakraken_ip = os.environ['HOST_IP']
    user_count = common_internationalization.com_inter_number_format(
        await request.app.db_functions.db_user_count(db_connection=db_connection))
    media_file_count = common_internationalization.com_inter_number_format(
        await request.app.db_functions.db_media_known_count(db_connection=db_connection))
    media_matched_count = common_internationalization.com_inter_number_format(
        await request.app.db_functions.db_media_matched_count(db_connection=db_connection))
    media_library_count = common_internationalization.com_inter_number_format(
        await request.app.db_functions.db_table_count(table_name='mm_media_dir',
                                                      db_connection=db_connection))
    metadata_to_fetch = common_internationalization.com_inter_number_format(
        await request.app.db_functions.db_table_count(table_name='mm_download_que',
                                                      db_connection=db_connection))
    await request.app.db_pool.release(db_connection)
    return {
        'data_user_count': user_count,
        'data_server_info_server_name': data_server_info_server_name,
        'data_host_ip': mediakraken_ip,
        'data_server_info_server_ip': nic_data,
        'data_server_info_server_ip_external': outside_ip,
        'data_server_info_server_version': common_version.APP_VERSION,
        'data_server_uptime': common_system.com_system_uptime(),
        'data_active_streams': common_internationalization.com_inter_number_format(0),
        'data_alerts_dismissable': data_alerts_dismissable,
        'data_alerts': data_alerts,
        'data_count_media_files': media_file_count,
        'data_count_matched_media': media_matched_count,
        'data_count_streamed_media': common_internationalization.com_inter_number_format(0),
        'data_library': media_library_count,
        'data_transmission_active': data_transmission_active,
        'data_scan_info': data_scan_info,
        'data_count_meta_fetch': metadata_to_fetch,
    }
 */
