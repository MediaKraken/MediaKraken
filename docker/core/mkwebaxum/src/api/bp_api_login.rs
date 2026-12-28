//! JSON login for non-browser clients (the Roku channel).
//!
//! `POST /api/login` mirrors `/public/login`'s credential verification
//! exactly — the same `mk_lib_database_user_login_verification`, the same
//! Active Directory fallback, the same fail-closed 2FA handling — but
//! accepts a JSON body and answers JSON with no redirect. The browser flow
//! redirects (303) and sets the session cookie there; a Roku
//! `roUrlTransfer` cannot read the `Set-Cookie` off a redirect it does not
//! control, so this endpoint returns the renewed session cookie on the 200
//! instead.
//!
//! Like every state-changing request the client must send an `Origin`
//! header matching `MKWEBAPP_ALLOWED_ORIGINS` (or the same-origin middleware
//! answers 403 before this handler runs), and the endpoint is rate-limited
//! with the same budget as `/public/login`.
//!
//! 2FA fails closed exactly as on the web: an account with an `authy_id`
//! requires a valid token. The Roku client sends none, so such accounts are
//! simply rejected here (Roku v1 has no 2FA UI); because the verification
//! path is shared with `/public/login` this endpoint can never become a
//! weaker login than the web one.

use crate::AppState;
use crate::mk_lib_database;
use crate::public::bp_login::{
    LoginInput, equalize_login_timing, try_ad_login, verify_authy_token,
};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use serde_json::json;
use sqlx::postgres::PgPool;
use std::net::SocketAddr;

pub async fn api_login(
    State(state): State<AppState>,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    headers: HeaderMap,
    connect_info: ConnectInfo<SocketAddr>,
    axum::Json(input_data): axum::Json<LoginInput>,
) -> impl IntoResponse {
    // The client address recorded as the user's last IP (survives session
    // expiry; the admin pages show it).
    let last_ip = crate::client_ip(&headers, Some(connect_info.0));
    // A verification failure (database/connectivity) is a server error, not
    // an auth failure; log the cause and answer 500 without echoing it.
    let mut user_id: i64 =
        match mk_lib_database::mk_lib_database_user::mk_lib_database_user_login_verification(
            &state.sqlx_pool_rw,
            &input_data.username,
            &input_data.password,
        )
        .await
        {
            Ok(value) => value,
            Err(error) => {
                tracing::error!(%error, "api_login: login verification failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "unable to verify login request"})),
                )
                    .into_response();
            }
        };

    // Active Directory fallback, identical to /public/login.
    if user_id <= 0 {
        // Equalize miss-path timing exactly like /public/login: the DB
        // verification skips crypt() for unknown usernames, so spend an
        // equivalent bcrypt comparison before answering.
        equalize_login_timing(&state.sqlx_pool_rw, &input_data.password).await;
        user_id = try_ad_login(
            &state.sqlx_pool_rw,
            &input_data.username,
            &input_data.password,
        )
        .await
        .unwrap_or(0);
    }

    if user_id <= 0 {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": "Unknown user or password incorrect!"})),
        )
            .into_response();
    }

    // 2FA: fail closed exactly like /public/login. A missing or empty
    // Authy API key is a misconfiguration, not a downgrade.
    let authy_id = mk_lib_database::mk_lib_database_user::mk_lib_database_user_authy_id(
        &state.sqlx_pool_rw,
        user_id,
    )
    .await
    .ok()
    .flatten();

    if let Some(authy_user_id) = authy_id {
        let Ok(api_key) = std::env::var("MKWEBAPP_AUTHY_API_KEY") else {
            tracing::error!(
                user_id,
                "user has authy_id configured but MKWEBAPP_AUTHY_API_KEY is not set; refusing login"
            );
            return (
                StatusCode::FORBIDDEN,
                axum::Json(json!({"error": "2FA is misconfigured on this server."})),
            )
                .into_response();
        };
        if api_key.trim().is_empty() {
            tracing::error!(
                user_id,
                "MKWEBAPP_AUTHY_API_KEY is empty; refusing 2FA-enabled login"
            );
            return (
                StatusCode::FORBIDDEN,
                axum::Json(json!({"error": "2FA is misconfigured on this server."})),
            )
                .into_response();
        }

        let submitted_token = input_data.authy_token.unwrap_or_default();
        if submitted_token.trim().is_empty() {
            return (
                StatusCode::FORBIDDEN,
                axum::Json(json!({"error": "2FA code is required for this account."})),
            )
                .into_response();
        }

        let token_valid =
            verify_authy_token(&authy_user_id, submitted_token.trim(), api_key.trim()).await;
        if !token_valid {
            return (
                StatusCode::FORBIDDEN,
                axum::Json(json!({"error": "Invalid 2FA code."})),
            )
                .into_response();
        }
    }

    let _result = mk_lib_database::mk_lib_database_user::mk_lib_database_user_login(
        &state.sqlx_pool_rw,
        user_id,
        last_ip.as_deref(),
    )
    .await;
    // Regenerate the session id (session-fixation defense) and record the
    // login, exactly like /public/login. The AuthSession layer writes the
    // renewed session cookie onto this response.
    auth.session.renew();
    auth.login_user(user_id);

    (
        StatusCode::OK,
        axum::Json(json!({"ok": true, "user_id": user_id})),
    )
        .into_response()
}
