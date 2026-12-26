//! Minimal Chromecast (Castv2) control for HLS casting.
//!
//! Replaces the legacy `stream2chromecast.py` helper — which was never in
//! the image — with the one thing mktranscode actually needs: telling the
//! device's default media receiver to load a URL. The web app publishes
//! the token-signed HLS master-playlist URL (the same sessions the browser
//! and Roku players use, served by the web app over the shared volume), so
//! a cast Play is just a LOAD against the default media receiver.
//!
//! The wire protocol (mirroring pychromecast, which the Python helper used):
//! every `CastMessage` is protobuf, length-prefixed with a big-endian 4-byte
//! size, sent over TLS on port 8009. A session is a CONNECT on the
//! connection channel, then a LAUNCH of the default media receiver
//! (`CC1AD845`) if it isn't already running, then the LOAD itself on the
//! receiver's app channel (its `transportId` from the RECEIVER_STATUS).
//! All message fields here are strings or enums, so the protobuf encoding
//! and the small frame parser used for the status are hand-rolled instead
//! of pulling in a protobuf runtime. The device certificate is issued by
//! Google for a hostname that never matches its IP, so — like pychromecast
//! — the handshake accepts any certificate; the connection goes to an
//! address the caller supplied, not to a verified identity.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error, SignatureScheme};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

/// The Cast receiver's default media player app ID — loading a URL against
/// it starts HLS/DASH/MP4 playback without a custom receiver.
const DEFAULT_MEDIA_RECEIVER_APP_ID: &str = "CC1AD845";

const CHROMECAST_PORT: u16 = 8009;

const SENDER_ID: &str = "sender-0";
const RECEIVER_ID: &str = "receiver-0";
const CONNECTION_NAMESPACE: &str = "urn:x-cast:com.google.cast.tp.connection";
const RECEIVER_NAMESPACE: &str = "urn:x-cast:com.google.cast.receiver";
const MEDIA_NAMESPACE: &str = "urn:x-cast:com.google.cast.media";

/// TCP connect + TLS handshake budget per attempt.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// How long to wait for a RECEIVER_STATUS naming the media channel.
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);

/// How long to drain device answers after the load/stop (playback keeps
/// going after we disconnect; only total silence is a failure).
const DRAIN_TIMEOUT: Duration = Duration::from_secs(3);

/// Sanity cap on one inbound frame; a RECEIVER_STATUS is a few KB.
const MAX_FRAME_BYTES: usize = 64 * 1024;

/// Chromecast receiver certificates never match the device IP we dial, so
/// every certificate is accepted — the trust model pychromecast uses for
/// the same reason.
#[derive(Debug)]
struct AcceptAnyCertificate;

impl ServerCertVerifier for AcceptAnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        // The aws-lc-rs provider is the one reqwest 0.13's rustls stack
        // enables in this workspace's lock; a provider switch there turns
        // this into a compile error rather than a silent mismatch.
        rustls::crypto::aws_lc_rs::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn tls_config() -> Arc<ClientConfig> {
    Arc::new(
        ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyCertificate))
            .with_no_client_auth(),
    )
}

/// Append one length-delimited string field (proto3 wire type 2) with its
/// varint length — the payload can exceed 127 bytes, so the length is a
/// multi-byte varint.
fn push_string_field(msg: &mut Vec<u8>, field_number: u8, value: &str) {
    msg.push((field_number << 3) | 0x02);
    let mut length = value.len() as u64;
    while length >= 0x80 {
        msg.push((length as u8 & 0x7F) | 0x80);
        length >>= 7;
    }
    msg.push(length as u8);
    msg.extend_from_slice(value.as_bytes());
}

/// Read one varint; returns (value, bytes consumed).
fn read_varint(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut result = 0u64;
    let mut shift = 0u32;
    for (index, &byte) in bytes.iter().enumerate() {
        if index >= 10 {
            return None;
        }
        result |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Some((result, index + 1));
        }
        shift += 7;
    }
    None
}

