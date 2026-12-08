//! Short-lived HMAC-SHA256 playback tokens.
//!
//! Roku's Video node fetches HLS playlists and segments with a plain HTTP
//! GET and cannot attach the session cookie, so `user_playback_hls_start`
//! hands the client a signed `playlist_url` whose `?token=` this module
//! issues and verifies. `user_playback_hls_segment` accepts a valid token
//! in place of the session cookie (and rewrites the playlist URIs so the
//! nested playlists/segments carry the same token).
//!
//! Token format: `payload_hex.sig_hex`, where
//! - `payload` = `<media_guid>|<selection>|<expiry_unix>` (UTF-8),
//! - `sig` = HMAC-SHA256(key, payload_bytes),
//! - both parts are lowercase hex and joined by a single `.`.
//!
//! The key is derived from `MKWEBAPP_SIGNING_KEY` (>= 32 bytes) with domain
//! separation — SHA-256 over `mkwebaxum:hls-token:` plus the secret, see
//! `load_hls_token_key` in the crate root — so it is distinct from the
//! session signing key and the linked-server password key derived from the
//! same secret. When that variable is unset or short the feature is disabled
//! and no token is ever issued or accepted. Verification is constant-time
//! (ring's `hmac::verify`) and re-binds the claims to the request — the media
//! guid, the selection label, and the expiry — so a token minted for one
//! title or track selection cannot be replayed against another.

use ring::hmac;

/// How long an issued token stays valid: 12 hours. Long enough to cover a
/// feature film plus rebuffering and seeks, short enough that a leaked URL
/// expires quickly. `MKWEBAPP_HLS_TOKEN_TTL_SECS` overrides the default for
/// operators who want shorter-lived bearer URLs (see
/// `load_hls_token_ttl_secs` in the crate root).
pub const TTL_SECS: i64 = 12 * 60 * 60;

/// Signs a playback token for `(media_guid, selection)` that expires at
/// `expiry_unix` (seconds since the Unix epoch). Returns `payload_hex.sig_hex`.
pub fn sign(key: &[u8], media_guid: uuid::Uuid, selection: &str, expiry_unix: i64) -> String {
    let payload = format!("{media_guid}|{selection}|{expiry_unix}");
    let payload_bytes = payload.as_bytes();
    let hmac_key = hmac::Key::new(hmac::HMAC_SHA256, key);
    let tag = hmac::sign(&hmac_key, payload_bytes);
    format!("{}.{}", hex_encode(payload_bytes), hex_encode(tag.as_ref()))
}

