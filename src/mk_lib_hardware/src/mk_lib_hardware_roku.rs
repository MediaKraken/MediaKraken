// https://github.com/RoseSecurity/Abusing-Roku-APIs
// http://sdkdocs.roku.com/display/sdkdoc/External+Control+Guide

use std::net::Ipv4Addr;
use std::time::Duration;

use crate::mk_lib_hardware_ssdp;
use futures_util::stream::StreamExt;
use mk_lib_network::mk_lib_network;
use serde_json::json;
use url::Url;

pub async fn mk_lib_hardware_roku_discover() -> Result<Vec<Url>, Box<dyn std::error::Error>> {
    let responses = mk_lib_hardware_ssdp::mk_lib_hardware_ssdp_search("roku:ecp").await?;
    let urls = responses
        .iter()
        .filter_map(|resp| Url::parse(resp.location()).ok())
        .collect();
    Ok(urls)
}

/// A Roku found by the unicast ECP probe sweep.
#[derive(Debug, Clone)]
pub struct RokuDevice {
    /// Address the ECP endpoint answered on.
    pub address: String,
    /// The device's friendly name (what the Roku calls itself).
    pub name: String,
    /// Model number, e.g. `4630X` — the capability-mapping key.
    pub model_number: String,
    /// Marketing name, e.g. "Roku Premiere+".
    pub model_name: String,
}

/// Roku's ECP (External Control Protocol) port — every Roku answers
/// `/query/device-info` there over plain HTTP.
const ROKU_ECP_PORT: u16 = 8060;
/// Per-host probe budget: a live device answers device-info in well under
/// a second; anything slower is a dead address, not a slow Roku.
const ROKU_PROBE_TIMEOUT: Duration = Duration::from_millis(1200);
/// Probes in flight at once. A /24 sweep is 254 hosts; at this
/// concurrency the whole block answers in a couple of seconds.
const ROKU_PROBE_CONCURRENCY: usize = 64;

