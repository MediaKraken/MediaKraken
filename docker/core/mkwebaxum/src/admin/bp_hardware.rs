use crate::AppState;
use crate::mk_lib_database;
use askama::Template;
use axum::extract::{Form, State};
use axum::{
    http::{Method, StatusCode},
    response::{Html, IntoResponse, Redirect},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use serde::Deserialize;
use sqlx::postgres::PgPool;

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_hardware.html")]
struct AdminHardwareTemplate<'a> {
    template_data: &'a Vec<mk_lib_database::mk_lib_database_hardware_device::DBHardwareDevice>,
    #[allow(dead_code)]
    template_data_exists: &'a bool,
    page_title: Option<String>,
    signed_in: bool,
}

pub async fn admin_hardware(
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
        // Every saved device row from mm_hardware_device (Chromecast, Onvif,
        // anything the scanner or the user pages have persisted), projected
        // from mm_device_json.
        let hardware_list =
            mk_lib_database::mk_lib_database_hardware_device::
                mk_lib_database_hardware_device_list_all(&state.sqlx_pool_ro)
                .await
                .unwrap_or_else(|error| {
                    eprintln!("Hardware device list read failed: {error}");
                    Vec::new()
                });
        let mut hardware_data: bool = false;
        if !hardware_list.is_empty() {
            hardware_data = true;
        }
        let template = AdminHardwareTemplate {
            template_data: &hardware_list,
            template_data_exists: &hardware_data,
            page_title: Some("MediaKraken Admin Hardware".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

#[derive(Deserialize)]
pub struct HardwareScanInput {
    pub subnet: String,
}

/// Queue a hardware scan on the given subnet via the mkhardwarescanner queue.
pub async fn admin_hardware_scan(
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Form(input_data): Form<HardwareScanInput>,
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
    let subnet = input_data.subnet.trim().to_string();
    if subnet.is_empty() {
        return (StatusCode::BAD_REQUEST, "subnet is required.").into_response();
    }
    // The scanner parses this as an IPv4 CIDR and derives its bind
    // interface from it, so reject anything that is not a valid CIDR here
    // rather than queueing garbage (hostnames, bare IPs, etc.).
    if subnet.parse::<ipnetwork::Ipv4Network>().is_err() {
        return (
            StatusCode::BAD_REQUEST,
            "subnet must be a valid IPv4 CIDR block (e.g. 192.168.1.0/24).",
        )
            .into_response();
    }
    let payload = serde_json::json!({ "Subnet": subnet }).to_string();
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
            "mkhardwarescanner",
            payload,
        )
        .await,
        Ok(())
    );
    let _ =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_close(rabbit_channel, rabbit_connection).await;
    if !publish_ok {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to queue the hardware scan.",
        )
            .into_response();
    }
    Redirect::to("/admin/hardware").into_response()
}

