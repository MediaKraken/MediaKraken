use crate::AppState;
use crate::mk_lib_database;
use askama::Template;
use axum::{
    extract::{Form, State},
    http::{Method, StatusCode},
    response::{Html, IntoResponse, Redirect},
};
use axum_flash::Flash;
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use ring::aead;
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use sqlx::postgres::PgPool;

#[derive(Template)]
#[template(path = "bss_error/bss_error_403.html")]
struct TemplateError403Context {
    is_admin: bool,
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_admin/bss_admin_server_links.html")]
struct TemplateAdminServerLinksContext<'a> {
    template_data: &'a Vec<mk_lib_database::mk_lib_database_link_server::DBLinkList>,
    page_title: Option<String>,
    signed_in: bool,
}

#[derive(Deserialize)]
pub struct ServerLinkInput {
    host_or_ip: String,
    username: String,
    password: String,
}

/// Marker prefix for encrypted linked-server passwords stored in
/// `mm_library_link.mm_link_password`. Rows without the prefix predate
/// encryption and are treated as plaintext (legacy compatibility).
const LINK_PASSWORD_PREFIX: &str = "mkenc1:";

/// AES-256-GCM key for linked-server passwords, derived from
/// `MKWEBAPP_SIGNING_KEY` with domain separation: the same environment
/// secret also signs session cookies (SHA-512 of the raw secret) and keys
/// the HLS playback tokens (SHA-256 of `mkwebaxum:hls-token:` + secret), so
/// each purpose gets a distinct derived key and a leak of one does not
/// compromise the others. Returns `None` when the secret is unset or
/// shorter than 32 bytes — new links are then rejected rather than stored
/// in plaintext (the same fail-closed pattern as the HLS token key).
fn link_password_key() -> Option<aead::LessSafeKey> {
    let secret = std::env::var("MKWEBAPP_SIGNING_KEY").ok()?;
    if secret.len() < 32 {
        return None;
    }
    let hash = ring::digest::digest(
        &ring::digest::SHA256,
        format!("mkwebaxum:link-password:{secret}").as_bytes(),
    );
    let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, hash.as_ref()).ok()?;
    Some(aead::LessSafeKey::new(unbound))
}

/// Encrypts `plaintext` into `mkenc1:<nonce hex>:<ciphertext+tag hex>`.
/// Returns `None` when the signing key is unavailable; callers must not
/// fall back to storing the plaintext.
fn encrypt_link_password(plaintext: &str) -> Option<String> {
    let key = link_password_key()?;
    encrypt_with_key(&key, plaintext)
}

fn encrypt_with_key(key: &aead::LessSafeKey, plaintext: &str) -> Option<String> {
    let mut nonce_bytes = [0u8; aead::NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|_| ())
        .ok()?;
    let nonce = aead::Nonce::try_assume_unique_for_key(&nonce_bytes).ok()?;
    let mut in_out = plaintext.as_bytes().to_vec();
    key.seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut in_out)
        .ok()?;
    Some(format!(
        "{LINK_PASSWORD_PREFIX}{}:{}",
        hex_encode(&nonce_bytes),
        hex_encode(&in_out)
    ))
}

/// Reverses [`encrypt_with_key`]. Values without the marker prefix are
/// legacy plaintext rows and pass through unchanged. A value with the
/// prefix that cannot be decrypted (key rotated, corrupt row) yields an
/// empty string plus a log line rather than leaking the stored blob.
fn decrypt_link_password(stored: &str) -> String {
    let Some(key) = link_password_key() else {
        // Without the key, encrypted rows cannot be read; legacy plaintext
        // rows still pass through. The admin page does not render the
        // password, so this only affects future consumers.
        return stored.to_string();
    };
    decrypt_with_key(&key, stored)
}

fn decrypt_with_key(key: &aead::LessSafeKey, stored: &str) -> String {
    let Some(rest) = stored.strip_prefix(LINK_PASSWORD_PREFIX) else {
        return stored.to_string();
    };
    let Some((nonce_hex, ciphertext_hex)) = rest.split_once(':') else {
        tracing::warn!("linked-server password has a malformed encrypted value");
        return String::new();
    };
    let (Some(nonce_bytes), Some(mut ciphertext)) =
        (hex_decode(nonce_hex), hex_decode(ciphertext_hex))
    else {
        tracing::warn!("linked-server password has malformed encrypted hex");
        return String::new();
    };
    let Ok(nonce) = aead::Nonce::try_assume_unique_for_key(&nonce_bytes) else {
        tracing::warn!("linked-server password has a malformed encrypted nonce");
        return String::new();
    };
    match key.open_in_place(nonce, aead::Aad::empty(), &mut ciphertext) {
        Ok(plaintext) => String::from_utf8_lossy(plaintext).to_string(),
        Err(_) => {
            tracing::warn!("linked-server password failed to decrypt (key rotated?)");
            String::new()
        }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut index = 0;
    while index < bytes.len() {
        let high = (bytes[index] as char).to_digit(16)?;
        let low = (bytes[index + 1] as char).to_digit(16)?;
        out.push((high * 16 + low) as u8);
        index += 2;
    }
    Some(out)
}

pub async fn admin_server_links(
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
        let mut server_links =
            mk_lib_database::mk_lib_database_link_server::mk_lib_database_link_read(
                &state.sqlx_pool_ro,
                0,
                100,
            )
            .await
            .unwrap_or_default();
        // Legacy rows pass through as plaintext; encrypted rows are
        // decrypted here so callers see the stored credential, never the
        // ciphertext (the page itself does not render the password).
        for link in &mut server_links {
            link.mm_link_password = decrypt_link_password(&link.mm_link_password);
        }
        let template = TemplateAdminServerLinksContext {
            template_data: &server_links,
            page_title: Some("MediaKraken Admin Server Links".to_string()),
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::OK, Html(reply_html).into_response())
    }
}

