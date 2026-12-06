use quickxml_to_serde::{Config, JsonArray, JsonType, NullValue, xml_string_to_json};
use serde_json::Value;
use serde_json::json;
use std::error::Error;
use std::fs::File;
use std::io::{BufReader, prelude::*};
use std::path::Path;
use std::{fs, io};
use tokio::sync::Notify;

const EMULATION_DIR: &str = "/mediakraken/emulation/";

/// MAME version used when the queue message does not carry one. The
/// progettosnaps catver/messinfo packs for 0.240 are gone (404) and 0.289 is
/// the current MAME release, so an unversioned message imports the version
/// whose data still downloads.
const DEFAULT_MAME_VERSION: &str = "289";

/// The MAME version from the queue message: a flat `Version` first, then the
/// nested `MAME.Version` shape, then `DEFAULT_MAME_VERSION`. Both string and
/// numeric JSON versions are accepted.
fn message_mame_version(json_message: &Value) -> String {
    let version_value = json_message.get("Version").or_else(|| {
        json_message
            .get("MAME")
            .and_then(|mame| mame.get("Version"))
    });
    match version_value {
        Some(Value::String(version)) if !version.is_empty() => version.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => DEFAULT_MAME_VERSION.to_string(),
    }
}

/// True when the file at `path` starts with the zip local-file-header magic
/// ("PK"). Empty and spanned zips share the "PK" prefix; HTML error pages do
/// not.
fn zip_is_valid(path: &str) -> bool {
    let mut magic = [0u8; 2];
    match File::open(path).and_then(|mut file| file.read(&mut magic)) {
        Ok(2) => &magic == b"PK",
        _ => false,
    }
}

/// Download a zip and verify it really is one: the download helper does not
/// check the HTTP status, so error pages (arcade-history.com answers 403 to
/// non-browser clients) would otherwise land on disk and be skipped as
/// "already downloaded" on every later run. A corrupt file is removed before
/// re-downloading so the next run retries.
async fn download_zip_verified(url: String, dest: &str) -> Result<(), Box<dyn Error>> {
    mk_lib_network::mk_lib_network::mk_download_file_from_url(url, dest).await?;
    if !zip_is_valid(dest) {
        let _ = fs::remove_file(dest);
        return Err(format!("downloaded file is not a zip archive: {dest}").into());
    }
    Ok(())
}

/// Remove a corrupt zip left behind by an earlier failed run, so the caller
/// re-downloads it instead of skipping the section forever.
fn drop_corrupt_zip(path: &str) {
    if Path::new(path).exists() && !zip_is_valid(path) {
        println!("Removing corrupt archive {path}");
        let _ = fs::remove_file(path);
    }
}

// extracts the single messinfo.dat from the 7z archive shipped in messinfo zips >= 0.281
fn extract_7z_dat(src: &Path, dest_dir: &str) -> Result<(), Box<dyn Error>> {
    sevenz_rust::decompress_file_with_extract_fn(src, dest_dir, |entry, reader, dest| {
        if entry.name() != "messinfo.dat" || entry.is_directory() {
            return Ok(false);
        }
        let mut out = File::create(dest)?;
        std::io::copy(reader, &mut out)?;
        Ok(true)
    })?;
    Ok(())
}

