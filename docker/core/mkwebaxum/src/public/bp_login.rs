use crate::AppState;
use crate::mk_lib_database;
use askama::Template;
use axum::{
    extract::{ConnectInfo, Form, State},
    http::HeaderMap,
    response::{Html, IntoResponse, Redirect},
};
use axum_flash::{Flash, IncomingFlashes};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use reqwest::StatusCode;
use serde::Deserialize;
use sqlx::postgres::PgPool;
use std::net::SocketAddr;
use tokio::task;

#[derive(Template)]
#[template(path = "bss_public/bss_public_login.html")]
struct LoginTemplate {
    flash_messages: Vec<String>,
}

#[derive(Deserialize)]
struct AuthyVerifyResponse {
    success: Option<String>,
}

pub async fn public_login(flashes: IncomingFlashes) -> impl IntoResponse {
    let template = LoginTemplate {
        flash_messages: flashes
            .iter()
            .map(|(_, message)| message.to_string())
            .collect(),
    };

    match template.render() {
        Ok(reply_html) => (flashes, Html(reply_html)).into_response(),
        Err(_) => Redirect::to("/public/login").into_response(),
    }
}

#[derive(Deserialize)]
pub struct LoginInput {
    // `pub(crate)` so the JSON login endpoint (api::bp_api_login) can reuse
    // this exact input shape; not part of any public interface.
    pub(crate) username: String,
    pub(crate) password: String,
    pub(crate) authy_token: Option<String>,
}

fn env_flag_enabled(var_name: &str) -> bool {
    match std::env::var(var_name) {
        Ok(value) => {
            let normalized = value.trim().to_ascii_lowercase();
            matches!(normalized.as_str(), "1" | "true" | "yes" | "on")
        }
        Err(_) => false,
    }
}

/// Runs a bcrypt comparison against a freshly generated salt so that a
/// login attempt for an unknown username costs roughly the same as one for
/// a known username with a wrong password. The verification query only
/// calls `crypt()` when the username matches a row, so without this the
/// response time discloses which usernames exist. The cost factor matches
/// `mk_lib_database_user_insert`'s `gen_salt('bf', 10)`. Best-effort: a
/// failure here must never block a legitimate login.
pub(crate) async fn equalize_login_timing(sqlx_pool: &PgPool, password: &str) {
    let _ = sqlx::query(r#"select crypt($1, gen_salt('bf', 10))"#)
        .bind(password)
        .execute(sqlx_pool)
        .await;
}

/// Fires once per process: AD logins over plain `ldap://` send the user's
/// password across the network in cleartext.
static AD_PLAINTEXT_LDAP_WARNED: std::sync::Once = std::sync::Once::new();

/// Simple-binds over `ldaps://` (implicit TLS) so AD passwords never cross
/// the network in cleartext. Enabled with `MKWEBAPP_AD_LDAP_USE_LDAPS`.
/// ldap3's default features include native TLS, so the system trust store
/// (the container CA bundle) validates the domain controller's certificate;
/// an untrusted certificate makes the bind fail, which surfaces as a
/// normal login failure (fail closed).
fn ldap_bind_ldaps_blocking(
    ldap_ip: String,
    ldap_port: String,
    bind_dn: &str,
    password: &str,
) -> ldap3::result::Result<ldap3::LdapResult> {
    let mut ldap = ldap3::LdapConn::new(&format!("ldaps://{}:{}", ldap_ip, ldap_port))?;
    let res = ldap.simple_bind(bind_dn, password)?.success()?;
    Ok(res)
}

// `pub(crate)` so the JSON login endpoint (api::bp_api_login) reuses the
// exact same Active Directory fallback as /public/login instead of
// duplicating it; not part of any public interface.
pub(crate) async fn try_ad_login(
    sqlx_pool: &PgPool,
    username: &str,
    password: &str,
) -> Option<i64> {
    if password.trim().is_empty() || !env_flag_enabled("MKWEBAPP_AD_LOGIN_ENABLED") {
        return None;
    }
    let password_owned = password.to_string();

    let ldap_ip = match std::env::var("MKWEBAPP_AD_LDAP_IP") {
        Ok(value) if !value.trim().is_empty() => value,
        _ => return None,
    };
    // LDAPS (MKWEBAPP_AD_LDAP_USE_LDAPS) defaults to port 636; plain LDAP
    // keeps the historical 389 default. MKWEBAPP_AD_LDAP_PORT overrides
    // either.
    let use_ldaps = env_flag_enabled("MKWEBAPP_AD_LDAP_USE_LDAPS");
    let ldap_port = match std::env::var("MKWEBAPP_AD_LDAP_PORT") {
        Ok(value) if !value.trim().is_empty() => value,
        // Unset or blank: fall back to the protocol default.
        _ if use_ldaps => "636".to_string(),
        _ => "389".to_string(),
    };
    let ldap_domain = match std::env::var("MKWEBAPP_AD_DOMAIN") {
        Ok(value) if !value.trim().is_empty() => value,
        _ => return None,
    };

    let bind_username = if username.contains('@') {
        username.to_string()
    } else {
        format!("{}@{}", username, ldap_domain)
    };

    if !use_ldaps {
        AD_PLAINTEXT_LDAP_WARNED.call_once(|| {
            tracing::warn!(
                ldap_port = %ldap_port,
                "AD login sends passwords over cleartext LDAP; set \
                 MKWEBAPP_AD_LDAP_USE_LDAPS=1 to bind over ldaps:// instead"
            );
        });
    }

    let bind_result = task::spawn_blocking(move || {
        if use_ldaps {
            ldap_bind_ldaps_blocking(ldap_ip, ldap_port, &bind_username, &password_owned)
        } else {
            mk_lib_network::mk_lib_network_ldap::ldap_bind_blocking(
                ldap_ip,
                ldap_port,
                &bind_username,
                &password_owned,
            )
        }
    })
    .await;

    if !matches!(bind_result, Ok(Ok(_))) {
        return None;
    }

    // Errors are swallowed by design: the caller treats a missing user the
    // same as a lookup failure.
    mk_lib_database::mk_lib_database_user::mk_lib_database_user_id_by_username(sqlx_pool, username)
        .await
        .ok()
        .flatten()
}

// `pub(crate)` so the JSON login endpoint (api::bp_api_login) reuses the
// exact same 2FA verification as /public/login; not part of any public
// interface.
pub(crate) async fn verify_authy_token(authy_id: &str, authy_token: &str, api_key: &str) -> bool {
    // Authy tokens are 6-8 numeric digits; the user id is numeric as well.
    // Reject obviously malformed values before making a network call so that
    // log messages (and any error paths) don't echo user-supplied junk.
    if authy_token.is_empty()
        || authy_token.len() > 16
        || !authy_token.chars().all(|c| c.is_ascii_digit())
    {
        return false;
    }
    if authy_id.is_empty() || !authy_id.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }

    let verify_url = format!(
        "https://api.authy.com/protected/json/verify/{}/{}",
        authy_token, authy_id
    );

    let response = match reqwest::Client::new()
        .get(&verify_url)
        // Pass the API key via header instead of query string so it does not
        // end up in reqwest/proxy/middlebox logs.
        .header("X-Authy-API-Key", api_key)
        .send()
        .await
    {
        Ok(value) => value,
        Err(_) => return false,
    };

    if response.status() != StatusCode::OK {
        return false;
    }

    match response.json::<AuthyVerifyResponse>().await {
        Ok(payload) => payload.success.as_deref() == Some("true"),
        Err(_) => false,
    }
}

