// mkircodes: import infrared remote control codes from the irdb master
// branch (https://github.com/probonopd/irdb) into mediakraken.mm_ir_codes.
//
// Trigger: any RabbitMQ message on the "mkircodes" queue (mkcron publishes
// there via an mm_cron_jobs route_key; the message payload is unused). Each
// message pulls the full master tarball in a single request — one download
// instead of the repo's ~3,200 individual CSV files — and replaces the table
// contents inside one transaction, so repeated triggers are idempotent and
// codes deleted upstream disappear on the next import.
//
// Each row also carries its rendered raw signal timings
// (mk_ir_code_raw_timings): the CSV notation is compact identifiers, the
// waveform comes from the protocol description — see the timings module.

mod timings;

use std::collections::BTreeSet;
use std::error::Error;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use serde_json::json;

/// Queue this consumer binds to; mkcron's mm_cron_jobs route_key points here.
const RABBITMQ_QUEUE: &str = "mkircodes";
/// The master branch as one tarball: a single request instead of fetching
/// every CSV file individually.
const IRDB_MASTER_TARBALL_URL: &str =
    "https://codeload.github.com/probonopd/irdb/tar.gz/refs/heads/master";
/// Only tar entries under this repo directory carry code data.
const IRDB_CODES_DIR: &str = "codes";
/// Bound parameters per code row (guid + eight data columns).
const CODE_ROW_PARAMETERS: usize = 9;
/// Code rows per multi-row insert statement (stays far below the 65535
/// parameter limit per query).
const INSERT_CHUNK_ROWS: usize = 1_000;
/// The tarball is small, but a stalled download must not hang the consumer.
const HTTP_TIMEOUT: Duration = Duration::from_secs(300);

/// One code row from the irdb CSVs. Ordered so a BTreeSet over these both
/// deduplicates (crowd-sourced files repeat rows) and keeps every import
/// deterministic.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct IrCode {
    manufacturer: String,
    devicetype: String,
    protocol: String,
    device: i32,
    subdevice: i32,
    function_name: String,
    function: i32,
    /// The rendered raw signal timings (comma-separated µs durations,
    /// mark/space alternating); `None` when the protocol has no bundled
    /// description. Derived from the fields above, so the dedup ordering
    /// is unchanged.
    raw_timings: Option<String>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    // Connect to DB and check version.
    let (sqlx_pool_rw, sqlx_pool_ro) =
        mk_lib_database::mk_lib_database::mk_lib_database_open_pool(4, 120)
            .await
            .map_err(|e| format!("failed to open database pool: {e}"))?;

    mk_lib_database::mk_lib_database_version::mk_lib_database_version_check(&sqlx_pool_ro, false)
        .await?;

    // Connect to RabbitMQ.
    let (_rabbit_connection, rabbit_channel) =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_connect(RABBITMQ_QUEUE).await?;

    let mut rabbit_consumer =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_consumer(RABBITMQ_QUEUE, &rabbit_channel)
            .await?;

    // Reusable SIGTERM receiver; Ctrl+C is re-registered each loop iteration via the select! below.
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;

    // GitHub asks for a user agent; the timeout covers the full tarball
    // download without stalling the consumer indefinitely.
    let http_client = reqwest::Client::builder()
        .user_agent("MediaKraken/mkircodes")
        .timeout(HTTP_TIMEOUT)
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))?;

    loop {
        tokio::select! {
            msg_opt = rabbit_consumer.recv() => {
                // Channel closed (no more messages) -> stop consuming.
                let Some(msg) = msg_opt else { break };
                let delivery_tag = msg.deliver.as_ref().map(|d| d.delivery_tag());

                // Any message triggers a full import; the payload is unused.
                match import_irdb_codes(&http_client, &sqlx_pool_rw).await {
                    Ok(row_count) => {
                        println!("Imported {row_count} irdb codes into mm_ir_codes.");
                        if let Err(push_err) = mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(json!({
                            "Type": "IrCodesImport",
                            "Module": std::module_path!(),
                            "Rows": row_count,
                        }))
                        .await
                        {
                            eprintln!("mkircodes: loki push failed ({push_err})");
                        }
                    }
                    Err(err) => {
                        eprintln!("irdb import failed: {err}");
                        if let Err(push_err) = mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(json!({
                            "Type": "IrCodesImportError",
                            "Module": std::module_path!(),
                            "Error": err,
                        }))
                        .await
                        {
                            eprintln!("mkircodes: loki push failed ({push_err})");
                        }
                    }
                }

                // Always acknowledge the message
                if let Some(tag) = delivery_tag
                    && let Err(err) =
                        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_ack(&rabbit_channel, tag).await
                {
                    eprintln!("Failed to acknowledge message: {err}");
                }
            }
            _ = tokio::signal::ctrl_c() => {
                eprintln!("received ctrl-c, shutting down");
                break;
            }
            _ = terminate.recv() => {
                eprintln!("received SIGTERM, shutting down");
                break;
            }
        }
    }

    Ok(())
}

