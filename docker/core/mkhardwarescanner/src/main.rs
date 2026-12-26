use serde_json::{Value, json};
use std::collections::HashSet;
use std::error::Error;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use tokio::sync::Notify;

mod onvif_scan;

/// True if `subnet` looks like an IPv4 CIDR block ("192.168.1.0/24").
fn is_valid_ipv4_cidr(subnet: &str) -> bool {
    let (ip, prefix) = match subnet.split_once('/') {
        Some((ip, prefix)) => (ip, prefix),
        None => return false,
    };
    ip.parse::<Ipv4Addr>().is_ok() && prefix.parse::<u8>().is_ok_and(|p| p <= 32)
}

/// The subnet's broadcast address (for /31- and /32-blocks, the address itself).
fn subnet_broadcast_addr(subnet: &str) -> Option<Ipv4Addr> {
    let (ip_str, prefix_str) = subnet.split_once('/')?;
    let ip = u32::from(ip_str.parse::<Ipv4Addr>().ok()?);
    let prefix: u32 = prefix_str.parse().ok()?;
    if prefix > 32 {
        return None;
    }
    let mask = if prefix == 0 {
        0
    } else {
        0xFFFF_FFFFu32 << (32 - prefix)
    };
    Some(Ipv4Addr::from((ip & mask) | !mask))
}