/// Section 1: the MAME "lx" release zip carries the full machine list as
/// mame0XXX.xml; every <machine> becomes a game under the nil system.
async fn section_mame_machines(
    version: &str,
    sqlx_pool_rw: &sqlx::PgPool,
) -> Result<(), Box<dyn Error>> {
    let zip_name = format!("{EMULATION_DIR}mame0{version}lx.zip");
    let xml_name = format!("{EMULATION_DIR}mame0{version}.xml");
    drop_corrupt_zip(&zip_name);
    if !Path::new(&zip_name).exists() {
        println!("mkmetadatamame: downloading {zip_name}");
        download_zip_verified(
            format!(
                "https://github.com/mamedev/mame/releases/download/mame0{version}/mame0{version}lx.zip"
            ),
            &zip_name,
        )
        .await?;
        mk_lib_compression::mk_lib_compression::mk_decompress_zip(&zip_name, false, EMULATION_DIR)
            .await?;
    }
    if !Path::new(&xml_name).exists() {
        return Err(format!("unzip produced no {xml_name}").into());
    }
    let file = File::open(&xml_name)?;
    let reader = BufReader::new(file);
    let mut xml_data: String = "".to_owned();
    let conf = Config::new_with_custom_values(true, "", "text", NullValue::Ignore)
        .add_json_type_override("/machine/name", JsonArray::Infer(JsonType::AlwaysString))
        .add_json_type_override("/year", JsonArray::Infer(JsonType::AlwaysString))
        .add_json_type_override("/manufacturer", JsonArray::Infer(JsonType::AlwaysString));
    for line in reader.lines() {
        let xml_line = &line.unwrap_or_default().trim().to_string();
        if xml_line.is_empty() {
            continue;
        }
        if xml_line.starts_with("<machine") {
            xml_data = xml_line.to_string();
        } else if xml_line.starts_with("</machine") {
            xml_data.push_str(xml_line);
            // one malformed machine must not abort the whole import
            let json_data = match xml_string_to_json(xml_data.to_string(), &conf) {
                Ok(j) => j,
                Err(e) => {
                    println!("Skipping unparseable machine entry: {e}");
                    continue;
                }
            };
            mk_lib_database::database_metadata::mk_lib_database_metadata_game::mk_lib_database_metadata_game_upsert(
                    sqlx_pool_rw,
                    uuid::Uuid::nil(),
                    json_data["machine"]["name"].to_string(),
                    json_data["machine"]["description"].to_string(),
                    json_data,
                )
                .await?;
        } else {
            xml_data.push_str(xml_line);
        }
    }
    Ok(())
}

/// Section 2: arcade-history.com history data (game descriptions and system
/// bindings). The site answers 403 to non-browser clients, so this section
/// usually fails cleanly here; the failure is logged and the remaining
/// sections still run.
async fn section_history(version: &str, sqlx_pool_rw: &sqlx::PgPool) -> Result<(), Box<dyn Error>> {
    let zip_name = format!("{EMULATION_DIR}history{version}.zip");
    drop_corrupt_zip(&zip_name);
    if !Path::new(&zip_name).exists() {
        println!("mkmetadatamame: downloading {zip_name}");
        download_zip_verified(
            format!("https://www.arcade-history.com/dats/history{}.zip", version),
            &zip_name,
        )
        .await?;
        mk_lib_compression::mk_lib_compression::mk_decompress_zip(&zip_name, false, EMULATION_DIR)
            .await?;
    }

    // zips >= 0.280 contain history/history.xml, older ones have history.xml at the root
    let file = match File::open(format!("{EMULATION_DIR}history.xml")) {
        Ok(f) => f,
        Err(_) => File::open(format!("{EMULATION_DIR}history/history.xml"))?,
    };
    let reader = BufReader::new(file);
    let mut xml_data: String = "".to_owned();
    let conf = Config::new_with_custom_values(true, "", "text", NullValue::Ignore)
        .add_json_type_override(
            "/entry/software/item/name",
            JsonArray::Infer(JsonType::AlwaysString),
        );
    for line in reader.lines() {
        let xml_line = &line.unwrap_or_default().trim().to_string();
        if xml_line.is_empty() {
            continue;
        }
        if xml_line.starts_with("<entry") {
            xml_data = xml_line.to_string();
        } else if xml_line.starts_with("</entry") {
            xml_data.push_str(xml_line);
            let json_data = match xml_string_to_json(xml_data.to_string(), &conf) {
                Ok(j) => j,
                Err(e) => {
                    println!("Skipping unparseable history entry: {e}");
                    continue;
                }
            };
            let entry = &json_data["entry"];
            // a single <item>/<system> parses to an object, multiple to an array
            let first_item: Option<&Value> = if !entry["software"].is_null() {
                match &entry["software"]["item"] {
                    Value::Array(items) => items.first(),
                    Value::Object(_) => Some(&entry["software"]["item"]),
                    _ => None,
                }
            } else {
                None
            };
            let (system_name, game_name) = if let Some(item) = first_item {
                // system names in the DB are stored unquoted
                (
                    item["list"].as_str().unwrap_or_default().to_string(),
                    item["name"].to_string(),
                )
            } else {
                // <systems> entries are machine names, stored as games under a nil system
                let first_sys: Option<&Value> = match &entry["systems"]["system"] {
                    Value::Array(systems) => systems.first(),
                    Value::Object(_) => Some(&entry["systems"]["system"]),
                    _ => None,
                };
                match first_sys {
                    Some(sys) => (String::new(), sys["name"].to_string()),
                    None => continue,
                }
            };
            let game_system_uuid = if system_name.is_empty() {
                uuid::Uuid::nil()
            } else {
                match mk_lib_database::database_metadata::mk_lib_database_metadata_game_system::mk_lib_database_metadata_game_system_guid_by_short_name(sqlx_pool_rw, &system_name).await {
                    Ok(u) => u,
                    Err(sqlx::Error::RowNotFound) => mk_lib_database::database_metadata::mk_lib_database_metadata_game_system::mk_lib_database_metadata_game_system_upsert(sqlx_pool_rw, system_name, String::new(), json!({})).await?,
                    Err(e) => return Err(e.into()),
                }
            };
            mk_lib_database::database_metadata::mk_lib_database_metadata_game::mk_lib_database_metadata_game_upsert(
                    sqlx_pool_rw,
                    game_system_uuid,
                    game_name,
                    json_data["entry"]["text"].to_string(),
                    json_data,
                )
                .await?;
        } else {
            xml_data.push_str(xml_line);
        }
    }
    Ok(())
}