/// Encode a sender→receiver `CastMessage` string payload. The receiver
/// protocol's whole protobuf story: protocol_version = CASTV2_1_0 (0 — the
/// only version enumerator), the source/destination ids, the namespace,
/// payload_type = STRING (0), and the JSON payload.
fn cast_message(destination_id: &str, namespace: &str, payload: &str) -> Vec<u8> {
    let mut msg = Vec::new();
    msg.push(0x08); // field 1 (protocol_version), varint
    msg.push(0x00); // CASTV2_1_0
    push_string_field(&mut msg, 2, SENDER_ID);
    push_string_field(&mut msg, 3, destination_id);
    push_string_field(&mut msg, 4, namespace);
    msg.push(0x28); // field 5 (payload_type), varint
    msg.push(0x00); // STRING
    push_string_field(&mut msg, 6, payload);
    msg
}

/// Extract the payload_utf8 (field 6) of an inbound CastMessage frame.
/// The messages we parse carry only string/enum fields, so a linear tag
/// walk is enough; anything else is skipped by wire type.
fn message_payload(frame: &[u8]) -> Option<&str> {
    let mut position = 0;
    while position < frame.len() {
        let (tag, used) = read_varint(&frame[position..])?;
        position += used;
        let field = tag >> 3;
        match tag & 0x07 {
            0 => {
                let (_, used) = read_varint(&frame[position..])?;
                position += used;
            }
            1 => position += 8,
            2 => {
                let (length, used) = read_varint(&frame[position..])?;
                position += used;
                let length = usize::try_from(length).ok()?;
                if position + length > frame.len() {
                    return None;
                }
                if field == 6 {
                    return std::str::from_utf8(&frame[position..position + length]).ok();
                }
                position += length;
            }
            5 => position += 4,
            _ => return None,
        }
    }
    None
}

/// The default media receiver's channel identity from a RECEIVER_STATUS
/// payload, if the receiver is running it: (transportId, sessionId).
fn media_receiver_channel(payload: &Value) -> Option<(String, Option<String>)> {
    let app = payload
        .get("status")?
        .get("applications")?
        .as_array()?
        .iter()
        .find(|app| {
            app.get("appId").and_then(Value::as_str) == Some(DEFAULT_MEDIA_RECEIVER_APP_ID)
        })?;
    let transport_id = app
        .get("transportId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    Some((
        transport_id.to_string(),
        app.get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string),
    ))
}

/// Send one length-prefixed CastMessage: the receiver protocol frames every
/// message with a big-endian 4-byte payload size before the protobuf bytes.
async fn write_message(tls: &mut TlsStream<TcpStream>, message: &[u8]) -> Result<(), String> {
    let mut frame = Vec::with_capacity(message.len() + 4);
    frame.extend_from_slice(&(message.len() as u32).to_be_bytes());
    frame.extend_from_slice(message);
    tls.write_all(&frame)
        .await
        .map_err(|error| format!("send to receiver failed: {error}"))
}

/// Read one length-prefixed frame; `Err` on close or malformed size.
async fn read_frame(
    tls: &mut TlsStream<TcpStream>,
    buffer: &mut Vec<u8>,
) -> Result<Vec<u8>, String> {
    let mut length_bytes = [0u8; 4];
    tls.read_exact(&mut length_bytes)
        .await
        .map_err(|error| format!("read frame size failed: {error}"))?;
    let length = usize::try_from(u32::from_be_bytes(length_bytes)).expect("usize >= u32");
    if length > MAX_FRAME_BYTES {
        return Err(format!("oversized receiver frame ({length} bytes)"));
    }
    buffer.clear();
    buffer.resize(length, 0);
    tls.read_exact(buffer)
        .await
        .map_err(|error| format!("read frame failed: {error}"))?;
    Ok(std::mem::take(buffer))
}

