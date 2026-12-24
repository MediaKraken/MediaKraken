use futures_util::{pin_mut, stream::StreamExt};
use serde::Serialize;
use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;

const CHROMECAST_SERVICE_NAME: &str = "_googlecast._tcp.local";

/// Every mDNS responder listens on this port; unicast probes target it
/// directly (the mdns crate multicasts to 224.0.0.251:5353 instead).
const CHROMECAST_MDNS_PORT: u16 = 5353;

/// How often the mDNS PTR query is re-sent while discovering. The mdns
/// crate drives re-queries with async-std's interval stream, whose first
/// tick fires only after a full period — the first query goes out one
/// interval after discovery starts, so the collection window (below) must
/// outlive that delay plus enough query/response rounds for slow or
/// sleepy devices.
const CHROMECAST_QUERY_INTERVAL: Duration = Duration::from_secs(5);

/// How long to collect responses before returning. The mdns discovery
/// stream never ends on its own (the interval given to
/// `discover::all`/`discover::interface` is a re-query period, not a
/// timeout), so collection has to be bounded here or the scan hangs
/// forever on the Chromecast step.
const CHROMECAST_COLLECT_WINDOW: Duration = Duration::from_secs(20);

/// How long to wait for answers after the last unicast probe leaves.
/// Devices reply to a unicast PTR query in well under a second; the
/// window only has to cover slow stacks.
const CHROMECAST_UNICAST_REPLY_WINDOW: Duration = Duration::from_secs(5);

/// Hosts are probed in waves so a wide block doesn't fire the entire
/// sweep at the NIC in one burst.
const CHROMECAST_UNICAST_WAVE: u32 = 64;

#[derive(Debug, Clone, Serialize)]
pub struct ChromecastDevice {
    pub hostname: String,
    /// Friendly name from the device's mDNS TXT record (`fn=` field, the
    /// Cast protocol's friendlyName), falling back to `hostname` when the
    /// device advertises none. This is the name a user would type into a
    /// manual add, so saved-device dedupe (name + IP) matches across both
    /// paths.
    pub name: String,
    pub address: String,
}

/// The friendly name a Chromecast advertises in its TXT record as `fn=`;
/// falls back to the mDNS instance name when absent or empty.
fn chromecast_friendly_name<'a>(
    mut txt_records: impl Iterator<Item = &'a str>,
    hostname: &'a str,
) -> String {
    txt_records
        .find_map(|txt| txt.strip_prefix("fn="))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| hostname.to_string())
}

pub async fn mk_hardware_chromecast_discover()
-> Result<Vec<ChromecastDevice>, Box<dyn std::error::Error>> {
    let discovery = mdns::discover::all(CHROMECAST_SERVICE_NAME, CHROMECAST_QUERY_INTERVAL)?;
    Ok(chromecast_discover_collect(discovery).await)
}

/// Same as `mk_hardware_chromecast_discover`, but the mDNS query is bound
/// to the interface holding `interface_ip` (`mdns::discover::interface`),
/// so the scan is limited to that interface's broadcast domain — required
/// for true per-subnet scans on hosts that reach multiple subnets through
/// different interfaces.
///
/// Passing `Ipv4Addr::UNSPECIFIED` (0.0.0.0) behaves like
/// `mk_hardware_chromecast_discover` (the kernel picks the egress
/// interface).
pub async fn mk_hardware_chromecast_discover_interface(
    interface_ip: Ipv4Addr,
) -> Result<Vec<ChromecastDevice>, Box<dyn std::error::Error>> {
    let discovery = mdns::discover::interface(
        CHROMECAST_SERVICE_NAME,
        CHROMECAST_QUERY_INTERVAL,
        interface_ip,
    )?;
    Ok(chromecast_discover_collect(discovery).await)
}

/// Parse a CIDR block ("192.168.1.0/24") into its masked network address
/// and netmask. Non-aligned input ("192.168.1.37/24") resolves to the block
/// it belongs to, so callers can pass a bare host address.
fn parse_ipv4_cidr(cidr: &str) -> Option<(u32, u32)> {
    let (addr, prefix) = cidr.split_once('/')?;
    let prefix: u32 = prefix.parse().ok()?;
    if prefix > 32 {
        return None;
    }
    let mask = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    };
    Some((u32::from(addr.parse::<Ipv4Addr>().ok()?) & mask, mask))
}

/// The host addresses inside a CIDR block that unicast probes are sent to:
/// every address after the network one (same convention as the ONVIF
/// unicast sweep, which probes `1..!mask`).
fn unicast_probe_targets(network: u32, mask: u32) -> impl Iterator<Item = Ipv4Addr> {
    let host_count = (!mask).saturating_sub(1);
    (1..=host_count).map(move |host| Ipv4Addr::from(network + host))
}