/// Section 3: progettosnaps catver.ini (game categories). The parsing of the
/// [Category] section is still a TODO; the download/unzip wiring is in place.
async fn section_catver(version: &str) -> Result<(), Box<dyn Error>> {
    let zip_name = format!("{EMULATION_DIR}pS_CatVer_{version}.zip");
    drop_corrupt_zip(&zip_name);
    if !Path::new(&zip_name).exists() {
        println!("mkmetadatamame: downloading {zip_name}");
        download_zip_verified(
            format!(
                "https://www.progettosnaps.net/download/?tipo=catver&file=pS_CatVer_{version}.zip"
            ),
            &zip_name,
        )
        .await?;
        mk_lib_compression::mk_lib_compression::mk_decompress_zip(&zip_name, false, EMULATION_DIR)
            .await?;
    }
    let file = File::open(format!("{EMULATION_DIR}catver.ini"))?;
    let reader = BufReader::new(file);
    let mut category_found = false;
    for line in reader.lines() {
        let xml_line = &line.unwrap_or_default().trim().to_string();
        if xml_line.is_empty() {
            continue;
        }
        if xml_line.len() > 1 && category_found {
            // TODO
        }
        if xml_line.starts_with("[Category]") {
            category_found = true;
        }
    }
    Ok(())
}