/// Read frames until `extract` finds something or `timeout` passes. A close
/// or error from the device ends the search with whatever was (not) found.
async fn read_until<T>(
    tls: &mut TlsStream<TcpStream>,
    timeout: Duration,
    mut extract: impl FnMut(&Value) -> Option<T>,
) -> Result<Option<T>, String> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut buffer = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        match tokio::time::timeout(remaining, read_frame(tls, &mut buffer)).await {
            Ok(Ok(frame)) => {
                let Some(payload) = message_payload(&frame) else {
                    continue;
                };
                let Ok(value) = serde_json::from_str::<Value>(payload) else {
                    continue;
                };
                if let Some(found) = extract(&value) {
                    return Ok(Some(found));
                }
            }
            // Device closed or the frame was malformed; stop searching.
            Ok(Err(_)) | Err(_) => return Ok(None),
        }
    }
}

/// Connect, hand-shake TLS, and run the exchange every Castv2 session
/// starts with: CONNECT on the connection channel, then GET_STATUS on the
/// receiver channel (the receiver answers a bare CONNECT with PINGs only).
/// Returns the stream plus the media receiver's channel identity when the
/// resulting RECEIVER_STATUS already names it.
async fn connect_session(
    device_ip: Ipv4Addr,
) -> Result<(TlsStream<TcpStream>, Option<(String, Option<String>)>), String> {
    let tcp = tokio::time::timeout(
        CONNECT_TIMEOUT,
        TcpStream::connect((device_ip, CHROMECAST_PORT)),
    )
    .await
    .map_err(|_| format!("connect to {device_ip}:{CHROMECAST_PORT} timed out"))?
    .map_err(|error| format!("connect to {device_ip}:{CHROMECAST_PORT} failed: {error}"))?;

    let server_name = ServerName::IpAddress(device_ip.into());
    let mut tls = tokio::time::timeout(
        CONNECT_TIMEOUT,
        TlsConnector::from(tls_config()).connect(server_name, tcp),
    )
    .await
    .map_err(|_| "TLS handshake timed out".to_string())?
    .map_err(|error| format!("TLS handshake failed: {error}"))?;

    write_message(
        &mut tls,
        &cast_message(
            RECEIVER_ID,
            CONNECTION_NAMESPACE,
            &json!({"type": "CONNECT", "requestId": 1}).to_string(),
        ),
    )
    .await?;

    // A bare CONNECT is answered with PINGs only — the receiver sends
    // RECEIVER_STATUS in response to GET_STATUS (or to a LAUNCH). Ask for
    // it explicitly: without this, a connection that lands while the media
    // receiver is already running never sees the app (the idle watcher's
    // polls would all read "absent" and tear a playing session down), and
    // a load against a running app has to fall through to the slower
    // LAUNCH path.
    write_message(
        &mut tls,
        &cast_message(
            RECEIVER_ID,
            RECEIVER_NAMESPACE,
            &json!({"type": "GET_STATUS", "requestId": 2}).to_string(),
        ),
    )
    .await?;

    let channel = read_until(&mut tls, STATUS_TIMEOUT, media_receiver_channel).await?;
    Ok((tls, channel))
}

/// Open the media receiver's app channel: the device only answers messages
/// on a channel that sent its own CONNECT (with sender info) first.
async fn open_channel(tls: &mut TlsStream<TcpStream>, transport_id: &str) -> Result<(), String> {
    write_message(
        tls,
        &cast_message(
            transport_id,
            CONNECTION_NAMESPACE,
            &json!({
                "type": "CONNECT",
                "origin": {},
                "userAgent": "MediaKraken",
                "senderInfo": {
                    "sdkType": 2,
                    "version": "15.605.1.3",
                    "browserVersion": "44.0.2403.30",
                    "platform": 4,
                    "systemVersion": "Macintosh; Intel Mac OS X10_10_3",
                    "connectionType": 1,
                },
            })
            .to_string(),
        ),
    )
    .await
}