/// Verifies `token` against `key`, requiring it to be unexpired at
/// `now_unix` and to name exactly `media_guid` / `selection`. Returns
/// `false` for any malformed, tampered, expired, or mismatched token.
pub fn verify(
    key: &[u8],
    token: &str,
    media_guid: uuid::Uuid,
    selection: &str,
    now_unix: i64,
) -> bool {
    let Some((payload_hex, sig_hex)) = token.split_once('.') else {
        return false;
    };
    let Some(payload_bytes) = hex_decode(payload_hex) else {
        return false;
    };
    let Some(sig_bytes) = hex_decode(sig_hex) else {
        return false;
    };
    // Constant-time HMAC check; ring also rejects a signature-length
    // mismatch here, so a short or padded signature fails without a
    // separate length test.
    let hmac_key = hmac::Key::new(hmac::HMAC_SHA256, key);
    if hmac::verify(&hmac_key, &payload_bytes, &sig_bytes).is_err() {
        return false;
    }
    // The signature is genuine: now parse the claims and bind them to this
    // request so a valid token for a different title/track is rejected.
    let Ok(payload) = std::str::from_utf8(&payload_bytes) else {
        return false;
    };
    let mut parts = payload.split('|');
    let (Some(guid_str), Some(selection_str), Some(expiry_str)) =
        (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    // Reject any trailing fields so the claim layout stays exact.
    if parts.next().is_some() {
        return false;
    }
    if guid_str.parse::<uuid::Uuid>() != Ok(media_guid) {
        return false;
    }
    if selection_str != selection {
        return false;
    }
    let Ok(expiry) = expiry_str.parse::<i64>() else {
        return false;
    };
    now_unix < expiry
}

/// Lowercase hex of `bytes`, two characters per byte.
fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Decodes lowercase-or-uppercase hex into bytes, or `None` when the input
/// has an odd length or a non-hex character.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key() -> Vec<u8> {
        b"a-test-hls-token-key-32-bytes!".to_vec()
    }

    fn guid(n: u128) -> uuid::Uuid {
        uuid::Uuid::from_u128(n)
    }

    #[test]
    fn sign_then_verify_roundtrip() {
        let key = test_key();
        let id = guid(1);
        let token = sign(&key, id, "default", 2_000_000_000);
        // Unexpired at now < expiry, expired at now >= expiry.
        assert!(verify(&key, &token, id, "default", 1_999_999_999));
        assert!(!verify(&key, &token, id, "default", 2_000_000_000));
        assert!(!verify(&key, &token, id, "default", 2_000_000_001));
    }

    #[test]
    fn verify_rejects_wrong_guid_or_selection() {
        let key = test_key();
        let id = guid(1);
        let token = sign(&key, id, "default", 2_000_000_000);
        // Same signature space, different subject.
        assert!(!verify(&key, &token, guid(2), "default", 1_000));
        assert!(!verify(&key, &token, id, "a1", 1_000));
    }

    #[test]
    fn verify_rejects_wrong_key() {
        let id = guid(1);
        let token = sign(&test_key(), id, "default", 2_000_000_000);
        let other_key = b"a-different-key-that-is-32-bytes";
        assert!(!verify(other_key, &token, id, "default", 1_000));
    }

    #[test]
    fn verify_rejects_tampered_signature() {
        let key = test_key();
        let id = guid(1);
        let token = sign(&key, id, "default", 2_000_000_000);
        let (payload_hex, sig_hex) = token.split_once('.').expect("token has a separator");
        // Flip the final signature nibble to a different hex digit.
        let mut sig_bytes = sig_hex.as_bytes().to_vec();
        let last = sig_bytes.last().copied().expect("non-empty signature");
        let flipped = if last == b'0' { b'1' } else { b'0' };
        *sig_bytes.last_mut().expect("non-empty signature") = flipped;
        let tampered = format!(
            "{payload_hex}.{}",
            String::from_utf8(sig_bytes).expect("hex is ascii")
        );
        assert!(!verify(&key, &tampered, id, "default", 1_000));
    }

    #[test]
    fn verify_rejects_malformed_tokens() {
        let key = test_key();
        let id = guid(1);
        for token in [
            "",
            "nodot",
            "zz.not-hex",
            "abc.",
            ".def",
            // Odd-length payload hex.
            "abc.deadbeef",
            // Well-formed hex but the payload has the wrong claim layout
            // (only two fields), so even a genuine signature would fail.
            &{
                let payload = hex_encode(b"not-a-valid-payload");
                format!("{payload}.{}", hex_encode(&[0u8; 32]))
            },
        ] {
            assert!(
                !verify(&key, token, id, "default", 1_000),
                "must reject {token:?}"
            );
        }
    }

    #[test]
    fn hex_roundtrip() {
        let data = [0x00u8, 0x01, 0xff, 0x7f, 0x80, 0x0a];
        let encoded = hex_encode(&data);
        assert_eq!(encoded, "0001ff7f800a");
        assert_eq!(hex_decode(&encoded).as_deref(), Some(data.as_slice()));
        // Uppercase decodes to the same bytes.
        assert_eq!(
            hex_decode(&encoded.to_uppercase()).as_deref(),
            Some(data.as_slice())
        );
        assert!(hex_decode("abc").is_none()); // odd length
        assert!(hex_decode("gg").is_none()); // non-hex character
        assert!(hex_decode("").is_some()); // empty is valid (zero bytes)
    }
}