/// Pull the irdb master tarball and replace mm_ir_codes with its contents.
/// Returns the number of rows written. Everything is collected and parsed in
/// memory first (~110k small rows) so the database work is a single truncate
/// plus bulk insert in one transaction: readers never see a half-imported
/// table, and a failed download or parse leaves the previous contents in
/// place.
async fn import_irdb_codes(
    http: &reqwest::Client,
    sqlx_pool_rw: &sqlx::PgPool,
) -> Result<usize, String> {
    let tarball = http
        .get(IRDB_MASTER_TARBALL_URL)
        .send()
        .await
        .map_err(|error| format!("tarball request failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("tarball request failed: {error}"))?
        .bytes()
        .await
        .map_err(|error| format!("tarball body read failed: {error}"))?;

    let mut codes = collect_codes(&tarball)?;

    // Render each row's raw signal before storing it: the irdb notation is
    // compact identifiers, the waveform comes from the protocol description
    // (see timings). Rows whose protocol has no bundled description keep a
    // NULL timings column.
    let mut timings = timings::Timings::new();
    let mut rendered = 0usize;
    for code in &mut codes {
        match timings.render(&code.protocol, code.device, code.subdevice, code.function) {
            Some(text) => {
                code.raw_timings = Some(text);
                rendered += 1;
            }
            None => code.raw_timings = None,
        }
    }
    eprintln!(
        "mkircodes: rendered raw timings for {rendered} of {} rows",
        codes.len()
    );

    let mut transaction = sqlx_pool_rw
        .begin()
        .await
        .map_err(|error| format!("transaction begin failed: {error}"))?;
    sqlx::query("truncate mm_ir_codes")
        .execute(&mut *transaction)
        .await
        .map_err(|error| format!("truncate failed: {error}"))?;

    for chunk in codes.chunks(INSERT_CHUNK_ROWS) {
        let mut sql = String::from(
            "insert into mm_ir_codes (
                mk_ir_code_guid,
                mk_ir_code_manufacturer,
                mk_ir_code_devicetype,
                mk_ir_code_protocol,
                mk_ir_code_device,
                mk_ir_code_subdevice,
                mk_ir_code_function_name,
                mk_ir_code_function,
                mk_ir_code_raw_timings
            ) values ",
        );
        for row_index in 0..chunk.len() {
            if row_index > 0 {
                sql.push_str(", ");
            }
            let parameters: Vec<String> = (1..=CODE_ROW_PARAMETERS)
                .map(|column| format!("${}", row_index * CODE_ROW_PARAMETERS + column))
                .collect();
            sql.push_str(&format!("({})", parameters.join(", ")));
        }

        // Every placeholder is one of the statically built $n tokens above,
        // so the constructed string is injection-safe.
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        for code in chunk {
            query = query
                .bind(uuid::Uuid::now_v7())
                .bind(&code.manufacturer)
                .bind(&code.devicetype)
                .bind(&code.protocol)
                .bind(code.device)
                .bind(code.subdevice)
                .bind(&code.function_name)
                .bind(code.function)
                .bind(code.raw_timings.as_deref());
        }
        query
            .execute(&mut *transaction)
            .await
            .map_err(|error| format!("insert failed: {error}"))?;
    }

    transaction
        .commit()
        .await
        .map_err(|error| format!("transaction commit failed: {error}"))?;

    Ok(codes.len())
}

/// Extract and parse every codes/ CSV entry from the tarball, deduplicated
/// by the full row key. Malformed rows and unreadable files are counted and
/// reported, never fatal: the repo is crowd-sourced and a couple of bad
/// entries must not fail the whole import.
fn collect_codes(tarball: &[u8]) -> Result<Vec<IrCode>, String> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball));
    let mut codes = BTreeSet::new();
    let mut malformed_rows = 0usize;
    let mut unreadable_files = 0usize;

    for entry in archive
        .entries()
        .map_err(|error| format!("tarball read failed: {error}"))?
    {
        let mut entry = entry.map_err(|error| format!("tarball entry failed: {error}"))?;
        let path = entry
            .path()
            .map_err(|error| format!("tarball entry path failed: {error}"))?;
        // Owned strings: the path borrows the entry, which read_to_string
        // then needs mutably.
        let Some((manufacturer, devicetype)) = codes_relative_path(&path) else {
            continue;
        };

        let mut contents = String::new();
        if let Err(error) = entry.read_to_string(&mut contents) {
            unreadable_files += 1;
            eprintln!("irdb file {manufacturer}/{devicetype} unreadable: {error}");
            continue;
        }

        codes.extend(parse_code_file(
            &manufacturer,
            &devicetype,
            &contents,
            &mut malformed_rows,
        ));
    }

    if malformed_rows > 0 {
        eprintln!("irdb import: {malformed_rows} malformed CSV rows skipped");
    }
    if unreadable_files > 0 {
        eprintln!("irdb import: {unreadable_files} unreadable CSV files skipped");
    }

    Ok(codes.into_iter().collect())
}

