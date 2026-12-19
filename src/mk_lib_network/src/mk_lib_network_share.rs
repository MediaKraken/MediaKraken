// https://docs.rs/ipnet/latest/ipnet/#

//use ipnet::Ipv4Subnets;
use mk_lib_file::mk_lib_file;
use quickxml_to_serde::{Config, xml_string_to_json};
use std::fs::File;
use std::io::{BufReader, prelude::*};
use std::process::Stdio;

// SMB shares are enumerated with `smbclient -L //host -N -g`. The client
// offers NT1 plus the SMB2/3 dialects, so both SMB1-only and SMB2/3-only
// hosts are enumerated (the server picks the highest common dialect).
// nmap's smb-enum-shares script was used previously, but it only negotiates
// SMBv1, so it returns nothing against modern Samba/Windows hosts with SMB1
// disabled (nmap/nmap#3021). As before, guest (-N) permissions list only
// publicly available shares - private shares will be left out as they are not
// accessible with guest permissions.

// nmap -sS -sV -p 111,2049 --script nfs-showmount 192.168.1.122 -oX scan.xml 1>/dev/null 2>/dev/null

/*]
0 - smb1
1 - smb2
2 - smb3
5 - nfs
6 - nfs3
7 - nfs4
8 - nfs4.1
9 - nfs4.2
 */

#[derive(Debug)]
pub struct NMAPShareList {
    pub mm_share_type: i16,
    pub mm_share_ip: std::net::IpAddr,
    pub mm_share_path: serde_json::Value,
    pub mm_share_comment: serde_json::Value,
}

pub async fn mk_network_share_scan_port_rustscan(
    subnet_prefix: String,
) -> Result<Vec<NMAPShareList>, Box<dyn std::error::Error>> {
    // rustscan -n -a 192.168.1.0/24 -p 445,2049 -g
    let output = std::process::Command::new("rustscan")
        .arg("-n")
        .arg("-a")
        .arg(format!("{}.0/24", subnet_prefix))
        .arg("-p")
        .arg("445,2049")
        .arg("-g")
        .stdout(Stdio::piped())
        .output()
        .map_err(|e| format!("rustscan failed: {e}"))?;
    let stdout = String::from_utf8(output.stdout)
        .map_err(|e| format!("invalid utf8 in rustscan output: {e}"))?;
    let mut vec_share = Vec::new();
    for line in stdout.split("\n") {
        let text_line = &line.trim().to_string();
        let ip_addr = text_line
            .split(" ")
            .next()
            .ok_or("no ip addr found")?
            .to_string();
        if text_line.contains("445") {
            // smb share
            vec_share.extend(mk_network_share_smb_detail(ip_addr.parse()?).await?);
        }
        if text_line.contains("2049") {
            // nfs share
            vec_share.extend(mk_network_share_nfs_detail(ip_addr.parse()?).await?);
        }
    }
    Ok(vec_share)
}

pub async fn mk_network_share_scan_port(
    subnet_prefix: String,
) -> Result<Vec<NMAPShareList>, Box<dyn std::error::Error>> {
    // find all open smb, nfs ports, -n to not do dns lookup
    // nmap -p 445,2049 -n --open 192.168.1.*
    std::process::Command::new("nmap")
        .arg("-p")
        .arg("445,2049")
        .arg("-n")
        .arg(format!("{}.*", subnet_prefix))
        .arg("-oN")
        .arg("port.txt")
        .output()
        .map_err(|e| format!("nmap failed: {e}"))?;
    let mut vec_share = Vec::new();
    let file = File::open("port.txt").map_err(|e| format!("failed to open port.txt: {e}"))?;
    let reader = BufReader::new(file);
    let mut ip_addr = String::new();
    for line in reader.lines() {
        let text_line = &line?.trim().to_string();
        if text_line.starts_with("Nmap scan report for") {
            ip_addr = text_line
                .split(" ")
                .last()
                .ok_or("no ip addr found")?
                .to_string();
        } else if text_line.starts_with("445/tcp") {
            // smb share
            vec_share.extend(mk_network_share_smb_detail(ip_addr.parse()?).await?);
        } else if text_line.starts_with("2049/tcp") {
            // nfs share
            vec_share.extend(mk_network_share_nfs_detail(ip_addr.parse()?).await?);
        }
    }
    Ok(vec_share)
}

