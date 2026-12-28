use crate::AppState;
use crate::mk_lib_database;
use crate::user_preferences;
use askama::Template;
use axum::extract::State;
use axum::{
    extract::Path,
    http::{Method, StatusCode},
    response::{Html, IntoResponse},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use mk_lib_common::mk_lib_common_enum_backup_type;
use sqlx::postgres::PgPool;

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_backup.html")]
struct TemplateBackupContext<'a> {
    template_data: &'a Vec<mk_lib_database::mk_lib_database_backup::DBBackupList>,
    template_backup_class: &'a Vec<(i32, String)>,
    template_data_exists: &'a bool,
    #[allow(dead_code)]
    pagination_bar: &'a String,
    page: &'a usize,
    template_data_cnpg_backups: &'a Vec<TemplateBackupCnpgContext>,
    template_cnpg_error: &'a String,
    page_title: Option<String>,
    signed_in: bool,
}

/// One CloudNativePG backup row for the admin backup page.
#[derive(Debug)]
struct TemplateBackupCnpgContext {
    template_cnpg_name: String,
    template_cnpg_cluster: String,
    template_cnpg_method: String,
    template_cnpg_phase: String,
    template_cnpg_created: String,
    template_cnpg_started: String,
    template_cnpg_stopped: String,
    template_cnpg_error: String,
    template_cnpg_destination: String,
}