/// Map a tarball entry under codes/ to its (manufacturer, devicetype).
/// GitHub tarballs prefix every path with the archive root (irdb-master/),
/// and one devicetype nests an extra directory (Sharp/TV/...), so the
/// manufacturer is the first component after codes/ and the devicetype is
/// everything between it and the file name, joined with "/". Entries outside
/// codes/ and non-CSV files (the repo's index files) return None.
fn codes_relative_path(path: &Path) -> Option<(String, String)> {
    let text = path.to_str()?;
    let codes_prefix = format!("/{IRDB_CODES_DIR}/");
    let after_codes = text.split_once(&codes_prefix)?.1;

    let mut components = after_codes.split('/');
    let manufacturer = components.next()?;
    let file_name = components.next_back()?;
    if !file_name.ends_with(".csv") {
        return None;
    }
    let devicetype: Vec<&str> = components.collect();
    if devicetype.is_empty() {
        return None;
    }

    Some((manufacturer.to_string(), devicetype.join("/")))
}

/// Parse one irdb CSV file into code rows. The header line is optional (a
/// couple of files start straight with data) and its spelling varies (one
/// file says "function" where the others say "functionname", one separates
/// the first two columns with a tab), so it is detected by content and
/// skipped. Every other line must split into
/// functionname,protocol,device,subdevice,function with numeric
/// device/subdevice/function, or it is counted as malformed and skipped.
fn parse_code_file(
    manufacturer: &str,
    devicetype: &str,
    contents: &str,
    malformed_rows: &mut usize,
) -> Vec<IrCode> {
    let contents = contents.strip_prefix('\u{feff}').unwrap_or(contents);
    let mut codes = Vec::new();

    for (line_number, line) in contents.lines().enumerate() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        // Header detection: every known spelling contains both words, and no
        // data line does (checked against the whole master branch).
        if line_number == 0 && line.contains("function") && line.contains("protocol") {
            continue;
        }

        let fields = split_csv_line(line);
        if fields.len() != 5 {
            *malformed_rows += 1;
            continue;
        }
        let (Ok(device), Ok(subdevice), Ok(function)) = (
            fields[2].trim().parse::<i32>(),
            fields[3].trim().parse::<i32>(),
            fields[4].trim().parse::<i32>(),
        ) else {
            *malformed_rows += 1;
            continue;
        };

        codes.push(IrCode {
            manufacturer: manufacturer.to_string(),
            devicetype: devicetype.to_string(),
            protocol: fields[1].trim().to_string(),
            device,
            subdevice,
            function_name: fields[0].trim().to_string(),
            function,
            // Filled by the import's render pass before storing.
            raw_timings: None,
        });
    }

    codes
}