/// Section 4: progettosnaps messinfo (the emulated hardware "systems"). Zips
/// >= 0.281 ship the dat as messinfo.7z instead of messinfo.dat.
async fn section_messinfo(
    version: &str,
    sqlx_pool_rw: &sqlx::PgPool,
) -> Result<(), Box<dyn Error>> {
    let zip_name = format!("{EMULATION_DIR}pS_messinfo_{version}.zip");
    drop_corrupt_zip(&zip_name);
    if !Path::new(&zip_name).exists() {
        println!("mkmetadatamame: downloading {zip_name}");
        download_zip_verified(
            format!(
                "https://www.progettosnaps.net/download/?tipo=messinfo&file=pS_messinfo_{version}.zip"
            ),
            &zip_name,
        )
        .await?;
        mk_lib_compression::mk_lib_compression::mk_decompress_zip(&zip_name, false, EMULATION_DIR)
            .await?;
        // messinfo zips >= 0.281 ship the dat as messinfo.7z instead of messinfo.dat
        if !Path::new(format!("{EMULATION_DIR}messinfo.dat").as_str()).exists()
            && Path::new(format!("{EMULATION_DIR}messinfo.7z").as_str()).exists()
        {
            extract_7z_dat(
                Path::new(&format!("{EMULATION_DIR}messinfo.7z")),
                EMULATION_DIR,
            )?;
        }
    }
    let dat_path = format!("{EMULATION_DIR}messinfo.dat");
    if !Path::new(&dat_path).exists() {
        return Err(format!("unzip produced no {dat_path}").into());
    }
    let file = File::open(&dat_path)?;
    let mut reader = BufReader::new(file);
    let mut dat_line = String::new();
    let mut in_drv_block = false;
    let mut skip_next_line = false;
    let mut long_name_next = false;
    let mut desc_next = false;
    let mut wip_in_progress = false;
    let mut romset_in_progress = false;
    let mut sys_short_name = String::new();
    let mut sys_longname = String::new();
    let mut sys_manufacturer = String::new();
    let mut sys_year = String::new();
    let mut sys_desc = String::new();
    let mut sys_emulation = String::new();
    let mut sys_color = String::new();
    let mut sys_sound = String::new();
    let mut sys_graphics = String::new();
    let mut sys_save_state = false;
    let mut sys_wip = String::new();
    let mut sys_romset = String::new();

    loop {
        dat_line.clear();
        match reader.read_line(&mut dat_line) {
            Ok(0) => break,
            Ok(_) => {
                // normalize CRLF -> LF
                dat_line = dat_line
                    .trim_end_matches('\n')
                    .trim_end_matches('\r')
                    .to_string();
                if skip_next_line {
                    skip_next_line = false;
                } else {
                    if dat_line.contains("DRIVERS INFO") {
                        break;
                    }
                    dat_line = dat_line.replace("    ", "");
                    if dat_line.starts_with("#")
                        || dat_line.len() < 4
                        || dat_line.starts_with("$mame")
                    {
                        if dat_line.starts_with("$mame") {
                            skip_next_line = true;
                            long_name_next = true;
                        }
                    } else if dat_line.starts_with("$info") {
                        in_drv_block = false;
                        sys_short_name = dat_line
                            .split('=')
                            .nth(1)
                            .map(|s| s.trim().to_string())
                            .unwrap_or_default();
                    } else if dat_line.starts_with("Emulation:") {
                        sys_emulation = dat_line
                            .split_whitespace()
                            .nth(1)
                            .map(|s| s.trim().to_string())
                            .unwrap_or_default();
                    } else if dat_line.starts_with("Color:") {
                        sys_color = dat_line
                            .split_whitespace()
                            .nth(1)
                            .map(|s| s.trim().to_string())
                            .unwrap_or_default();
                    } else if dat_line.starts_with("Sound:") {
                        sys_sound = dat_line
                            .split_whitespace()
                            .nth(1)
                            .map(|s| s.trim().to_string())
                            .unwrap_or_default();
                    } else if dat_line.starts_with("Graphics:") {
                        sys_graphics = dat_line
                            .split_whitespace()
                            .nth(1)
                            .map(|s| s.trim().to_string())
                            .unwrap_or_default();
                    } else if dat_line.starts_with("Save State:") {
                        sys_save_state =
                            dat_line.split_whitespace().next_back() == Some("Supported");
                    } else if dat_line.starts_with("WIP:") {
                        wip_in_progress = true;
                    } else if dat_line.starts_with("Romset:") {
                        wip_in_progress = false;
                        romset_in_progress = true;
                    } else {
                        if dat_line.starts_with("$drv") {
                            in_drv_block = true;
                        }
                        if wip_in_progress && dat_line.find("Romset:") != Some(0) {
                            sys_wip.push_str(dat_line.trim_end_matches('\n'));
                            sys_wip.push_str("<BR>");
                        }
                        if romset_in_progress && dat_line.find("$end") != Some(0) {
                            sys_romset.push_str(dat_line.trim_end_matches('\n'));
                            sys_romset.push_str("<BR>");
                        }
                        if desc_next {
                            sys_desc = dat_line.clone();
                            desc_next = false;
                        }
                        if long_name_next {
                            let mut split_items = dat_line.split(",");
                            if let Some(first) = split_items.next() {
                                sys_longname = first.to_string();
                                if let Some(second) = split_items.next() {
                                    sys_manufacturer = second.to_string();
                                    if let Some(third) = split_items.next() {
                                        sys_year = third.to_string();
                                    }
                                }
                            }
                            long_name_next = false;
                            desc_next = true;
                        }
                        if dat_line.starts_with("$end") {
                            romset_in_progress = false;
                            if sys_desc.trim_end_matches('\n') == "..." {
                                sys_desc.clear();
                            } else {
                                sys_desc = sys_desc.trim_end_matches('\n').to_string();
                            }
                            sys_emulation = sys_emulation.trim_end_matches('\n').to_string();
                            sys_color = sys_color.trim_end_matches('\n').to_string();
                            sys_sound = sys_sound.trim_end_matches('\n').to_string();
                            sys_graphics = sys_graphics.trim_end_matches('\n').to_string();
                            // driver ($drv) blocks describe the cpp driver, not an emulated system
                            if !in_drv_block {
                                let _result = mk_lib_database::database_metadata::mk_lib_database_metadata_game_system::mk_lib_database_metadata_game_system_upsert(sqlx_pool_rw,
                                        sys_short_name.trim_end_matches('\n').to_string(),
                                        sys_longname.clone(),
                                        json!({
                                        "Desc": sys_desc,
                                        "Year": sys_year.trim_end_matches('\n'),
                                        "Manufacturer": sys_manufacturer,
                                        "Emulation": sys_emulation,
                                        "Color": sys_color,
                                        "Sound": sys_sound,
                                        "Graphics": sys_graphics,
                                        "Save State": sys_save_state})
                                    ).await?;
                            }
                            in_drv_block = false;
                        }
                        sys_wip.clear();
                        sys_romset.clear();
                    }
                }
            }
            Err(_) => break,
        }
    }
    Ok(())
}