pub async fn mk_network_share_smb_detail(
    ip_addr: std::net::IpAddr,
) -> Result<Vec<NMAPShareList>, Box<dyn std::error::Error>> {
    let mut vec_share = Vec::new();
    // `-g` prints one pipe-delimited `type|name|comment` line per share and
    // suppresses the human-readable header. Unlike the old nmap
    // smb-enum-shares approach, this negotiates SMB2/3, so it also works
    // against servers with SMB1 disabled.
    let smb_output = std::process::Command::new("smbclient")
        .arg("-L")
        .arg(format!("//{ip_addr}"))
        .arg("-N")
        .arg("-g")
        // Offer the SMB1 dialect as well so SMB1-only hosts are enumerated
        // too; SMB2/3-only servers still negotiate their highest common
        // dialect. Without this, the default client minimum (SMB2) would
        // skip SMB1-only hosts entirely.
        .arg("--option=client min protocol=NT1")
        .output()
        .map_err(|e| format!("smbclient share enumeration failed: {e}"))?;
    for line in String::from_utf8_lossy(&smb_output.stdout).lines() {
        // Skip anything without a full `type|name|comment` row, such as the
        // trailing "SMB1 disabled -- no workgroup available" note. A comment
        // containing '|' stays intact in the third field.
        let mut fields = line.splitn(3, '|');
        let (Some(share_type), Some(share_name), Some(share_comment)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        // SMB1-capable hosts also print `workgroup|server|comment` rows from
        // the workgroup listing; real share rows carry one of the fixed type
        // labels (empty for unusual share types), so filter on those to keep
        // the workgroup rows out.
        if !matches!(share_type, "" | "Disk" | "Printer" | "Device" | "IPC") {
            continue;
        }
        // Keep the previous behavior of skipping administrative/hidden
        // shares (ADMIN$, C$, IPC$).
        if share_name.contains('$') {
            continue;
        }
        let share_data = NMAPShareList {
            mm_share_type: 1, // smb2
            mm_share_ip: ip_addr,
            mm_share_path: serde_json::Value::String(share_name.to_string()),
            mm_share_comment: serde_json::Value::String(share_comment.to_string()),
        };
        vec_share.push(share_data);
    }
    Ok(vec_share)
}

pub async fn mk_network_share_nfs_detail(
    ip_addr: std::net::IpAddr,
) -> Result<Vec<NMAPShareList>, Box<dyn std::error::Error>> {
    let conf = Config::new_with_defaults();
    let mut vec_share = Vec::new();
    std::process::Command::new("nmap")
        .arg("-sS")
        .arg("-sV")
        .arg("-p")
        .arg("111,2049")
        .arg("--script")
        .arg("nfs-showmount")
        .arg(format!("{:?}", ip_addr))
        .arg("-oX")
        .arg("scan.xml")
        .output()
        .map_err(|e| format!("nmap nfs scan failed: {e}"))?;
    let file_data = mk_lib_file::mk_read_file_data("scan.xml").await?;
    if !file_data.contains("(0 hosts up)") && file_data.contains("table key=") {
        let nmap_json = xml_string_to_json(file_data.to_string(), &conf)?;
        for val in nmap_json["nmaprun"]["host"]
            .as_object()
            .ok_or("no nmaprun host object")?
        {
            let (key, v) = val;
            if key == "table" {
                let shares = v.as_array().ok_or("no array in nfs table")?;
                for share_entry in shares.iter() {
                    if share_entry["elem"].as_array().map(|a| a.len()).unwrap_or(0) >= 2 {
                        let share_data = NMAPShareList {
                            mm_share_type: 8, // nfs4.1
                            mm_share_ip: format!("{:?}", ip_addr).parse()?,
                            mm_share_path: share_entry["@key"].clone(),
                            mm_share_comment: share_entry["elem"][1]["#text"].clone(),
                        };
                        vec_share.push(share_data);
                    }
                }
            }
        }
    }
    Ok(vec_share)
}