/// Split one CSV line into fields, honouring double-quoted fields (Denon
/// files quote function names that contain commas, e.g. "SP-A, FRONT"); a
/// doubled quote inside a quoted field is a literal quote character. A quote
/// only opens a quoted field at the start of a field, matching RFC 4180.
fn split_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '"' if in_quotes && chars.peek() == Some(&'"') => {
                // "" inside a quoted field: one literal quote.
                field.push('"');
                chars.next();
            }
            '"' if in_quotes => in_quotes = false,
            '"' if !in_quotes && field.is_empty() => in_quotes = true,
            ',' if !in_quotes => fields.push(std::mem::take(&mut field)),
            _ => field.push(ch),
        }
    }
    fields.push(field);
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_csv_line_handles_plain_and_quoted_fields() {
        assert_eq!(
            split_csv_line("KEY_POWER,NEC,32,159,0"),
            vec!["KEY_POWER", "NEC", "32", "159", "0"]
        );
        // Function names with commas are quoted (Denon files).
        assert_eq!(
            split_csv_line("\"SP-A, FRONT\",Denon,2,-1,238"),
            vec!["SP-A, FRONT", "Denon", "2", "-1", "238"]
        );
        // A doubled quote inside a quoted field is a literal quote; the
        // field only closes with a quote not followed by another quote.
        assert_eq!(
            split_csv_line("\"say \"\"hi\"\"\",X,1,2,3"),
            vec!["say \"hi\"", "X", "1", "2", "3"]
        );
    }

    #[test]
    fn codes_relative_path_maps_manufacturer_and_devicetype() {
        assert_eq!(
            codes_relative_path(Path::new("irdb-master/codes/Adcom/CD Player/26,-1.csv")),
            Some(("Adcom".to_string(), "CD Player".to_string()))
        );
        // A nested devicetype directory joins into the devicetype.
        assert_eq!(
            codes_relative_path(Path::new("irdb-master/codes/Sharp/TV/LC-20SH1E/1,-1.csv")),
            Some(("Sharp".to_string(), "TV/LC-20SH1E".to_string()))
        );
        // The repo's index files and anything outside codes/ are skipped.
        assert_eq!(
            codes_relative_path(Path::new("irdb-master/codes/index")),
            None
        );
        assert_eq!(
            codes_relative_path(Path::new("irdb-master/codes/index.sh")),
            None
        );
        assert_eq!(
            codes_relative_path(Path::new("irdb-master/README.md")),
            None
        );
    }

    #[test]
    fn parse_code_file_handles_header_variants_and_bad_rows() {
        let mut malformed = 0;

        // Standard header.
        let codes = parse_code_file(
            "2wire",
            "Unknown_2wire",
            "functionname,protocol,device,subdevice,function\nKEY_POWER,NEC,32,159,0\n",
            &mut malformed,
        );
        assert_eq!(codes.len(), 1);
        assert_eq!(codes[0].function_name, "KEY_POWER");
        assert_eq!(codes[0].protocol, "NEC");
        assert_eq!(codes[0].device, 32);
        assert_eq!(codes[0].subdevice, 159);
        assert_eq!(codes[0].function, 0);
        assert_eq!(malformed, 0);

        // Headerless file: the first line is data (Zephir/Strong files).
        let codes = parse_code_file("Zephir", "ZDEBT2", "YELLOW,NEC,0,191,0\n", &mut malformed);
        assert_eq!(codes.len(), 1);
        assert_eq!(codes[0].function_name, "YELLOW");
        assert_eq!(codes[0].function, 0);

        // Tab-separated header spelling is still detected and skipped.
        let codes = parse_code_file(
            "Monitor Mobile",
            "camera",
            "functionname\tprotocol,device,subdevice,function\nLeft Arrow,NEC1,134,107,4\n",
            &mut malformed,
        );
        assert_eq!(codes.len(), 1);
        assert_eq!(codes[0].function_name, "Left Arrow");

        // Quoted function name with a comma stays one field.
        let codes = parse_code_file(
            "Denon",
            "Receiver",
            "functionname,protocol,device,subdevice,function\n\"SP-A, FRONT\",Denon,2,-1,238\n",
            &mut malformed,
        );
        assert_eq!(codes.len(), 1);
        assert_eq!(codes[0].function_name, "SP-A, FRONT");

        // Wrong field count or non-numeric device/subdevice/function: skipped.
        let codes = parse_code_file(
            "Denon",
            "Receiver",
            "functionname,protocol,device,subdevice,function\nPAGE UP,Denon-K,4.1,945\nGOOD,Denon-K,4,1,7\n",
            &mut malformed,
        );
        assert_eq!(codes.len(), 1);
        assert_eq!(codes[0].function_name, "GOOD");
        assert_eq!(malformed, 1);
    }

    /// Live smoke test against the real master tarball: the full download,
    /// gunzip, untar and CSV parse pipeline must yield the repo's ~110k
    /// code rows with every file readable. Needs network; run with
    /// `cargo test -p mkircodes -- --ignored`.
    #[tokio::test]
    #[ignore = "hits the network"]
    async fn live_tarball_parses() {
        let http = reqwest::Client::builder()
            .user_agent("MediaKraken/mkircodes-test")
            .build()
            .unwrap();
        let tarball = http
            .get(IRDB_MASTER_TARBALL_URL)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let codes = collect_codes(&tarball).unwrap();
        assert!(
            codes.len() > 100_000,
            "expected the repo's ~110k rows, got {}",
            codes.len()
        );
        // Upstream carries a handful of rows with blank function names
        // (",Zenith,7,0,36"); they are still valid codes and are kept, so
        // only the path-derived and protocol fields are guaranteed here.
        assert!(codes.iter().all(|code| !code.manufacturer.is_empty()
            && !code.devicetype.is_empty()
            && !code.protocol.is_empty()));
    }
}