pub async fn admin_server_links_post(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    flash: Flash,
    Form(input_data): Form<ServerLinkInput>,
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
        let template = TemplateError403Context {
            is_admin: true,
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        (StatusCode::FORBIDDEN, Html(reply_html).into_response()).into_response()
    } else {
        let host_or_ip = input_data.host_or_ip.trim();
        let username = input_data.username.trim();
        let password = input_data.password.trim();

        if host_or_ip.is_empty() || username.is_empty() || password.is_empty() {
            flash.error("Host/IP, username, and password are required.");
            Redirect::to("/admin/server_links").into_response()
        } else {
            // Never store the plaintext: encrypt with the signing-key-derived
            // AES-256-GCM key. Without MKWEBAPP_SIGNING_KEY there is nothing
            // to encrypt with, so refuse rather than store it in the clear.
            let stored_password = match encrypt_link_password(password) {
                Some(stored) => stored,
                None => {
                    tracing::error!(
                        "MKWEBAPP_SIGNING_KEY not configured; refusing to store a linked-server password"
                    );
                    flash.error(
                        "Cannot save the linked server: the server signing key is not configured.",
                    );
                    return Redirect::to("/admin/server_links").into_response();
                }
            };
            let link_json = serde_json::json!({
                "host_or_ip": host_or_ip,
            });
            match mk_lib_database::mk_lib_database_link_server::mk_lib_database_link_insert(
                &state.sqlx_pool_rw,
                host_or_ip.to_string(),
                username.to_string(),
                stored_password,
                link_json,
            )
            .await
            {
                Ok(_) => Redirect::to("/admin/server_links").into_response(),
                Err(_) => {
                    flash.error("Unable to save the linked server.");
                    Redirect::to("/admin/server_links").into_response()
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{decrypt_with_key, encrypt_with_key};
    use ring::aead;

    fn test_key() -> aead::LessSafeKey {
        let unbound =
            aead::UnboundKey::new(&aead::AES_256_GCM, b"0123456789abcdef0123456789abcdef")
                .expect("32-byte test key");
        aead::LessSafeKey::new(unbound)
    }

    #[test]
    fn encrypt_decrypt_roundtrip() {
        let key = test_key();
        let plaintext = "s3cret-p@ss w/ unusual chars";
        let stored = encrypt_with_key(&key, plaintext).expect("encrypt");
        assert!(stored.starts_with("mkenc1:"));
        // The plaintext must not appear anywhere in the stored value.
        assert!(!stored.contains("s3cret"));
        assert_eq!(decrypt_with_key(&key, &stored), plaintext);
    }

    #[test]
    fn encrypt_uses_a_fresh_nonce_each_time() {
        let key = test_key();
        let first = encrypt_with_key(&key, "same-input").expect("encrypt");
        let second = encrypt_with_key(&key, "same-input").expect("encrypt");
        assert_ne!(first, second);
        assert_eq!(decrypt_with_key(&key, &first), "same-input");
        assert_eq!(decrypt_with_key(&key, &second), "same-input");
    }

    #[test]
    fn decrypt_rejects_tampered_ciphertext() {
        let key = test_key();
        let stored = encrypt_with_key(&key, "hello").expect("encrypt");
        // Flip one hex nibble in the ciphertext portion.
        let (prefix, rest) = stored.split_once(':').unwrap();
        let (nonce_hex, ct_hex) = rest.split_once(':').unwrap();
        let flipped_last = if ct_hex.ends_with('0') { '1' } else { '0' };
        let mut tampered_ct = ct_hex[..ct_hex.len() - 1].to_string();
        tampered_ct.push(flipped_last);
        let tampered = format!("{prefix}:{nonce_hex}:{tampered_ct}");
        assert_eq!(decrypt_with_key(&key, &tampered), String::new());
    }

    #[test]
    fn decrypt_rejects_wrong_key() {
        let stored = encrypt_with_key(&test_key(), "hello").expect("encrypt");
        let other = {
            let unbound =
                aead::UnboundKey::new(&aead::AES_256_GCM, b"abcdef0123456789abcdef0123456789")
                    .expect("32-byte test key");
            aead::LessSafeKey::new(unbound)
        };
        assert_eq!(decrypt_with_key(&other, &stored), String::new());
    }

    #[test]
    fn legacy_plaintext_passes_through() {
        let key = test_key();
        assert_eq!(
            decrypt_with_key(&key, "legacy-plaintext-password"),
            "legacy-plaintext-password"
        );
    }

    #[test]
    fn malformed_encrypted_values_yield_empty() {
        let key = test_key();
        for malformed in [
            "mkenc1:",
            "mkenc1:nocolonhex",
            "mkenc1:zz:zz",                             // non-hex
            "mkenc1:00:zz",                             // odd-length nonce hex
            "mkenc1:00112233445566778899aabb:deadbeef", // nonce wrong length
        ] {
            assert_eq!(decrypt_with_key(&key, malformed), String::new());
        }
    }
}