/// The local address of the interface the OS would use to reach `dest`.
/// `connect()` on an unconnected UDP socket performs the route lookup
/// without sending a packet.
fn local_addr_towards(dest: SocketAddr) -> Result<SocketAddr, Box<dyn Error>> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    socket.connect(dest)?;
    Ok(socket.local_addr()?)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let (_rabbit_connection, rabbit_channel) =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_connect("mkhardwarescanner").await?;

    let mut rabbit_consumer =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_consumer("mkhardwarescanner", &rabbit_channel)
            .await?;

    // Saved-device store for scan results (mm_hardware_device). The pool is
    // lazy, so a briefly unreachable DB fails the save at scan time instead
    // of startup; POSTGRES_USER/POSTGRES_PASSWORD come from the
    // db-password secret the deployment injects.
    let (db_pool_rw, _db_pool_ro) =
        mk_lib_database::mk_lib_database::mk_lib_database_open_pool(2, 10)
            .await
            .map_err(|e| e.to_string())?;

    tokio::spawn(async move {
        while let Some(msg) = rabbit_consumer.recv().await {
            if let Some(payload) = msg.content {
                let json_message: Value =
                    match serde_json::from_str(&String::from_utf8_lossy(&payload)) {
                        Ok(v) => v,
                        Err(e) => {
                            eprintln!("Failed to parse JSON: {}", e);
                            continue;
                        }
                    };

                // Subnet to scan ("Subnet" in the message, from the admin
                // hardware-scan form). The mDNS (chromecast) scan is bound
                // to the interface that serves the requested subnet (when
                // one can be resolved). The SSDP-based scans (roku,
                // hdhomerun, sonos, dlna) use ssdp-client/sonos_discovery/
                // crab-dlna, which bind to INADDR_ANY and let the kernel
                // pick the egress interface for 239.255.255.250:1900, so
                // they remain best-effort; the onvif scan sweeps the
                // requested CIDR with unicast WS-Discovery probes (the
                // multicast probe can't cross the pod network); the phue
                // scan is a cloud call (discovery.meethue.com) and is not
                // subnet-targetable at all.
                let subnet = json_message
                    .get("Subnet")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let interface_addr: Option<Ipv4Addr> = if !is_valid_ipv4_cidr(subnet) {
                    eprintln!(
                        "Subnet {:?} is missing or not a valid IPv4 CIDR; discovery will scan the local subnet",
                        subnet
                    );
                    None
                } else {
                    match subnet_broadcast_addr(subnet).and_then(|broadcast| {
                        local_addr_towards(SocketAddr::new(IpAddr::V4(broadcast), 0)).ok()
                    }) {
                        Some(local) => {
                            println!("Scanning subnet {} via local interface {}", subnet, local);
                            match local.ip() {
                                IpAddr::V4(v4) => Some(v4),
                                IpAddr::V6(_) => None,
                            }
                        }
                        None => {
                            eprintln!(
                                "Subnet {} supplied but no local route/interface reaches it; discovery cannot reach that subnet",
                                subnet
                            );
                            None
                        }
                    }
                };

                let mut media_devices: Vec<Value> = Vec::new();

                // chromecast discover (mDNS), two passes:
                // 1. multicast, bound to the interface that serves the
                //    requested subnet when one was resolved — finds devices on
                //    the node's own L2 segment, including ones that only
                //    answer multicast probes;
                // 2. unicast PTR sweep of the requested CIDR — multicast
                //    doesn't cross routers, and the pod runs on the cluster
                //    subnet while the devices live on the LAN subnet, so this
                //    is the pass that actually finds them.
                // Results merge with (hostname, address) dedupe. The errors
                // are mapped to a String so the result stays Send (this future
                // crosses later await points inside the spawned task).
                println!("Scanning for Chromecast devices (mDNS)...");
                let mut chromecast_devices = Vec::new();
                let mut chromecast_seen = HashSet::new();
                let chromecast_discover = match interface_addr {
                    Some(ip) => {
                        mk_lib_hardware::mk_lib_hardware_chromecast::
                            mk_hardware_chromecast_discover_interface(ip)
                            .await
                            .map_err(|e| e.to_string())
                    }
                    None => {
                        mk_lib_hardware::mk_lib_hardware_chromecast::mk_hardware_chromecast_discover()
                            .await
                            .map_err(|e| e.to_string())
                    }
                };
                match chromecast_discover {
                    Ok(devices) => {
                        for device in devices {
                            println!(
                                "Chromecast discovered (multicast): {} ({})",
                                device.hostname, device.address
                            );
                            if chromecast_seen
                                .insert((device.hostname.clone(), device.address.clone()))
                            {
                                chromecast_devices.push(device);
                            }
                        }
                    }
                    Err(e) => eprintln!("Chromecast discover failed: {}", e),
                }

                // unicast mDNS sweep — only run when a valid CIDR was given
                // (the multicast pass above already covered the local subnet
                // when none was).
                if is_valid_ipv4_cidr(subnet) {
                    println!("Scanning for Chromecast devices (unicast sweep of {subnet})...");
                    match mk_lib_hardware::mk_lib_hardware_chromecast::
                        mk_hardware_chromecast_discover_unicast(subnet).await
                    {
                        Ok(devices) => {
                            for device in devices {
                                println!(
                                    "Chromecast discovered (unicast): {} ({})",
                                    device.hostname, device.address
                                );
                                if chromecast_seen.insert((
                                    device.hostname.clone(),
                                    device.address.clone(),
                                )) {
                                    chromecast_devices.push(device);
                                }
                            }
                        }
                        Err(e) => eprintln!("Chromecast unicast sweep failed: {}", e),
                    }
                }

                // Persist discovered Chromecasts into mm_hardware_device so
                // the Cast button and the Chromecast page see them without a
                // manual add. Saves are idempotent (duplicate name+IP rows
                // are skipped); the saved name is the device's mDNS friendly
                // name (TXT `fn=`), which is what a user would type into the
                // manual-add form, so both paths dedupe against each other.
                for device in &chromecast_devices {
                    let ip = device
                        .address
                        .split_once(':')
                        .map_or(device.address.as_str(), |(host, _)| host);
                    match mk_lib_database::mk_lib_database_hardware_device::
                        mk_lib_database_hardware_device_chromecast_add(
                            &db_pool_rw,
                            device.name.clone(),
                            ip.to_string(),
                        )
                        .await
                    {
                        Ok(true) => println!(
                            "Chromecast saved to mm_hardware_device: {} ({})",
                            device.name, ip
                        ),
                        Ok(false) => {
                            println!("Chromecast already saved: {} ({})", device.name, ip)
                        }
                        Err(e) => eprintln!("Chromecast save failed: {}", e),
                    }
                }

                media_devices.push(json!({ "Chromecast": chromecast_devices }));

                // crestron device discover
                // mk_lib_hardware_crestron has no discovery function yet (the
                // module is empty); the Python
                // common_hardware_crestron.com_hardware_crestron_discover()
                // was never ported.

                // dlna renders discover (UPnP)
                // NOTE: the published mk_lib_network function discards the
                // discovered renders; it only performs the discovery pass.
                println!("Scanning for DLNA renders (UPnP)...");
                if let Err(e) =
                    mk_lib_network::mk_lib_network_dlna::mk_lib_network_dlna_discover().await
                {
                    eprintln!("DLNA discover failed: {}", e);
                }

                // hdhomerun tuner discovery (SSDP)
                println!("Scanning for HDHomeRun tuners (SSDP)...");
                let hdhomerun =
                    mk_lib_hardware::mk_lib_hardware_hdhomerun::mk_lib_hardware_hdhomerun_discover(
                    )
                    .await
                    .iter()
                    .map(|url| url.to_string())
                    .collect::<Vec<_>>();
                for url in &hdhomerun {
                    println!("HDHomeRun discovered: {}", url);
                }
                media_devices.push(json!({ "HDHomeRun": hdhomerun }));

                // onvif cameras discover (WS-Discovery). Multicast probes
                // don't cross the pod overlay network, so this sweeps the
                // requested CIDR with unicast probes instead; unlike the
                // SSDP scanners there is no best-effort local fallback, so
                // a missing/invalid CIDR just fails this scan.
                println!("Scanning for ONVIF cameras (WS-Discovery)...");
                // The error is mapped to a String before the match so the
                // non-Send Box<dyn Error> isn't held across the save awaits
                // inside the arm (this future must stay Send for tokio::spawn).
                let onvif_discover = onvif_scan::discover_onvif_cameras(subnet)
                    .await
                    .map_err(|e| e.to_string());
                match onvif_discover {
                    Ok(devices) => {
                        if devices.is_empty() {
                            eprintln!("Onvif: no devices discovered in {subnet}");
                        }
                        for device in &devices {
                            println!("Onvif discovered: {:?} {:?}", device.name, device.urls);
                        }
                        // Persist discovered cameras into mm_hardware_device.
                        // StreamURL stays empty — the CCTV grid shows "No
                        // stream configured" until the browser-playable feed
                        // is filled in via the ONVIF page's manual add. The
                        // IP comes from the first advertised URL (the
                        // WS-Discovery address reference can be a UUID).
                        for device in &devices {
                            let Some(ip) = device.urls.first().and_then(|url| url.host_str())
                            else {
                                continue;
                            };
                            let name = device
                                .name
                                .clone()
                                .or_else(|| device.hardware.clone())
                                .unwrap_or_default();
                            let model = device.hardware.clone().unwrap_or_default();
                            match mk_lib_database::mk_lib_database_hardware_device::
                                mk_lib_database_hardware_device_onvif_add(
                                    &db_pool_rw,
                                    name.clone(),
                                    model,
                                    ip.to_string(),
                                    String::new(),
                                )
                                .await
                            {
                                Ok(true) => {
                                    println!("Onvif saved to mm_hardware_device: {name} ({ip})")
                                }
                                Ok(false) => println!("Onvif already saved: {name} ({ip})"),
                                Err(e) => eprintln!("Onvif save failed: {e}"),
                            }
                        }
                        let onvif_devices: Vec<Value> = devices
                            .iter()
                            .map(|d| {
                                json!({
                                    "name": d.name,
                                    "hardware": d.hardware,
                                    "address": d.address,
                                    "urls": d.urls.iter().map(|u| u.to_string()).collect::<Vec<_>>(),
                                    "types": d.types,
                                })
                            })
                            .collect();
                        media_devices.push(json!({ "Onvif": onvif_devices }));
                    }
                    Err(e) => eprintln!("Onvif discover failed: {e}"),
                }

                // phillips hue hub discover (cloud N-UPnP via
                // discovery.meethue.com — not subnet-targetable)
                println!("Scanning for Philips Hue bridges (cloud)...");
                match mk_lib_hardware::mk_lib_hardware_phue::mk_hardware_phue_bridge_discover()
                    .await
                {
                    Ok(bridges) => {
                        for bridge in &bridges {
                            println!("PHue bridge discovered: {}", bridge);
                        }
                        media_devices.push(json!({ "PHue": bridges }));
                    }
                    Err(e) => eprintln!("PHue discover failed: {}", e),
                }

                // roku discover, two passes (same split as Chromecast):
                // 1. SSDP multicast — finds devices on the scanner's own L2
                //    segment;
                // 2. unicast ECP probe sweep of the requested CIDR — SSDP
                //    multicast doesn't cross routers, and the pod runs on the
                //    cluster subnet while the devices live on the LAN subnet,
                //    so this is the pass that actually finds them.
                println!("Scanning for Roku devices (SSDP)...");
                match mk_lib_hardware::mk_lib_hardware_roku::mk_lib_hardware_roku_discover().await {
                    Ok(rokus) => {
                        let rokus = rokus
                            .iter()
                            .map(|roku| roku.to_string())
                            .collect::<Vec<_>>();
                        for roku in &rokus {
                            println!("Roku discovered (multicast): {}", roku);
                        }
                        media_devices.push(json!({ "Roku": rokus }));
                    }
                    Err(e) => eprintln!("Roku discover failed: {}", e),
                }

                // Persist discovered Rokus into mm_hardware_device (like the
                // Chromecast/ONVIF saves above). The model number is the
                // capability key the playback path maps audio channels from.
                if is_valid_ipv4_cidr(subnet) {
                    println!("Scanning for Roku devices (unicast ECP sweep of {subnet})...");
                    // Mapped to a String so the non-Send Box<dyn Error> isn't
                    // held across the save awaits inside the arm.
                    let roku_sweep =
                        mk_lib_hardware::mk_lib_hardware_roku::mk_lib_hardware_roku_discover_unicast(subnet)
                            .await
                            .map_err(|e| e.to_string());
                    match roku_sweep {
                        Ok(devices) => {
                            for device in &devices {
                                println!(
                                    "Roku discovered (unicast): {} {} ({})",
                                    device.name, device.model_number, device.address
                                );
                                match mk_lib_database::mk_lib_database_hardware_device::
                                    mk_lib_database_hardware_device_roku_add(
                                        &db_pool_rw,
                                        device.name.clone(),
                                        device.model_number.clone(),
                                        device.address.clone(),
                                    )
                                    .await
                                {
                                    Ok(true) => println!(
                                        "Roku saved to mm_hardware_device: {} ({})",
                                        device.name, device.address
                                    ),
                                    Ok(false) => println!(
                                        "Roku already saved: {} ({})",
                                        device.name, device.address
                                    ),
                                    Err(e) => eprintln!("Roku save failed: {}", e),
                                }
                            }
                            let rokus: Vec<Value> = devices
                                .iter()
                                .map(|d| {
                                    json!({
                                        "name": d.name,
                                        "model": d.model_number,
                                        "model_name": d.model_name,
                                        "address": d.address,
                                    })
                                })
                                .collect();
                            media_devices.push(json!({ "RokuUnicast": rokus }));
                        }
                        Err(e) => eprintln!("Roku unicast sweep failed: {}", e),
                    }
                }

                // sonos discover (the Python "soco" scan is the same
                // platform); the library function logs the discovered IPs
                // internally and returns no results.
                println!("Scanning for Sonos devices...");
                mk_lib_hardware::mk_lib_hardware_sonos::mk_lib_hardware_sonos_discover().await;

                println!("Hardware scan done");
                println!(
                    "Hardware scan complete (subnet {}): {}",
                    subnet,
                    serde_json::to_string(&media_devices).unwrap_or_default()
                );

                let _result = mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_ack(
                    &rabbit_channel,
                    msg.deliver.map_or(0, |d| d.delivery_tag()),
                )
                .await;
            }
        }
    });
    let guard = Notify::new();
    guard.notified().await;
    Ok(())
}
