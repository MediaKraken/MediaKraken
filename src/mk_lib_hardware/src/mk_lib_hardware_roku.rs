// https://github.com/RoseSecurity/Abusing-Roku-APIs
// http://sdkdocs.roku.com/display/sdkdoc/External+Control+Guide

use std::time::Duration;

use crate::mk_lib_hardware_ssdp;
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