/// Remove a device row from mm_hardware_device by guid (the admin hardware
/// page's per-row delete). POST, not GET: the same-origin CSRF middleware
/// only inspects state-changing methods.
pub async fn admin_hardware_device_delete(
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
    .requires(Rights::any([Rights::permission("Admin::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        StatusCode::UNAUTHORIZED.into_response()
    } else {
        match mk_lib_database::mk_lib_database_hardware_device::
            mk_lib_database_hardware_device_delete_by_guid(&state.sqlx_pool_rw, guid).await
        {
            Ok(()) => StatusCode::OK.into_response(),
            Err(error) => {
                tracing::error!(%error, "hardware device delete failed");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }
}

/*
@blueprint_admin_hardware.route("/admin_hardware", methods=["GET", "POST"])
@common_global.jinja_template.template('bss_admin/bss_admin_hardware.html')
@common_global.auth.login_required
pub async fn url_bp_admin_hardware(request):
    if request.method == 'POST':
        # submit the message
        common_network_pika.com_net_pika_send({'Type': 'Hardware Scan'},
                                              rabbit_host_name='mkstack-rabbitmq',
                                              exchange_name='mkque_hardware_ex',
                                              route_key='mkhardware')
        request['flash']("Scheduled hardware scan.", "success")
    chromecast_list = []
    db_connection = await request.app.db_pool.acquire()
    for row_data in await request.app.db_functions.db_device_list('Chromecast',
                                                                  db_connection=db_connection):
        if row_data['mm_device_json']['Model'] == 'Eureka Dongle':
            device_model = 'Chromecast'
        else:
            device_model = row_data['mm_device_json']['Model']
        chromecast_list.append((row_data['mm_device_id'],
                                row_data['mm_device_json']['Name'],
                                device_model,
                                row_data['mm_device_json']['IP'],
                                True))
    tv_tuners = []
    for row_data in await request.app.db_functions.db_device_list('tvtuner',
                                                                  db_connection=db_connection):
        tv_tuners.append((row_data['mm_device_id'], row_data['mm_device_json']['HWModel']
                          + " (" + row_data['mm_device_json']['Model'] + ")",
                          row_data['mm_device_json']['IP'],
                          len(row_data['mm_device_json']['Channels']),
                          row_data['mm_device_json']['Firmware'],
                          row_data['mm_device_json']['Active']))
    await request.app.db_pool.release(db_connection)
    return {
        'data_chromecast': chromecast_list,
        'data_tuners': tv_tuners,
    }


@blueprint_admin_hardware.route('/admin_hardware_chromecast_delete', methods=["POST"])
@common_global.auth.login_required
pub async fn url_bp_admin_hardware_chromecast_delete(request):
    """
    Delete action 'page'
    """
    db_connection = await request.app.db_pool.acquire()
    await request.app.db_functions.db_device_delete(request.form['id'], db_connection=db_connection)
    await request.app.db_pool.release(db_connection)
    return json.dumps({'status': 'OK'})


@blueprint_admin_hardware.route("/admin_hardware_chromecast_edit", methods=["GET", "POST"])
@common_global.jinja_template.template('bss_admin/bss_admin_hardware_chromecast_edit.html')
@common_global.auth.login_required
pub async fn url_bp_admin_hardware_chromecast_edit(request):
    """
    allow user to edit chromecast
    """
    form = BSSChromecastEditForm(request)
    if request.method == 'POST':
        if form.validate_on_submit():
            if request.form['action_type'] == 'Add':
                # verify it doesn't exit and add
                db_connection = await request.app.db_pool.acquire()
                if await request.app.db_functions.db_device_check(request.form['name'],
                                                                  request.form['ipaddr'],
                                                                  db_connection=db_connection) == 0:
                    request.app.db_functions.db_device_upsert('cast',
                                                              json.dumps(
                                                                  {'Name': request.form['name'],
                                                                   'Model': "NA",
                                                                   'IP': request.form['ipaddr']}),
                                                              db_connection=db_connection)
                    await request.app.db_pool.release(db_connection)
                    return redirect(request.app.url_for('admins_chromecasts.admin_chromecast'))
                else:
                    request['flash']("Chromecast already in database.", 'error')
                    await request.app.db_pool.release(db_connection)
                    return redirect(
                        request.app.url_for('admins_chromecasts.admin_chromecast_edit_page'))
        else:
            flash_errors(form)
    return {
        'form': form
    }


@blueprint_admin_hardware.route("/admin_hardware_tvtuner_edit", methods=["GET", "POST"])
@common_global.jinja_template.template('bss_admin/bss_admin_hardware_tuner_edit.html')
@common_global.auth.login_required
pub async fn url_bp_admin_hardware_tvtuner_edit(request):
    """
    allow user to edit tuner
    """
    form = BSSTVTunerEditForm(request)
    if request.method == 'POST':
        if form.validate_on_submit():
            if request.form['action_type'] == 'Add':
                # verify it doesn't exit and add
                db_connection = await request.app.db_pool.acquire()
                if await request.app.db_functions.db_device_check(request.form['name'],
                                                                  request.form['ipaddr'],
                                                                  db_connection) == 0:
                    await request.app.db_functions.db_device_upsert('tvtuner',
                                                                    json.dumps(
                                                                        {'Name': request.form[
                                                                            'name'],
                                                                         'Model': "NA",
                                                                         'IP': request.form[
                                                                             'ipaddr']}),
                                                                    db_connection)
                    await request.app.db_pool.release(db_connection)
                    return redirect(request.app.url_for('admins_tvtuners.admin_tvtuners'))
                else:
                    request['flash']("TV Tuner already in database.", 'error')
                    await request.app.db_pool.release(db_connection)
                    return redirect(
                        request.app.url_for('admins_tvtuners.admin_tuner_edit_page'))
        else:
            flash_errors(form)
    return {
        'form': form
    }


@blueprint_admin_hardware.route('/admin_hardware_tvtuner_delete', methods=["POST"])
@common_global.auth.login_required
pub async fn url_bp_admin_hardware_tvtuner_delete(request):
    """
    Delete action 'page'
    """
    db_connection = await request.app.db_pool.acquire()
    await request.app.db_functions.db_device_delete(request.form['id'], db_connection=db_connection)
    await request.app.db_pool.release(db_connection)
    return json.dumps({'status': 'OK'})

 */