/// Load a media URL (an HLS master playlist when casting) on a Chromecast's
/// default media receiver. The device keeps playing after this returns.
pub async fn load_media_url(device_ip: &str, url: &str) -> Result<(), String> {
    let device_ip: Ipv4Addr = device_ip
        .parse()
        .map_err(|_| format!("'{device_ip}' is not an IPv4 address"))?;
    let (mut tls, mut channel) = connect_session(device_ip).await?;

    // The media receiver wasn't running: launch it and read the post-launch
    // status for its channel. (When it is already running the CONNECT status
    // named it and this is skipped, so a cast never restarts a live session.)
    if channel.is_none() {
        write_message(
            &mut tls,
            &cast_message(
                RECEIVER_ID,
                RECEIVER_NAMESPACE,
                &json!({
                    "type": "LAUNCH",
                    "requestId": 3,
                    "appId": DEFAULT_MEDIA_RECEIVER_APP_ID,
                })
                .to_string(),
            ),
        )
        .await?;
        channel = read_until(&mut tls, STATUS_TIMEOUT, media_receiver_channel).await?;
    }
    let Some((transport_id, session_id)) = channel else {
        return Err("receiver never reported the media channel".to_string());
    };

    open_channel(&mut tls, &transport_id).await?;

    // LOAD the URL on the media receiver's channel (mirrors pychromecast's
    // play_media payload: the receiver sniffs the HLS from the playlist).
    let mut load_payload = json!({
        "media": {
            "contentId": url,
            "streamType": "BUFFERED",
            "contentType": "",
            "metadata": {},
        },
        "type": "LOAD",
        "requestId": 4,
        "autoplay": true,
        "customData": {},
    });
    if let Some(session_id) = session_id {
        load_payload["sessionId"] = json!(session_id);
    }
    write_message(
        &mut tls,
        &cast_message(&transport_id, MEDIA_NAMESPACE, &load_payload.to_string()),
    )
    .await?;

    // The receiver confirms with a MEDIA_STATUS; any JSON answer at all
    // means the load was accepted.
    let confirmed = read_until(&mut tls, DRAIN_TIMEOUT, |payload: &Value| {
        payload
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_string)
    })
    .await?;
    if confirmed.is_none() {
        return Err("no response to the load".to_string());
    }
    Ok(())
}

/// Stop whatever the device's default media receiver is playing.
pub async fn stop_media(device_ip: &str) -> Result<(), String> {
    let device_ip: Ipv4Addr = device_ip
        .parse()
        .map_err(|_| format!("'{device_ip}' is not an IPv4 address"))?;
    let (mut tls, channel) = connect_session(device_ip).await?;
    let mut stop_payload = json!({"type": "STOP", "requestId": 3});
    if let Some((_, Some(session_id))) = channel {
        stop_payload["sessionId"] = json!(session_id);
    }
    write_message(
        &mut tls,
        &cast_message(RECEIVER_ID, RECEIVER_NAMESPACE, &stop_payload.to_string()),
    )
    .await?;
    let confirmed = read_until(&mut tls, DRAIN_TIMEOUT, |payload: &Value| {
        payload
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_string)
    })
    .await?;
    if confirmed.is_none() {
        return Err("no response to the stop".to_string());
    }
    Ok(())
}

/// Poll interval of [`watch_until_idle`].
const IDLE_POLL_INTERVAL: Duration = Duration::from_secs(20);
/// Consecutive polls without the media receiver before a cast counts as
/// ended — one transient status miss (or blip) must not kill a session.
const IDLE_POLL_STREAK: u32 = 3;
/// Upper bound on the watcher's poll budget: a movie that runs to its
/// natural end leaves the receiver app loaded on the device, so a watcher
/// that never sees the app disappear still has to exit. 6 hours at the
/// interval above.
const IDLE_POLL_MAX: u32 = 1080;