/// Discover Chromecasts by sending unicast mDNS PTR queries to every host
/// in a CIDR block and collecting answers on an ephemeral port.
///
/// Unlike [`mk_hardware_chromecast_discover`] (multicast, same-L2 only),
/// unicast probes cross routers as long as the scanning host has a route
/// to the block — the k8s hardware scanner runs on the cluster subnet while
/// the devices it scans live on the LAN subnet, where the multicast query
/// never reaches them. Devices must answer unicast queries on port 5353
/// (standard mDNS behavior, and what Chromecasts do); anything that only
/// answers multicast probes is still caught by the multicast path.
pub async fn mk_hardware_chromecast_discover_unicast(
    cidr: &str,
) -> Result<Vec<ChromecastDevice>, Box<dyn std::error::Error>> {
    let (network, mask) =
        parse_ipv4_cidr(cidr).ok_or_else(|| format!("{cidr:?} is not a valid IPv4 CIDR"))?;

    let socket = tokio::net::UdpSocket::bind("0.0.0.0:0").await?;

    // One PTR query for the cast service, built the same way the mdns crate
    // builds its multicast query, with the unicast-response bit set so
    // devices reply to the sender instead of multicasting.
    let mut builder = dns_parser::Builder::new_query(0, false);
    builder.add_question(
        CHROMECAST_SERVICE_NAME,
        true,
        dns_parser::QueryType::PTR,
        dns_parser::QueryClass::IN,
    );
    let query = builder
        .build()
        .map_err(|e| format!("mDNS query build failed: {e:?}"))?;

    // Probe the block in waves. A dead host just makes send_to fail (no
    // route, ICMP port unreachable, or plain silence); keep sweeping.
    let mut wave = Vec::with_capacity(CHROMECAST_UNICAST_WAVE as usize);
    for target in unicast_probe_targets(network, mask) {
        wave.push(target);
        if wave.len() >= CHROMECAST_UNICAST_WAVE as usize {
            send_probe_wave(&socket, &query, &mut wave).await;
        }
    }
    send_probe_wave(&socket, &query, &mut wave).await;

    // Collect answers until the reply window closes — same bounded-loop
    // pattern as the multicast collector (recv_from has no natural end).
    let deadline = tokio::time::Instant::now() + CHROMECAST_UNICAST_REPLY_WINDOW;
    let mut seen = HashSet::new();
    let mut devices = Vec::new();
    let mut buffer = vec![0; 4096];
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, socket.recv_from(&mut buffer)).await {
            Ok(Ok((count, _from))) => {
                let Ok(packet) = dns_parser::Packet::parse(&buffer[..count]) else {
                    continue;
                };
                let response = mdns::Response::from_packet(&packet);
                let Some(hostname) = response.hostname() else {
                    continue;
                };
                let Some(addr) = response.socket_address() else {
                    continue;
                };

                let hostname = hostname.to_string();
                let name = chromecast_friendly_name(response.txt_records(), &hostname);
                let address = addr.to_string();

                if seen.insert((hostname.clone(), address.clone())) {
                    devices.push(ChromecastDevice {
                        hostname,
                        name,
                        address,
                    });
                }
            }
            // The listener socket errored; no further answers can arrive.
            Ok(Err(_)) => break,
            // Reply window elapsed.
            Err(_) => break,
        }
    }

    Ok(devices)
}

/// Send the probe query to every target in a wave and clear the wave.
async fn send_probe_wave(socket: &tokio::net::UdpSocket, query: &[u8], wave: &mut Vec<Ipv4Addr>) {
    for target in wave.drain(..) {
        let target = SocketAddrV4::new(target, CHROMECAST_MDNS_PORT);
        let _ = socket.send_to(query, target).await;
    }
    // Let the kernel flush between waves so answers can queue up.
    tokio::task::yield_now().await;
}

async fn chromecast_discover_collect(
    discovery: mdns::discover::Discovery,
) -> Vec<ChromecastDevice> {
    let stream = discovery.listen();

    pin_mut!(stream);

    let mut seen = HashSet::new();
    let mut devices = Vec::new();

    // The discovery stream never ends on its own — the interval handed to
    // discover::all/interface is a re-query period, not a timeout — so
    // collect until an explicit deadline instead (same pattern as the
    // samsung announcement listener). Anything found before the window
    // closes is still returned.
    let deadline = tokio::time::Instant::now() + CHROMECAST_COLLECT_WINDOW;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, stream.next()).await {
            Ok(Some(Ok(response))) => {
                let Some(hostname) = response.hostname() else {
                    continue;
                };

                let Some(addr) = response.socket_address() else {
                    continue;
                };

                let hostname = hostname.to_string();
                let name = chromecast_friendly_name(response.txt_records(), &hostname);
                let address = addr.to_string();

                if seen.insert((hostname.clone(), address.clone())) {
                    devices.push(ChromecastDevice {
                        hostname,
                        name,
                        address,
                    });
                }
            }
            // The listener socket errored; no further responses can arrive.
            Ok(Some(Err(_))) => break,
            // Stream ended.
            Ok(None) => break,
            // Deadline reached.
            Err(_) => break,
        }
    }

    devices
}