/// Section 5: the MAME source release hash directory; every <software> entry
/// of every softwarelist XML becomes a game under its softwarelist system.
async fn section_mame_hash_games(
    version: &str,
    sqlx_pool_rw: &sqlx::PgPool,
) -> Result<(), Box<dyn Error>> {
    let zip_name = format!("{EMULATION_DIR}mame0{version}.zip");
    let mame_hash_path = format!("{EMULATION_DIR}mame-mame0{version}/hash");
    drop_corrupt_zip(&zip_name);
    if !Path::new(&zip_name).exists() {
        println!("mkmetadatamame: downloading {zip_name}");
        download_zip_verified(
            format!("https://github.com/mamedev/mame/archive/refs/tags/mame0{version}.zip"),
            &zip_name,
        )
        .await?;
        mk_lib_compression::mk_lib_compression::mk_decompress_zip(&zip_name, false, EMULATION_DIR)
            .await?;
    }
    if !Path::new(&mame_hash_path).exists() {
        return Err(format!("unzip produced no {mame_hash_path}").into());
    }
    let entries = match fs::read_dir(&mame_hash_path) {
        Ok(rd) => rd
            .map(|res| res.map(|e| e.path()))
            .collect::<Result<Vec<_>, io::Error>>()?,
        Err(e) => {
            println!(
                "Could not read MAME hash directory {}: {}",
                mame_hash_path, e
            );
            return Ok(());
        }
    };
    for hash_file_path in entries {
        let ext = Path::new(&hash_file_path)
            .extension()
            .unwrap_or(std::ffi::OsStr::new("no_extension"));
        if ext == "xml" {
            let file = File::open(&hash_file_path)?;
            let reader = BufReader::new(file);
            let mut xml_data: String = "".to_owned();
            let conf = Config::new_with_custom_values(true, "", "text", NullValue::Ignore)
                .add_json_type_override("/software/name", JsonArray::Infer(JsonType::AlwaysString))
                .add_json_type_override("/software/year", JsonArray::Infer(JsonType::AlwaysString))
                .add_json_type_override(
                    "/software/publisher",
                    JsonArray::Infer(JsonType::AlwaysString),
                );
            let mut game_system_uuid = uuid::Uuid::nil();
            for line in reader.lines() {
                let xml_line = &line.unwrap_or_default().trim().to_string();
                if xml_line.is_empty() {
                    continue;
                }
                if xml_line.starts_with("<softwarelist") {
                    // <softwarelist name="x" description="y"> — quote-split
                    // gives the short name at [1] and the description at [3].
                    // A line missing either attribute has no usable system,
                    // so its games fall back to the nil system instead of
                    // panicking on a missing index.
                    let system_string_split: Vec<&str> = xml_line.split('"').collect();
                    match (system_string_split.get(1), system_string_split.get(3)) {
                        (Some(&short_name), Some(&long_name)) => {
                            game_system_uuid = match mk_lib_database::database_metadata::mk_lib_database_metadata_game_system::mk_lib_database_metadata_game_system_guid_by_short_name(sqlx_pool_rw, short_name).await {
                                Ok(guid) => guid,
                                Err(sqlx::Error::RowNotFound) => mk_lib_database::database_metadata::mk_lib_database_metadata_game_system::mk_lib_database_metadata_game_system_upsert(sqlx_pool_rw, short_name.to_string(), long_name.to_string(), json!({})).await?,
                                Err(e) => return Err(e.into()),
                            };
                        }
                        _ => {
                            println!(
                                "Skipping softwarelist binding in {}, malformed line: {xml_line}",
                                hash_file_path.display()
                            );
                            game_system_uuid = uuid::Uuid::nil();
                        }
                    }
                } else if xml_line.starts_with("<software") {
                    xml_data = xml_line.to_string();
                } else if xml_line.starts_with("</software") {
                    xml_data.push_str(xml_line);
                    match xml_string_to_json(xml_data.to_string(), &conf) {
                        Ok(json_data) => {
                            mk_lib_database::database_metadata::mk_lib_database_metadata_game::mk_lib_database_metadata_game_upsert(
                                sqlx_pool_rw,
                                game_system_uuid,
                                json_data["software"]["name"].to_string(),
                                json_data["software"]["description"].to_string(),
                                json_data,
                            )
                            .await?;
                        }
                        Err(e) => {
                            println!(
                                "Skipping unparseable software entry in {}: {}",
                                hash_file_path.display(),
                                e
                            );
                        }
                    }
                } else {
                    xml_data.push_str(xml_line);
                }
            }
        }
    }
    Ok(())
}