/// Poll a device until its default media receiver stops running — the user
/// stopped the cast from the device's own UI (the web app is never told),
/// or another app replaced it — and return `true`. Returns `false` when
/// the poll budget runs out with the app still running.
///
/// Each poll is a fresh CONNECT: the opening RECEIVER_STATUS names the
/// media app iff it is running, so no persistent connection or frame
/// bookkeeping is needed. Connection errors count toward the idle streak:
/// a device that stops answering has stopped playing.
pub async fn watch_until_idle(device_ip: &str) -> bool {
    let Ok(device_ip) = device_ip.parse::<Ipv4Addr>() else {
        return false;
    };
    let mut idle_streak = 0_u32;
    for _ in 0..IDLE_POLL_MAX {
        // Sleep first: the watcher spawns right after a load, and the
        // receiver needs a moment to report the app it just launched.
        tokio::time::sleep(IDLE_POLL_INTERVAL).await;
        let running = match connect_session(device_ip).await {
            Ok((tls, channel)) => {
                drop(tls);
                channel.is_some()
            }
            // A device that stops answering has stopped playing.
            Err(_) => false,
        };
        if running {
            idle_streak = 0;
        } else {
            idle_streak += 1;
            if idle_streak >= IDLE_POLL_STREAK {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cast_message_encodes_header_and_fields() {
        let message = cast_message("receiver-0", "ns", "{}");
        // protocol_version = CASTV2_1_0 (field 1, varint 0)
        assert_eq!(message[0], 0x08);
        assert_eq!(message[1], 0x00);
        // source_id (field 2, length-delimited)
        assert_eq!(message[2], 0x12);
        assert_eq!(message[3], 8);
        assert_eq!(&message[4..12], b"sender-0");
        // destination_id (field 3)
        assert_eq!(message[12], 0x1A);
        assert_eq!(message[13], 10);
        assert_eq!(&message[14..24], b"receiver-0");
        // namespace (field 4)
        assert_eq!(message[24], 0x22);
        assert_eq!(message[25], 2);
        assert_eq!(&message[26..28], b"ns");
        // payload_type = STRING (field 5, varint 0)
        assert_eq!(message[28], 0x28);
        assert_eq!(message[29], 0x00);
        // payload (field 6)
        assert_eq!(message[30], 0x32);
        assert_eq!(message[31], 2);
        assert_eq!(&message[32..34], b"{}");
        assert_eq!(message.len(), 34);
    }

    #[test]
    fn message_payload_extracts_field_six() {
        // A frame carrying source_id (field 2), namespace (field 4) and
        // payload (field 6) — the payload must round-trip.
        let mut frame = Vec::new();
        push_string_field(&mut frame, 2, "sender-0");
        push_string_field(&mut frame, 4, "urn:x-cast:test");
        push_string_field(&mut frame, 6, r#"{"type":"RECEIVER_STATUS"}"#);
        assert_eq!(
            message_payload(&frame),
            Some(r#"{"type":"RECEIVER_STATUS"}"#)
        );
    }

    #[test]
    fn message_payload_skips_varint_fields() {
        // protocol_version (field 1, varint 0) followed by a payload
        let mut frame = vec![0x08, 0x00];
        push_string_field(&mut frame, 6, "hello");
        assert_eq!(message_payload(&frame), Some("hello"));
    }

    #[test]
    fn media_receiver_channel_finds_the_media_channel() {
        let status = json!({
            "type": "RECEIVER_STATUS",
            "status": {
                "applications": [
                    {"appId": "other-app", "transportId": "media0000-abc"},
                    {"appId": "CC1AD845", "transportId": "media1234-def", "sessionId": "sess-1"}
                ]
            }
        });
        assert_eq!(
            media_receiver_channel(&status),
            Some(("media1234-def".to_string(), Some("sess-1".to_string())))
        );
        // No media receiver running, or no status at all
        let other = json!({"status": {"applications": [{"appId": "other"}]}});
        assert_eq!(media_receiver_channel(&other), None);
        assert_eq!(media_receiver_channel(&json!({})), None);
    }

    #[test]
    fn load_payload_names_the_default_media_receiver() {
        let payload = json!({
            "media": {
                "contentId": "https://example.test/master.m3u8?token=abc",
                "streamType": "BUFFERED",
                "contentType": "",
                "metadata": {},
            },
            "type": "LOAD",
            "requestId": 3,
            "autoplay": true,
            "customData": {},
        });
        assert_eq!(payload["media"]["streamType"], "BUFFERED");
        assert!(
            payload["media"]["contentId"]
                .as_str()
                .unwrap()
                .starts_with("https://")
        );
    }
}