pub async fn admin_backup(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path(page): Path<i64>,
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
        // TODO show local backups here as well
        let pagination_count =
            user_preferences::load_user_pagination_count(&state.sqlx_pool_ro, current_user.id)
                .await
                .unwrap_or(user_preferences::DEFAULT_PAGINATION_COUNT);
        let db_offset: i64 = (page.max(1) * pagination_count) - pagination_count;
        let total_pages: i64 =
            mk_lib_database::mk_lib_database_backup::mk_lib_database_backup_count(
                &state.sqlx_pool_ro,
            )
            .await
            .unwrap();
        let pagination_html = user_preferences::paginate_for_user(
            &state.sqlx_pool_ro,
            current_user.id,
            total_pages,
            page,
            "/admin/backup".to_string(),
            None,
            pagination_count,
        )
        .await
        .unwrap();
        let backup_list = mk_lib_database::mk_lib_database_backup::mk_lib_database_backup_read(
            &state.sqlx_pool_ro,
            db_offset,
            pagination_count,
        )
        .await
        .unwrap();
        let mut template_data_exists = false;
        if !backup_list.is_empty() {
            template_data_exists = true;
        }
        // CloudNativePG backups come from the Kubernetes API. If the service
        // account token is unavailable or the API rejects the request, show
        // the error instead of failing the whole page.
        let (cnpg_backups, cnpg_error) =
            match mk_lib_network::mk_lib_network_kubernetes::mk_lib_network_kubernetes_cnpg_backups(
                "cnpg-system",
            )
            .await
            {
                Ok(backups) => (
                    backups
                        .iter()
                        .map(|backup| TemplateBackupCnpgContext {
                            template_cnpg_name: backup.name.clone(),
                            template_cnpg_cluster: backup.cluster_name.clone().unwrap_or_default(),
                            template_cnpg_method: backup.method.clone().unwrap_or_default(),
                            template_cnpg_phase: backup.phase.clone().unwrap_or_default(),
                            template_cnpg_created: backup
                                .creation_timestamp
                                .clone()
                                .unwrap_or_default(),
                            template_cnpg_started: backup.started_at.clone().unwrap_or_default(),
                            template_cnpg_stopped: backup.stopped_at.clone().unwrap_or_default(),
                            template_cnpg_error: backup.error.clone().unwrap_or_default(),
                            template_cnpg_destination: backup
                                .destination_path
                                .clone()
                                .unwrap_or_default(),
                        })
                        .collect::<Vec<_>>(),
                    String::new(),
                ),
                Err(error) => (Vec::new(), error.to_string()),
            };
        let page_usize = page as usize;
        let template = TemplateBackupContext {
            template_data: &backup_list,
            template_backup_class: &mk_lib_common_enum_backup_type::BACKUP_CLASS.clone(),
            template_data_exists: &template_data_exists,
            pagination_bar: &pagination_html,
            page: &page_usize,
            template_data_cnpg_backups: &cnpg_backups,
            template_cnpg_error: &cnpg_error,
            page_title: Some("MediaKraken Admin Backup".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

/*
@blueprint_admin_backup.route("/admin_backup", methods=["GET", "POST"])
@common_global.jinja_template.template('bss_admin/bss_admin_backup.html.tera')
@common_global.auth.login_required
pub async fn url_bp_admin_backup(request):
    form = BSSBackupEditForm(request)
    errors = {}
    if request.method == 'POST':
        if form.validate_on_submit():
            print('validated', flush=True)
            print(request.form['backup'], flush=True)
            if request.form['backup'] == ['Update Backup']:
                pass
            else if request.form['backup'] == ['Submit Backup']:
                print('startbackup', flush=True)
                common_database.com_database_backup()
                request['flash']("Postgresql Database Backup Task Submitted.", "success")
        else:
            flash_errors(form)
    backup_enabled = False
    backup_files = []
    local_file_backups = common_file.com_file_dir_list(dir_name='/mediakraken/backup',
                                                       filter_text='dump', walk_dir=False,
                                                       skip_junk=False, file_size=True,
                                                       directory_only=False, file_modified=False)
    if local_file_backups != None:
        for backup_local in local_file_backups:
            backup_files.append((backup_local[0], 'Local',
                                 common_string.com_string_bytes2human(backup_local[1])))
    // TODO
    # # cloud backup list
    # if len(g.option_config_json['Cloud']) > 0:  # to see if the json has been populated
    #     cloud_handle = common_network_cloud.CommonLibCloud(g.option_config_json)
    #     for backup_cloud in cloud_handle.com_net_cloud_list_data_in_container(
    #             g.option_config_json['MediaKrakenServer']['BackupContainerName']):
    #         backup_files.append((backup_cloud.name, backup_cloud.type,
    #                              common_string.com_string_bytes2human(backup_cloud.size)))
    page, offset = common_pagination_bootstrap.com_pagination_page_calc(request)
    pagination = common_pagination_bootstrap.com_pagination_boot_html(page,
                                                                      url='/admin/admin_backup',
                                                                      item_count=len(backup_files),
                                                                      client_items_per_page=
                                                                      int(request.ctx.session[
                                                                              'per_page']),
                                                                      format_number=True)
    return {
        'form': form,
        'errors': errors,
        'backup_list': sorted(backup_files, reverse=True),
        'data_interval': ('Hours', 'Days', 'Weekly'),
        'data_class': common_network_cloud.com_libcloud_storage_provider_list(),
        'data_enabled': backup_enabled,
        'pagination_bar': pagination,
        'page': page,
        'per_page': int(request.ctx.session['per_page'])
    }


@blueprint_admin_backup.route('/admin_backup_delete', methods=["POST"])
@common_global.auth.login_required
pub async fn url_bp_admin_backup_delete(request):
    """
    Delete backup file action 'page'
    """
    file_path, file_type = request.form['id'].split('|')
    if file_type == "Local":
        os.remove(file_path)
    else:
        pass
        // do the actual delete
    return json.dumps({'status': 'OK'})


@blueprint_admin_backup.route('/admin_backup_restore/<backup_filename>', methods=["POST"])
@common_global.auth.login_required
pub async fn url_bp_admin_backup_restore(request, backup_filename):
    """
    run restore script on db container
    """
    # since I have to strip the first / as url_for gets mad
    common_database.com_database_restore(backup_filename.replace('*', '/'))
    return json.dumps({'status': 'OK'})

 */