/// Discover Rokus by sending unicast ECP probes to every host in a CIDR
/// block and keeping the ones that answer `/query/device-info`.
///
/// Same router-crossing rationale as the Chromecast unicast sweep: the k8s
/// hardware scanner runs on the cluster subnet while the devices live on
/// the LAN subnet, where the SSDP multicast query never reaches them. The
/// multicast [`mk_lib_hardware_roku_discover`] stays as the same-L2 pass.
pub async fn mk_lib_hardware_roku_discover_unicast(
    cidr: &str,
) -> Result<Vec<RokuDevice>, Box<dyn std::error::Error>> {
    let (network, mask) = roku_cidr_to_network_mask(cidr)
        .ok_or_else(|| format!("{cidr:?} is not a valid IPv4 CIDR"))?;
    // Same host convention as the Chromecast/ONVIF sweeps: 1..!mask.
    let host_count = (!mask).saturating_sub(1);

    let results = futures_util::stream::iter(1..=host_count)
        .map(|host| async move { roku_probe_device(Ipv4Addr::from(network + host)).await })
        .buffer_unordered(ROKU_PROBE_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    // flatten drops the probes that found no Roku.
    Ok(results.into_iter().flatten().collect())
}

/// Probe one address: fetch device-info, keep it only when a Roku answered
/// (the model-number tag is the discriminator — other 8060 responders are
/// not Rokus).
async fn roku_probe_device(address: Ipv4Addr) -> Result<RokuDevice, ()> {
    let url = format!("http://{address}:{ROKU_ECP_PORT}/query/device-info");
    // The file's existing `use mk_lib_network::mk_lib_network;` import puts
    // the inner module in scope under the crate's name.
    let Ok(Ok(body)) =
        tokio::time::timeout(ROKU_PROBE_TIMEOUT, mk_lib_network::mk_data_from_url(url)).await
    else {
        return Err(());
    };
    let Some(model_number) = roku_xml_field(&body, "model-number") else {
        return Err(());
    };
    Ok(RokuDevice {
        address: address.to_string(),
        name: roku_xml_field(&body, "friendly-device-name").unwrap_or_else(|| model_number.clone()),
        model_number,
        model_name: roku_xml_field(&body, "model-name").unwrap_or_default(),
    })
}

/// One element's text content from a flat XML document; `None` when the tag
/// is absent or empty. device-info is a flat tag list, so a linear search
/// beats pulling in a parser crate.
fn roku_xml_field(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let value = xml[start..end].trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// Convert a CIDR block ("192.168.1.0/24") into the (network address,
/// netmask) pair the sweep iterates. The address is masked, so non-aligned
/// input still sweeps the whole block (same convention as the ONVIF sweep).
fn roku_cidr_to_network_mask(cidr: &str) -> Option<(u32, u32)> {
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

pub async fn mk_lib_hardware_roku_command(
    roku_addr: String,
    roku_port: i8,
    roku_command: String,
    roku_command_seconds: i8,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let roku_url = format!("http://{}:{}/", roku_addr, roku_port);
    let mut request_json: serde_json::Value = json!({});
    if roku_command_seconds > 0 {
        // Long press via Roku ECP: key down, hold, key up (the converted
        // Python urllib.request / time.sleep sequence). keydown/keyup answer
        // 200 with an empty body, so read them as text, not JSON.
        mk_lib_network::mk_data_from_url(format!("{}keydown/{}", roku_url, roku_command)).await?;
        // The branch guarantees a positive hold time; try_from keeps the
        // i8 -> u64 conversion explicit.
        let hold_secs = u64::try_from(roku_command_seconds)
            .map_err(|_| "roku_command_seconds must be positive")?;
        tokio::time::sleep(Duration::from_secs(hold_secs)).await;
        mk_lib_network::mk_data_from_url(format!("{}keyup/{}", roku_url, roku_command)).await?;
    } else {
        request_json = mk_lib_network::mk_data_from_url_to_json(format!(
            "{}keypress/{}",
            roku_url, roku_command
        ))
        .await?;
    }
    Ok(request_json)
}

pub async fn mk_lib_hardware_roku_app_list(
    roku_addr: String,
    roku_port: i8,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let request_json: serde_json::Value =
        mk_lib_network::mk_data_from_url_to_json(format!("{}:{}/query/apps", roku_addr, roku_port))
            .await?;
    Ok(request_json)
}

pub async fn mk_lib_hardware_roku_app_launch(
    roku_addr: String,
    roku_port: i16,
    roku_app_id: String,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let request_json: serde_json::Value = mk_lib_network::mk_data_from_url_to_json(format!(
        "{}:{}/launch/{}",
        roku_addr, roku_port, roku_app_id
    ))
    .await?;
    Ok(request_json)
}

pub async fn mk_lib_hardware_roku_icon_save(
    roku_addr: String,
    roku_port: i16,
    roku_app_id: String,
    file_path: String,
) -> Result<(), Box<dyn std::error::Error>> {
    mk_lib_network::mk_download_file_from_url(
        format!("{}:{}/query/icon/{}", roku_addr, roku_port, roku_app_id),
        &file_path,
    )
    .await?;
    Ok(())
}

pub async fn mk_lib_hardware_roku_touch_sreen(
    roku_addr: String,
    roku_port: i16,
    x_pos: u16,
    y_pos: u16,
) -> Result<(), Box<dyn std::error::Error>> {
    mk_lib_network::mk_data_from_url(format!(
        "{}:{}/input?touch.0.x={}.0&touch.0.y={}.0&touch.0.op=down",
        roku_addr, roku_port, x_pos, y_pos
    ))
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE_INFO: &str = r#"<?xml version="1.0" encoding="UTF-8" ?>
<device-info>
	<udn>29880009-9401-108b-8027-88dea92ec689</udn>
	<vendor-name>Roku</vendor-name>
	<model-name>Roku Premiere+</model-name>
	<model-number>4630X</model-number>
	<friendly-device-name>Roku Premiere+</friendly-device-name>
</device-info>"#;

    #[test]
    fn roku_xml_field_extracts_values() {
        assert_eq!(
            roku_xml_field(DEVICE_INFO, "model-number").as_deref(),
            Some("4630X")
        );
        assert_eq!(
            roku_xml_field(DEVICE_INFO, "model-name").as_deref(),
            Some("Roku Premiere+")
        );
    }

    #[test]
    fn roku_xml_field_handles_missing_and_empty() {
        assert_eq!(roku_xml_field(DEVICE_INFO, "nope"), None);
        assert_eq!(roku_xml_field("<a></a>", "a"), None);
        // A tag that appears only as a closing tag is not a field.
        assert_eq!(roku_xml_field("</a>", "a"), None);
    }

    #[test]
    fn roku_cidr_parses_and_masks() {
        assert_eq!(
            roku_cidr_to_network_mask("192.168.1.37/24"),
            Some((
                u32::from(Ipv4Addr::new(192, 168, 1, 0)),
                u32::from(Ipv4Addr::new(255, 255, 255, 0))
            ))
        );
        assert_eq!(roku_cidr_to_network_mask("192.168.1.0/33"), None);
        assert_eq!(roku_cidr_to_network_mask("nope"), None);
    }
}