async fn process_rabbit_message(
    msg: serde_json::Value,
    _rabbit_channel: &amqprs::channel::Channel,
    sqlx_pool_rw: &sqlx::PgPool,
) -> Result<(), Box<dyn Error>> {
    let json_message: Value = serde_json::from_value(msg)?;
    let version = message_mame_version(&json_message);
    println!("mkmetadatamame: importing MAME {version}");

    // Each section is isolated: one failing download or parse is logged and
    // the remaining sections still run, so a 403 from one host cannot stop
    // the other imports.
    if let Err(error) = section_mame_machines(&version, sqlx_pool_rw).await {
        eprintln!("mkmetadatamame: MAME machine list failed: {error}");
    }
    if let Err(error) = section_history(&version, sqlx_pool_rw).await {
        eprintln!("mkmetadatamame: arcade-history import failed: {error}");
    }
    if let Err(error) = section_catver(&version).await {
        eprintln!("mkmetadatamame: catver import failed: {error}");
    }
    if let Err(error) = section_messinfo(&version, sqlx_pool_rw).await {
        eprintln!("mkmetadatamame: messinfo import failed: {error}");
    }
    if let Err(error) = section_mame_hash_games(&version, sqlx_pool_rw).await {
        eprintln!("mkmetadatamame: MAME hash import failed: {error}");
    }

    println!("mkmetadatamame: ACK");
    Ok(())
}

// https://www.progettosnaps.net/download/?tipo=dat_mame&file=/dats/MAME/packs/MAME_Dats_236.7z

// technically arcade games are "systems"....
// they just don"t have @isdevice = "yes" like mess hardware does

// However, mame games are still being put as "games" and not systems
// to ease search and other filters by game/system

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    // open the database
    // connect to db and do a version check
    let (sqlx_pool_rw, sqlx_pool_ro) =
        mk_lib_database::mk_lib_database::mk_lib_database_open_pool(4, 120)
            .await
            .map_err(|e| format!("failed to open database pool: {e}"))?;
    mk_lib_database::mk_lib_database_version::mk_lib_database_version_check(&sqlx_pool_ro, false)
        .await?;

    let (_rabbit_connection, rabbit_channel) =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_connect("mkmetadatamame").await?;

    let mut rabbit_consumer =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_consumer("mkmetadatamame", &rabbit_channel)
            .await?;

    let spawn_pool_rw = sqlx_pool_rw.clone();
    tokio::spawn(async move {
        while let Some(msg) = rabbit_consumer.recv().await {
            if let Some(payload) = msg.content {
                let parsed: Value = serde_json::from_slice(&payload).unwrap_or_default();
                if let Err(e) =
                    process_rabbit_message(parsed, &rabbit_channel, &spawn_pool_rw).await
                {
                    eprintln!("Processing failed: {}", e);
                }
                let _result = mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_ack(
                    &rabbit_channel,
                    msg.deliver.map(|d| d.delivery_tag()).unwrap_or(0),
                )
                .await;
            }
        }
    });

    let guard = Notify::new();
    guard.notified().await;
    Ok(())
}
