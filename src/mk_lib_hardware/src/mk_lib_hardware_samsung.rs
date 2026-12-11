// Samsung Smart TV discovery + details.
//
// Discovery: SSDP, same shared helper as synology/alexa/hdhomerun — an
// ssdp:all sweep filtered to Samsung/Tizen responders. Samsung TVs answer
// with SERVER "SHP, UPnP/1.0, Samsung UPnP SDK/1.0" and a LOCATION
// description URL (typically http://<ip>:9197/dmr).
//
// Details: the documented Smart View LAN API — GET http://<ip>:8001/api/v2/
// returns the device JSON (name, modelName, wifiMac, ...) with no auth
// (Samsung Smart View SDK debugging docs). Port 8002 is the TLS variant
// with a self-signed cert, so stay on plain http/8001. Pre-2016 (Orsay)
// TVs don't serve it.
//
// UDP 20012: IANA "ss-idi-disc" (Samsung Interdevice Interaction
// discovery) — Samsung devices announce presence/capabilities there via
// broadcast (and possibly multicast) UDP. The announcement payload format
// is not publicly documented, so mk_lib_hardware_samsung_20012_listen
// returns raw (source IP, payload) pairs — it doubles as the capture tool
// for working out what the TVs actually send. Broadcast/multicast
// announcements don't cross a k8s pod overlay network (same caveat as
// ONVIF multicast): this only sees TVs when the process runs on the TVs'
// LAN (Pi apps, hostNetwork pods, dev machines). A multicast group we
// don't know can't be joined, so only broadcast/unicast announcements are
// guaranteed to arrive.

use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;

use crate::mk_lib_hardware_ssdp;
use mk_lib_network::mk_lib_network;
use tokio::net::UdpSocket;
use url::Url;

const SAMSUNG_DISCOVERY_TARGET: &str = "ssdp:all";
const SAMSUNG_KEYWORDS: [&str; 2] = ["samsung", "tizen"];
/// IANA-registered "ss-idi-disc" port — Samsung Interdevice Interaction discovery.
const SAMSUNG_IDI_DISC_PORT: u16 = 20012;
/// Smart View LAN API port (plain http; 8002 is the self-signed-cert TLS variant).
const SAMSUNG_API_PORT: u16 = 8001;

/// Discover Samsung TVs via SSDP; returns their LOCATION URLs (the URL
/// host is the TV's IP). One TV answers an ssdp:all sweep many times (once
/// per UPnP service it embeds), so results are deduplicated.
pub async fn mk_lib_hardware_samsung_discover() -> Vec<Url> {
    let Ok(responses) =
        mk_lib_hardware_ssdp::mk_lib_hardware_ssdp_search(SAMSUNG_DISCOVERY_TARGET).await
    else {
        return Vec::new();
    };

    let mut seen = HashSet::new();
    mk_lib_hardware_ssdp::mk_lib_hardware_ssdp_filter_locations(&responses, &SAMSUNG_KEYWORDS)
        .into_iter()
        .filter_map(|loc| Url::parse(&loc).ok())
        .filter(|url| seen.insert(url.clone()))
        .collect()
}

/// Pull details for one TV from its Smart View LAN API:
/// GET http://<ip>:8001/api/v2/ -> {"device": {"name": ..., "modelName": ...,
/// "wifiMac": ...}} (no auth required for this endpoint).
pub async fn mk_lib_hardware_samsung_details(
    ip: &str,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let url = format!("http://{ip}:{SAMSUNG_API_PORT}/api/v2/");
    let request_json = mk_lib_network::mk_data_from_url_to_json(url).await?;
    Ok(request_json)
}

/// Listen for Samsung ss-idi-disc (UDP 20012) presence announcements for
/// `duration` and return (source IP, raw payload) pairs. The payload format
/// is not publicly documented, so announcements come back unparsed; run
/// this on the TVs' LAN and inspect the captures to derive a parser.
pub async fn mk_lib_hardware_samsung_20012_listen(
    duration: Duration,
) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
    // Bind the well-known port so broadcast/unicast announcements to this
    // host are delivered; an unknown multicast group can't be joined.
    let socket = UdpSocket::bind(SocketAddrV4::new(
        Ipv4Addr::UNSPECIFIED,
        SAMSUNG_IDI_DISC_PORT,
    ))
    .await?;

    let mut announcements = Vec::new();
    // Announcements are small; recv_from truncates anything larger.
    let mut buf = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + duration;

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, socket.recv_from(&mut buf)).await {
            Ok(Ok((len, src))) => announcements.push((
                src.ip().to_string(),
                String::from_utf8_lossy(&buf[..len]).into_owned(),
            )),
            // Transient recv error: keep listening until the deadline.
            Ok(Err(_)) => continue,
            // Deadline reached.
            Err(_) => break,
        }
    }

    Ok(announcements)
}