pub async fn public_login_post(
    State(state): State<AppState>,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    flash: Flash,
    headers: HeaderMap,
    connect_info: ConnectInfo<SocketAddr>,
    Form(input_data): Form<LoginInput>,
) -> (Flash, Redirect) {
    // The client address recorded as the user's last IP (survives session
    // expiry; the admin pages show it).
    let last_ip = crate::client_ip(&headers, Some(connect_info.0));
    let mut user_id: i64 =
        match mk_lib_database::mk_lib_database_user::mk_lib_database_user_login_verification(
            &state.sqlx_pool_rw,
            &input_data.username,
            &input_data.password,
        )
        .await
        {
            Ok(value) => value,
            Err(_) => {
                return (
                    flash.error("Unable to verify login request. Please try again."),
                    Redirect::to("/public/login"),
                );
            }
        };

    if user_id <= 0 {
        // The DB verification skips crypt() for unknown usernames; spend an
        // equivalent bcrypt comparison so the miss path does not disclose
        // which usernames exist (see equalize_login_timing).
        equalize_login_timing(&state.sqlx_pool_rw, &input_data.password).await;
        user_id = try_ad_login(
            &state.sqlx_pool_rw,
            &input_data.username,
            &input_data.password,
        )
        .await
        .unwrap_or(0);
    }

    if user_id > 0 {
        let authy_id = mk_lib_database::mk_lib_database_user::mk_lib_database_user_authy_id(
            &state.sqlx_pool_rw,
            user_id,
        )
        .await
        .ok()
        .flatten();

        if let Some(authy_user_id) = authy_id {
            // Fail closed: if the user has 2FA configured, require a valid
            // token. A missing API key is a misconfiguration, not a downgrade.
            let Ok(api_key) = std::env::var("MKWEBAPP_AUTHY_API_KEY") else {
                tracing::error!(
                    user_id,
                    "user has authy_id configured but MKWEBAPP_AUTHY_API_KEY is not set; refusing login"
                );
                return (
                    flash.error("2FA is misconfigured on this server. Contact an administrator."),
                    Redirect::to("/public/login"),
                );
            };
            if api_key.trim().is_empty() {
                tracing::error!(
                    user_id,
                    "MKWEBAPP_AUTHY_API_KEY is empty; refusing 2FA-enabled login"
                );
                return (
                    flash.error("2FA is misconfigured on this server. Contact an administrator."),
                    Redirect::to("/public/login"),
                );
            }

            let submitted_token = input_data.authy_token.unwrap_or_default();
            if submitted_token.trim().is_empty() {
                return (
                    flash.error("2FA code is required for this account."),
                    Redirect::to("/public/login"),
                );
            }

            let token_valid =
                verify_authy_token(&authy_user_id, submitted_token.trim(), api_key.trim()).await;
            if !token_valid {
                return (
                    flash.error("Invalid 2FA code."),
                    Redirect::to("/public/login"),
                );
            }
        }

        let _result = mk_lib_database::mk_lib_database_user::mk_lib_database_user_login(
            &state.sqlx_pool_rw,
            user_id,
            last_ip.as_deref(),
        )
        .await;
        // Regenerate session ID to prevent session fixation attacks.
        auth.session.renew();
        auth.login_user(user_id);
        (flash, Redirect::to("/user/home"))
    } else {
        (
            flash.error("Unknown user or password incorrect!"),
            Redirect::to("/public/login"),
        )
    }
}