#[cfg(test)]
mod tests {
    use super::ChromecastDevice;
    use serde_json;
    use std::net::Ipv4Addr;

    #[test]
    fn chromecast_device_serialize() {
        let device = ChromecastDevice {
            hostname: "living-room.local".to_string(),
            name: "Living Room".to_string(),
            address: "192.168.1.50:8008".to_string(),
        };
        let json_value = serde_json::to_value(&device).unwrap();
        assert_eq!(json_value["hostname"], "living-room.local");
        assert_eq!(json_value["name"], "Living Room");
        assert_eq!(json_value["address"], "192.168.1.50:8008");
    }

    #[test]
    fn chromecast_device_clone() {
        let device = ChromecastDevice {
            hostname: "bedroom.local".to_string(),
            name: "Bedroom".to_string(),
            address: "192.168.1.51:8008".to_string(),
        };
        let cloned = device.clone();
        assert_eq!(device.hostname, cloned.hostname);
        assert_eq!(device.name, cloned.name);
        assert_eq!(device.address, cloned.address);
    }

    #[test]
    fn chromecast_device_debug_format() {
        let device = ChromecastDevice {
            hostname: "kitchen.local".to_string(),
            name: "Kitchen".to_string(),
            address: "192.168.1.52:8008".to_string(),
        };
        let debug_str = format!("{:?}", device);
        assert!(debug_str.contains("ChromecastDevice"));
    }

    #[test]
    fn chromecast_friendly_name_extracts_fn_field() {
        let txt = ["id=abc123", "fn=Entryway TV", "ve=05", "md=Chromecast"];
        assert_eq!(
            super::chromecast_friendly_name(txt.into_iter(), "instance._googlecast._tcp.local"),
            "Entryway TV"
        );
    }

    #[test]
    fn chromecast_friendly_name_falls_back_to_hostname() {
        let txt = ["id=abc123", "ve=05"];
        assert_eq!(
            super::chromecast_friendly_name(txt.into_iter(), "instance._googlecast._tcp.local"),
            "instance._googlecast._tcp.local"
        );
        // an empty fn= is treated as absent
        let txt = ["id=abc123", "fn="];
        assert_eq!(
            super::chromecast_friendly_name(txt.into_iter(), "instance.local"),
            "instance.local"
        );
    }

    #[test]
    fn parse_ipv4_cidr_masks_and_parses() {
        assert_eq!(
            super::parse_ipv4_cidr("192.168.1.0/24"),
            Some((0xC0A8_0100, 0xFFFF_FF00))
        );
        // non-aligned input still resolves to the block it belongs to
        assert_eq!(
            super::parse_ipv4_cidr("192.168.1.37/24"),
            Some((0xC0A8_0100, 0xFFFF_FF00))
        );
        assert_eq!(
            super::parse_ipv4_cidr("10.0.0.0/8"),
            Some((0x0A00_0000, 0xFF00_0000))
        );
        assert_eq!(super::parse_ipv4_cidr("0.0.0.0/0"), Some((0, 0)));
        assert_eq!(super::parse_ipv4_cidr("192.168.1.1/33"), None);
        assert_eq!(super::parse_ipv4_cidr("192.168.1/24"), None);
        assert_eq!(super::parse_ipv4_cidr("not-a-cidr"), None);
    }

    #[test]
    fn unicast_probe_targets_skip_network_address() {
        let targets: Vec<Ipv4Addr> =
            super::unicast_probe_targets(0xC0A8_0100, 0xFFFF_FF00).collect();
        assert_eq!(targets.len(), 254);
        assert_eq!(targets.first(), Some(&Ipv4Addr::new(192, 168, 1, 1)));
        assert_eq!(targets.last(), Some(&Ipv4Addr::new(192, 168, 1, 254)));
    }

    #[test]
    fn unicast_probe_targets_empty_for_host_blocks() {
        // /31 and /32 have no hosts after the network address under the
        // 1..!mask convention (same as the ONVIF unicast sweep)
        assert_eq!(
            super::unicast_probe_targets(0x0A00_0101, 0xFFFF_FFFE).count(),
            0
        );
        assert_eq!(
            super::unicast_probe_targets(0x0A00_0101, 0xFFFF_FFFF).count(),
            0
        );
    }

    /// Manual check against the real LAN: sweeps CHROMECAST_SWEEP_CIDR
    /// (default 192.168.1.0/24) and expects at least one Chromecast to
    /// answer. Run with:
    /// `cargo test chromecast_unicast_sweep_finds_device -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn chromecast_unicast_sweep_finds_device() {
        let cidr =
            std::env::var("CHROMECAST_SWEEP_CIDR").unwrap_or_else(|_| "192.168.1.0/24".into());
        let devices = super::mk_hardware_chromecast_discover_unicast(&cidr)
            .await
            .expect("unicast sweep failed");
        assert!(
            !devices.is_empty(),
            "no Chromecast answered the unicast sweep of {cidr}"
        );
        println!("unicast sweep of {cidr} found: {devices:?}");
    }
}
