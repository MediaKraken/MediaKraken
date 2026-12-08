use crate::AppState;
use crate::mk_lib_database;
use askama::Template;
use axum::{
    extract::{Form, State},
    response::{Html, IntoResponse, Redirect},
};
use axum_flash::{Flash, IncomingFlashes};
use serde::Deserialize;

const MIN_USERNAME_LEN: usize = 3;
const MAX_USERNAME_LEN: usize = 64;
const MIN_PASSWORD_LEN: usize = 10;
const MAX_PASSWORD_LEN: usize = 128;

/// Key of the transaction-scoped Postgres advisory lock that serializes
/// registration (and therefore the bootstrap admin promotion) across all
/// replicas of this app. Arbitrary constant; only its uniqueness matters.
const BOOTSTRAP_ADMIN_LOCK_KEY: i64 = 4815162342;

#[derive(Template)]
#[template(path = "bss_public/bss_public_register.html")]
struct RegisterTemplate {
    flash_messages: Vec<String>,
}

pub async fn public_register(flashes: IncomingFlashes) -> impl IntoResponse {
    let template = RegisterTemplate {
        flash_messages: flashes
            .iter()
            .map(|(_, message)| message.to_string())
            .collect(),
    };
    match template.render() {
        Ok(reply_html) => (flashes, Html(reply_html)).into_response(),
        Err(error) => {
            tracing::error!(?error, "register template render failed");
            Redirect::to("/error/500").into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct RegisterInput {
    username: String,
    password: String,
}

fn validate_credentials(username: &str, password: &str) -> Result<(), &'static str> {
    let trimmed_user = username.trim();
    if trimmed_user.len() < MIN_USERNAME_LEN || trimmed_user.len() > MAX_USERNAME_LEN {
        return Err("Username must be between 3 and 64 characters.");
    }
    if !trimmed_user
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' || c == '@')
    {
        return Err("Username contains invalid characters.");
    }
    if password.len() < MIN_PASSWORD_LEN || password.len() > MAX_PASSWORD_LEN {
        return Err("Password must be between 10 and 128 characters.");
    }
    Ok(())
}

pub async fn public_register_post(
    State(state): State<AppState>,
    flash: Flash,
    Form(input_data): Form<RegisterInput>,
) -> (Flash, Redirect) {
    if let Err(message) = validate_credentials(&input_data.username, &input_data.password) {
        return (flash.error(message), Redirect::to("/public/register"));
    }

    // Serialize registration with a transaction-scoped advisory lock so the
    // bootstrap admin promotion below cannot race: two concurrent signups
    // would otherwise both observe themselves as the second user and both
    // be promoted (the old count-then-promote check was not atomic). The
    // lock is released on commit or rollback (dropping the transaction) and
    // is shared by every replica through the database. The user insert runs
    // in its own transaction on a second pooled connection and only touches
    // mm_axum_users, so there is no deadlock against the lock.
    let mut tx = match state.sqlx_pool_rw.begin().await {
        Ok(transaction) => transaction,
        Err(error) => {
            tracing::error!(?error, "registration: transaction begin failed");
            return (
                flash.error("Unable to process registration right now."),
                Redirect::to("/public/register"),
            );
        }
    };
    if let Err(error) = sqlx::query(r#"select pg_advisory_xact_lock($1)"#)
        .bind(BOOTSTRAP_ADMIN_LOCK_KEY)
        .execute(&mut *tx)
        .await
    {
        tracing::error!(?error, "registration: advisory lock failed");
        return (
            flash.error("Unable to process registration right now."),
            Redirect::to("/public/register"),
        );
    }

    // Rely on the unique constraint (or the insert itself) for the existence
    // check so we close the TOCTOU window between "does user exist" and "insert".
    let user_found = match mk_lib_database::mk_lib_database_user::mk_lib_database_user_exists(
        &state.sqlx_pool_rw,
        &input_data.username,
    )
    .await
    {
        Ok(found) => found,
        Err(error) => {
            tracing::error!(?error, "user existence check failed");
            return (
                flash.error("Unable to process registration right now."),
                Redirect::to("/public/register"),
            );
        }
    };
    if user_found {
        // Dropping `tx` rolls back and releases the advisory lock.
        return (
            flash.error("User already exists!"),
            Redirect::to("/public/register"),
        );
    }

    let user_id: i64 = match mk_lib_database::mk_lib_database_user::mk_lib_database_user_insert(
        &state.sqlx_pool_rw,
        &input_data.username,
        &input_data.password,
    )
    .await
    {
        Ok(id) => id,
        Err(error) => {
            tracing::error!(?error, "user insert failed");
            return (
                flash.error("Unable to create account right now."),
                Redirect::to("/public/register"),
            );
        }
    };

    // Bootstrap admin: promote exactly one account — the second user ever
    // created (guest id=1 plus this one; id=1 is the anonymous guest). The
    // decision lives inside the INSERT ... SELECT, evaluated under the
    // advisory lock taken above, so concurrent registrations cannot both
    // promote: only the account whose id is second in the table satisfies
    // the count. The NOT EXISTS guard keeps a repeated run from adding a
    // duplicate Admin::View row. A promotion failure leaves the account
    // registered (non-admin) and is logged for an operator to fix by hand.
    let promoted = sqlx::query(
        r#"insert into mm_axum_user_permissions (user_id, token)
           select $1, 'Admin::View'
           where (select count(*) from mm_axum_users u where u.id <= $1) = 2
             and not exists (
                 select 1 from mm_axum_user_permissions p
                 where p.user_id = $1 and p.token = 'Admin::View'
             )"#,
    )
    .bind(user_id)
    .execute(&mut *tx)
    .await;
    match promoted {
        Ok(result) if result.rows_affected() > 0 => {
            tracing::info!(user_id, "bootstrap admin promoted");
        }
        Ok(_) => {}
        Err(error) => {
            tracing::error!(user_id, ?error, "bootstrap admin promotion failed");
        }
    }

    if let Err(error) = tx.commit().await {
        tracing::error!(?error, user_id, "registration commit failed");
    }

    (flash, Redirect::to("/public/login"))
}
