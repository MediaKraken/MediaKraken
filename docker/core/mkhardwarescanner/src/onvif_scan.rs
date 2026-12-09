// ONVIF camera discovery for the hardware scanner.
//
// This lives at app level (rather than in mk_lib_hardware) because cargo
// package/publish reject git dependencies — lumeohq/onvif-rs is not on any
// registry — so the git dep stays in the app's Cargo.toml, like mkwebaxum's
// axum-flash.

use std::net::Ipv4Addr;
use std::time::Duration;

use futures_util::stream::StreamExt;
use onvif::discovery::{self, Device};

/// WS-Discovery probes go out in waves of 32 sockets (onvif-rs' internal
/// MAX_CONCURRENT_SOCK) and each wave gets `duration / waves` to collect
/// replies. Scale the listen window with the CIDR size so /24-class scans
/// get a sane per-host timeout, capped so a huge prefix can't stall the
/// scan for minutes.
const MIN_DURATION: Duration = Duration::from_secs(5);
const PER_WAVE: Duration = Duration::from_millis(500);
const MAX_DURATION: Duration = Duration::from_secs(60);
const SOCKETS_PER_WAVE: u32 = 32;

/// The ONVIF device type every conforming camera advertises; naming it in
/// the probe makes cameras that ignore untyped probes respond.
const PROBE_TYPES: &str = "dn:NetworkVideoTransmitter";

/// Convert a CIDR block ("192.168.1.0/24") into the (network address,
/// dotted-decimal netmask) pair that onvif-rs' unicast discovery mode
/// expects. The address is masked, so non-aligned input ("192.168.1.37/24")
/// still sweeps the whole block.
fn cidr_to_network_mask(cidr: &str) -> Option<(Ipv4Addr, Ipv4Addr)> {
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
    let network = u32::from(addr.parse::<Ipv4Addr>().ok()?) & mask;
    Some((Ipv4Addr::from(network), Ipv4Addr::from(mask)))
}

/// Discover ONVIF cameras in `cidr` by sending unicast WS-Discovery probes
/// to every host in the block.
///
/// Unicast (rather than onvif-rs' default multicast) mode is deliberate:
/// this runs inside a k8s pod, where multicast probes don't cross the
/// overlay network. It requires the pod's node to have a route to the
/// block, and cameras that only answer multicast probes won't be found.
pub async fn discover_onvif_cameras(cidr: &str) -> Result<Vec<Device>, Box<dyn std::error::Error>> {
    let (network, network_mask) =
        cidr_to_network_mask(cidr).ok_or_else(|| format!("{cidr:?} is not a valid IPv4 CIDR"))?;

    // Mirror onvif-rs' enumerate_network_v4 (it probes hosts 1..!mask) to
    // size the listen window: waves = hosts / 32, each wave gets PER_WAVE.
    let hosts = (!u32::from(network_mask)).saturating_sub(1);
    let waves = (hosts / SOCKETS_PER_WAVE).max(1);
    let duration = (PER_WAVE * waves).clamp(MIN_DURATION, MAX_DURATION);

    let mut builder = discovery::DiscoveryBuilder::default();
    builder
        .duration(duration)
        .discovery_mode(discovery::DiscoveryMode::Unicast {
            network,
            network_mask,
        })
        .probe_types(PROBE_TYPES);
    // listen_address stays 0.0.0.0: inside the pod the egress interface is
    // picked by the node's route table, and a node IP can't be bound from
    // the pod netns without hostNetwork.

    let devices = builder.run().await?.collect::<Vec<_>>().await;
    Ok(devices)
}
