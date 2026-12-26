mod cast;
mod chapter_images;
mod hls;
mod roku_bif;

use hls::HlsManager;
use mk_lib_common::mk_lib_common_ffmpeg;
use serde_json::Value;
use std::error::Error;
use std::path::Path;
use std::time::Duration;
use tokio::process::Command;
use tokio::signal;
use tokio::sync::mpsc;
use tokio::time::{interval, timeout};

/// How often exited ffmpeg children are reaped and stale segment
/// directories are swept.
const HLS_REAP_INTERVAL: Duration = Duration::from_secs(30);

const COMMAND_TIMEOUT: Duration = Duration::from_secs(60 * 60);

fn json_value_to_string(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(ToString::to_string)
        .or_else(|| value.as_i64().map(|inner| inner.to_string()))
        .or_else(|| value.as_u64().map(|inner| inner.to_string()))
        .or_else(|| value.as_f64().map(|inner| inner.to_string()))
        .or_else(|| value.as_bool().map(|inner| inner.to_string()))
}

fn cast_stream_argument(json_message: &Value) -> Option<(&'static str, String)> {
    let data = &json_message["Data"];
    let stream_target = data
        .as_object()
        .and_then(|data_object| {
            data_object
                .get("URL")
                .or_else(|| data_object.get("Url"))
                .or_else(|| data_object.get("url"))
                .or_else(|| data_object.get("Media Path"))
                .or_else(|| data_object.get("Path"))
        })
        .and_then(json_value_to_string)
        .or_else(|| json_value_to_string(data))
        .or_else(|| json_value_to_string(&json_message["Media Path"]));

    stream_target.map(|target| {
        if target.starts_with("http://") || target.starts_with("https://") {
            ("-playurl", target)
        } else {
            ("-playfile", target)
        }
    })
}

/// The `(guid, selection)` an HLS cast playlist URL names, when it is one:
/// `/user/playback/hls/<guid>/<selection>/master.m3u8`. Casts always use
/// the default track selection (the cast UI has no track pickers), so any
/// other selection label — a hand-edited URL — gets no watcher.
fn cast_session_target(playlist_url: &str) -> Option<(uuid::Uuid, hls::TrackSelection)> {
    let (_, after) = playlist_url.split_once("/user/playback/hls/")?;
    let mut segments = after.split('/');
    let guid = uuid::Uuid::parse_str(segments.next()?).ok()?;
    if segments.next()? != "default" {
        return None;
    }
    Some((
        guid,
        hls::TrackSelection {
            audio: None,
            subtitle: None,
        },
    ))
}

fn json_string_from_keys<'a>(json_message: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| json_message.get(*key))
        .and_then(Value::as_str)
}

fn ebook_conversion_targets(json_message: &Value) -> Option<(String, String)> {
    let data = &json_message["Data"];
    let source_path = json_string_from_keys(
        data,
        &[
            "Input",
            "Input Path",
            "Source",
            "Source Path",
            "Path",
            "Media Path",
        ],
    )
    .or_else(|| json_string_from_keys(json_message, &["Input", "Input Path", "Media Path"]))?;

    let output_path = json_string_from_keys(data, &["Output", "Output Path"]).map(String::from);
    if let Some(explicit_path) = output_path {
        return Some((source_path.to_string(), explicit_path));
    }

    let output_format = json_string_from_keys(data, &["Format", "Output Format", "To", "Target"])
        .or_else(|| json_string_from_keys(json_message, &["Format", "Output Format", "To"]))?
        .trim()
        .trim_start_matches('.')
        .to_lowercase();

    if output_format.is_empty() {
        return None;
    }

    let source = Path::new(source_path);
    let source_parent = source.parent().unwrap_or_else(|| Path::new(""));
    let source_stem = source.file_stem()?.to_str()?;
    let output_file_name = format!("{source_stem}.{output_format}");
    let output_target = source_parent.join(output_file_name);

    Some((
        source_path.to_string(),
        output_target.to_string_lossy().to_string(),
    ))
}

async fn run_conversion(binary: &str, args: &[&str]) -> Result<(), String> {
    let output = match timeout(COMMAND_TIMEOUT, Command::new(binary).args(args).output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => return Err(format!("{binary} unavailable ({error})")),
        Err(_) => return Err(format!("{binary} timed out after {COMMAND_TIMEOUT:?}")),
    };

    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(format!(
        "{binary} failed with status {}: {}",
        output.status,
        stderr.trim()
    ))
}

async fn convert_ebook(json_message: &Value) {
    let Some((input_path, output_path)) = ebook_conversion_targets(json_message) else {
        eprintln!("mktranscode: ebook conversion skipped, missing input/output parameters");
        return;
    };

    match run_conversion("ebook-convert", &[&input_path, &output_path]).await {
        Ok(()) => return,
        Err(reason) => {
            eprintln!("mktranscode: {reason}, falling back to pandoc");
        }
    }

    if let Err(reason) = run_conversion("pandoc", &[&input_path, "-o", &output_path]).await {
        eprintln!("mktranscode: pandoc ebook conversion failed: {reason}");
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if signal::ctrl_c().await.is_err() {
            eprintln!("Failed to install Ctrl+C handler");
        }
    };

    let terminate = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut s) => s.recv().await,
            Err(e) => {
                eprintln!("Failed to install SIGTERM handler: {}", e);
                None
            }
        };
    };

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let (sqlx_pool_rw, sqlx_pool_ro) =
        mk_lib_database::mk_lib_database::mk_lib_database_open_pool(4, 120)
            .await
            .map_err(|e| format!("failed to open database pool: {e}"))?;
    mk_lib_database::mk_lib_database_version::mk_lib_database_version_check(&sqlx_pool_ro, false)
        .await?;

    let _option_json =
        mk_lib_database::mk_lib_database_option_status::mk_lib_database_option_read(&sqlx_pool_ro)
            .await?;

    let (_rabbit_connection, rabbit_channel) =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_connect("mktranscode").await?;

    let mut rabbit_consumer =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_consumer("mktranscode", &rabbit_channel).await?;

    let mut hls_manager = HlsManager::new();
    let mut hls_reaper = interval(HLS_REAP_INTERVAL);
    hls_reaper.tick().await; // first tick completes immediately; skip it

    // Cast-end notifications: a watcher task reports the moment a cast
    // device's media receiver goes idle, so the HLS session the cast
    // loaded can be released. The web app only ever sends Cast Play — a
    // stop from the device's own UI is invisible to it — and an un-stopped
    // cast keeps its session (and its segments on the working volume)
    // until the age sweep reclaims them.
    let (cast_idle_tx, mut cast_idle_rx) = mpsc::channel::<(uuid::Uuid, hls::TrackSelection)>(8);
    // One sender kept alive for the loop's lifetime so `recv()` never
    // resolves to `None`, which would spin this select branch.
    let _cast_idle_keepalive = cast_idle_tx.clone();

    loop {
        tokio::select! {
            _ = shutdown_signal() => {
                eprintln!("mktranscode: shutdown signal received");
                hls_manager.shutdown();
                return Ok(());
            }
            _ = hls_reaper.tick() => {
                hls_manager.reap().await;
            }
            idle = cast_idle_rx.recv() => {
                let Some((media_uuid, tracks)) = idle else {
                    continue;
                };
                if hls_manager.stop(&media_uuid, tracks).await {
                    eprintln!(
                        "mktranscode: hls session stopped for {media_uuid} {} (cast ended)",
                        hls::selection_label(tracks)
                    );
                }
            }
            msg = rabbit_consumer.recv() => {
                let Some(msg) = msg else {
                    eprintln!("mktranscode: rabbit consumer closed");
                    return Ok(());
                };

                let Some(payload) = msg.content else {
                    if let Some(deliver) = msg.deliver {
                        let _ = mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_ack(
                            &rabbit_channel,
                            deliver.delivery_tag(),
                        )
                        .await;
                    }
                    continue;
                };

                let json_message: Value = match serde_json::from_slice(&payload) {
                    Ok(value) => value,
                    Err(error) => {
                        eprintln!("mktranscode: malformed payload ({error})");
                        if let Some(deliver) = msg.deliver {
                            let _ = mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_ack(
                                &rabbit_channel,
                                deliver.delivery_tag(),
                            )
                            .await;
                        }
                        continue;
                    }
                };

                if json_message["Type"] == "Roku" {
                    if json_message["Subtype"] == "Thumbnail" {
                        // Replaces the legacy
                        // common_hardware_roku_bif.com_roku_create_bif call.
                        // Roku expects an SD/HD pair per title, so both
                        // qualities are generated. Archives are held in
                        // memory only for now — the storage location is not
                        // decided yet (see TODO.md).
                        let media_path = json_message["Media Path"].as_str().unwrap_or_default();
                        if media_path.is_empty() {
                            eprintln!("mktranscode: roku bif skipped, missing 'Media Path'");
                        } else {
                            for mode in [roku_bif::BifMode::Sd, roku_bif::BifMode::Hd] {
                                match roku_bif::generate(media_path, mode).await {
                                    Ok(bif) => eprintln!(
                                        "mktranscode: roku {} bif generated in memory for '{}': \
                                         {} frames from {:.0}s source, {} bytes (not saved)",
                                        mode.label(),
                                        media_path,
                                        bif.image_count,
                                        bif.source_duration_secs,
                                        bif.bytes.len()
                                    ),
                                    Err(reason) => eprintln!(
                                        "mktranscode: roku {} bif generation failed for '{media_path}' ({reason})",
                                        mode.label()
                                    ),
                                }
                            }
                        }
                    }
                } else if json_message["Type"] == "HDHomeRun" {
                } else if json_message["Type"] == "FFMPEG" {
                    if json_message["Subtype"] == "Probe" {
                        let media_path =
                            json_message["Media Path"].as_str().unwrap_or_default();
                        if media_path.is_empty() {
                            eprintln!("mktranscode: ffprobe skipped, missing 'Media Path'");
                        } else {
                            let media_uuid_str =
                                json_message["Media UUID"].as_str().unwrap_or_default();
                            match uuid::Uuid::parse_str(media_uuid_str) {
                                Ok(tmp_uuid) => {
                                    match mk_lib_common_ffmpeg::mk_common_ffmpeg_get_info(media_path).await {
                                        Ok(ffprobe_data) => {
                                            if let Err(error) = mk_lib_database::database_media::mk_lib_database_media::mk_lib_database_media_ffmpeg_update_by_uuid(
                                                &sqlx_pool_rw,
                                                tmp_uuid,
                                                ffprobe_data,
                                            )
                                            .await
                                            {
                                                eprintln!(
                                                    "mktranscode: ffprobe db update failed for {tmp_uuid} ({error})"
                                                );
                                            }
                                        }
                                        Err(error) => {
                                            eprintln!(
                                                "mktranscode: ffprobe failed for '{media_path}' ({error})"
                                            );
                                        }
                                    }
                                }
                                Err(error) => {
                                    eprintln!(
                                        "mktranscode: ffprobe skipped, invalid Media UUID '{media_uuid_str}' ({error})"
                                    );
                                }
                            }
                        }
                    } else if json_message["Subtype"] == "Cast" {
                        let device_name = json_message["Device"].as_str().unwrap_or_default();
                        if json_message["Command"] == "Chapter Back"
                            || json_message["Command"] == "Chapter Forward"
                            || json_message["Command"] == "Fast Forward"
                            || json_message["Command"] == "Rewind"
                        {
                            // unimplemented cast commands
                        } else if json_message["Command"] == "Play" {
                            // HLS cast: the web app publishes the HlsStart
                            // message (starting/reusing the session) followed
                            // by this Cast message carrying the token-signed
                            // master-playlist URL, so Play is a plain load
                            // against the device's default media receiver.
                            // File-path targets predate the HLS flow.
                            if let Some((command_flag, stream_target)) =
                                cast_stream_argument(&json_message)
                            {
                                if command_flag == "-playurl" {
                                    match cast::load_media_url(device_name, &stream_target).await {
                                        Ok(()) => {
                                            println!(
                                                "mktranscode: cast load sent to {device_name}: {stream_target}"
                                            );
                                            // Release the HLS session when the cast
                                            // ends on the device itself (see the
                                            // cast_idle channel above).
                                            if let Some((media_uuid, tracks)) =
                                                cast_session_target(&stream_target)
                                            {
                                                let device_name = device_name.to_string();
                                                let cast_idle_tx = cast_idle_tx.clone();
                                                eprintln!(
                                                    "mktranscode: watching cast on {device_name} \
                                                     for session end ({media_uuid})"
                                                );
                                                tokio::spawn(async move {
                                                    if cast::watch_until_idle(&device_name).await {
                                                        eprintln!(
                                                            "mktranscode: cast to {device_name} ended; \
                                                             releasing hls session for {media_uuid}"
                                                        );
                                                        let _ = cast_idle_tx
                                                            .send((media_uuid, tracks))
                                                            .await;
                                                    }
                                                });
                                            }
                                        }
                                        Err(error) => eprintln!(
                                            "mktranscode: cast load failed for {device_name} ({error})"
                                        ),
                                    }
                                } else {
                                    eprintln!(
                                        "mktranscode: cast file targets are no longer supported \
                                         (HLS cast only): {stream_target}"
                                    );
                                }
                            }
                        } else if json_message["Command"] == "Stop" {
                            match cast::stop_media(device_name).await {
                                Ok(()) => {
                                    println!("mktranscode: cast stop sent to {device_name}")
                                }
                                Err(error) => eprintln!(
                                    "mktranscode: cast stop failed for {device_name} ({error})"
                                ),
                            }
                        } else if matches!(
                            json_message["Command"].as_str(),
                            Some("Mute")
                                | Some("Pause")
                                | Some("Volume Down")
                                | Some("Volume Set")
                                | Some("Volume Up")
                        ) {
                            // Transport controls were stream2chromecast.py
                            // features; the cast UI does not send them and
                            // the device's own controls cover them.
                            eprintln!(
                                "mktranscode: cast command '{}' not implemented (HLS cast)",
                                json_message["Command"].as_str().unwrap_or_default()
                            );
                        }
                    } else if json_message["Subtype"] == "ChapterImage" {
                        // Generate one still per chapter. Storage is
                        // deliberately not implemented yet: images are held
                        // in memory only until a placement is chosen (TODO.md).
                        // The legacy plan (in git history) was to save a PNG
                        // per chapter — either at the metadata image path or
                        // in a "chapters" directory beside the media — and
                        // record the title-to-file map in the media JSON's
                        // "ChapterImages" field. Not all media has chapters
                        // (e.g. LD rips), so an empty/missing list is a normal
                        // skip, not an error.
                        let media_path = json_message["Media Path"].as_str().unwrap_or_default();
                        if media_path.is_empty() {
                            eprintln!("mktranscode: chapter images skipped, missing 'Media Path'");
                        } else {
                            let chapters = chapter_images::parse_chapters(&json_message["Data"]);
                            if chapters.is_empty() {
                                eprintln!(
                                    "mktranscode: chapter images skipped for '{media_path}', no chapters in 'Data'"
                                );
                            } else {
                                match chapter_images::generate(media_path, &chapters).await {
                                    Ok(images) => {
                                        let total_bytes: usize =
                                            images.iter().map(|image| image.png.len()).sum();
                                        for image in &images {
                                            eprintln!(
                                                "mktranscode: chapter '{}' @ {:.3}s -> {} PNG bytes (in memory, not saved)",
                                                image.title,
                                                image.start_time_secs,
                                                image.png.len()
                                            );
                                        }
                                        eprintln!(
                                            "mktranscode: generated {} of {} chapter images in memory for '{}' ({} bytes total, not saved)",
                                            images.len(),
                                            chapters.len(),
                                            media_path,
                                            total_bytes
                                        );
                                    }
                                    Err(reason) => eprintln!(
                                        "mktranscode: chapter image generation failed for '{media_path}' ({reason})"
                                    ),
                                }
                            }
                        }
                    } else if json_message["Subtype"] == "EbookConvert" {
                        convert_ebook(&json_message).await;
                    } else if json_message["Subtype"] == "HlsStart" {
                        let media_uuid_str =
                            json_message["Media UUID"].as_str().unwrap_or_default();
                        let media_path =
                            json_message["Media Path"].as_str().unwrap_or_default();
                        match uuid::Uuid::parse_str(media_uuid_str) {
                            Ok(media_uuid) => {
                                if media_path.is_empty()
                                    || !hls::is_supported_media_path(media_path)
                                {
                                    eprintln!(
                                        "mktranscode: hls start rejected for {media_uuid}, \
                                         missing or invalid 'Media Path' ('{media_path}')"
                                    );
                                } else {
                                    // Source dimensions from the scanner's ffprobe
                                    // pass; absent for unprobed media, in which
                                    // case the session falls back to probing.
                                    let source_dimensions = json_message
                                        .get("Source Width")
                                        .and_then(Value::as_u64)
                                        .zip(
                                            json_message
                                                .get("Source Height")
                                                .and_then(Value::as_u64),
                                        )
                                        .and_then(|(width, height)| {
                                            let Ok(width) = u32::try_from(width) else {
                                                return None;
                                            };
                                            let Ok(height) = u32::try_from(height) else {
                                                return None;
                                            };
                                            if width > 0 && height > 0 {
                                                Some((width, height))
                                            } else {
                                                None
                                            }
                                        });
                                    // Stream-class indices validated by the
                                    // publisher against the scanner's
                                    // ffprobe document; absent or malformed
                                    // values keep the ffmpeg defaults
                                    // (best audio, no subtitles).
                                    let tracks = hls::TrackSelection {
                                        audio: hls::track_index_from_message(
                                            &json_message,
                                            "Audio Track",
                                        ),
                                        subtitle: hls::track_index_from_message(
                                            &json_message,
                                            "Subtitle Track",
                                        ),
                                    };
                                    // Codec name of the selected subtitle
                                    // stream (additive key, absent on older
                                    // web app builds); a bitmap selection
                                    // is burned into the video by the
                                    // session instead of being mapped as a
                                    // WebVTT stream (which would fail the
                                    // whole transcode).
                                    let sub_codec =
                                        json_message.get("Subtitle Codec").and_then(Value::as_str);
                                    // Client-declared audio capability
                                    // (additive keys, absent on the browser
                                    // and older web app builds): the codec
                                    // and channel count the starting player
                                    // can decode. Absent keeps the transcode
                                    // defaults (stereo AAC).
                                    let audio = hls::AudioCapability {
                                        codec: json_message
                                            .get("Audio Codec")
                                            .and_then(Value::as_str),
                                        channels: json_message
                                            .get("Audio Channels")
                                            .and_then(Value::as_u64)
                                            .and_then(|channels| u32::try_from(channels).ok()),
                                    };
                                    match hls_manager
                                        .start(
                                            media_uuid,
                                            media_path,
                                            source_dimensions,
                                            tracks,
                                            sub_codec,
                                            audio,
                                        )
                                        .await
                                    {
                                        Ok(master_path) => eprintln!(
                                            "mktranscode: hls session ready for {media_uuid} \
                                             input {media_path} -> {master_path}"
                                        ),
                                        Err(error) => eprintln!(
                                            "mktranscode: hls start failed for {media_uuid} \
                                             input {media_path} ({error})"
                                        ),
                                    }
                                }
                            }
                            Err(error) => eprintln!(
                                "mktranscode: hls start skipped, invalid Media UUID '{media_uuid_str}' ({error})"
                            ),
                        }
                    } else if json_message["Subtype"] == "HlsStop" {
                        let media_uuid_str =
                            json_message["Media UUID"].as_str().unwrap_or_default();
                        match uuid::Uuid::parse_str(media_uuid_str) {
                            Ok(media_uuid) => {
                                // The selection the stopping player was using
                                // (additive keys, absent on older web apps,
                                // in which case the default selection is
                                // stopped).
                                let tracks = hls::TrackSelection {
                                    audio: hls::track_index_from_message(
                                        &json_message,
                                        "Audio Track",
                                    ),
                                    subtitle: hls::track_index_from_message(
                                        &json_message,
                                        "Subtitle Track",
                                    ),
                                };
                                if hls_manager.stop(&media_uuid, tracks).await {
                                    eprintln!(
                                        "mktranscode: hls session stopped for {media_uuid} {}",
                                        hls::selection_label(tracks)
                                    );
                                }
                            }
                            Err(_) => eprintln!(
                                "mktranscode: hls stop skipped, invalid Media UUID '{media_uuid_str}'"
                            ),
                        }
                    }
                    // } else if json_message["Subtype"] == "Sync" {
                    //     ffmpeg_params = [
                    //         "ffmpeg",
                    //         "-i",
                    //         db_connection.db_media_path_by_uuid(
                    //             json_message["mm_sync_options_json"]["Media GUID"],
                    //         )[0],
                    //     ];
                    //     if json_message["mm_sync_options_json"]["Options"]["Size"] != "Clone" {
                    //         ffmpeg_params.extend((
                    //             "-fs",
                    //             json_message["mm_sync_options_json"]["Options"]["Size"],
                    //         ));
                    //     }
                    //     if json_message["mm_sync_options_json"]["Options"]["VCodec"] != "Copy" {
                    //         ffmpeg_params.extend((
                    //             "-vcodec",
                    //             json_message["mm_sync_options_json"]["Options"]["VCodec"],
                    //         ));
                    //     }
                    //     if json_message["mm_sync_options_json"]["Options"]["AudioChannels"]
                    //         != "Copy"
                    //     {
                    //         ffmpeg_params.extend((
                    //             "-ac",
                    //             json_message["mm_sync_options_json"]["Options"]
                    //                 ["AudioChannels"],
                    //         ));
                    //     }
                    //     if json_message["mm_sync_options_json"]["Options"]["ACodec"] != "Copy" {
                    //         ffmpeg_params.extend((
                    //             "-acodec",
                    //             json_message["mm_sync_options_json"]["Options"]["ACodec"],
                    //         ));
                    //     }
                    //     if json_message["mm_sync_options_json"]["Options"]["ASRate"]
                    //         != "Default"
                    //     {
                    //         ffmpeg_params.extend((
                    //             "-ar",
                    //             json_message["mm_sync_options_json"]["Options"]["ASRate"],
                    //         ));
                    //     }
                    //     ffmpeg_params.append(
                    //         json_message["mm_sync_path_to"]
                    //             + "."
                    //             + json_message["mm_sync_options_json"]["Options"]["VContainer"],
                    //     );

                    //     let ffmpeg_pid = subprocess.Popen(shlex.split(ffmpeg_params));
                    //     // output after it gets started
                    //     //  Duration: 01:31:10.10, start: 0.000000, bitrate: 4647 kb/s
                    //     // frame= 1091 fps= 78 q=-1.0 Lsize=    3199kB time=00:00:36.48
                    //     // bitrate= 718.4kbits/s dup=197 drop=0 speed= 2.6x
                    //     let mut media_duration = None;
                    //     loop {
                    //         line = ffmpeg_pid.stdout.readline();
                    //         if line != "" {
                    //             if line.find("Duration:") != -1 {
                    //                 media_duration = timedelta(float(
                    //                     line.split(": ", 1)[1].split(",", 1)[0],
                    //                 ));
                    //             } else if line[0..5] == "frame" {
                    //                 time_string = timedelta(float(
                    //                     line.split("=", 5)[5].split(" ", 1)[0],
                    //                 ));
                    //                 time_percent = time_string.total_seconds()
                    //                     / media_duration.total_seconds();
                    //                 db_connection.db_sync_progress_update(
                    //                     row_data["mm_sync_guid"],
                    //                     time_percent,
                    //                 );
                    //                 db_connection.db_commit();
                    //             }
                    //         } else {
                    //             break;
                    //         }
                    //     }
                    //     ffmpeg_pid.wait();
                    //     // deal with converted file
                    //     if json_message["mm_sync_options_json"]["Type"] == "Local File System" {
                    //         // just go along merry way as ffmpeg shoulda output to mm_sync_path_to
                    //     } else if json_message["mm_sync_options_json"]["Type"]
                    //         == "Remote Client"
                    //     {
                    //         XFER_THREAD = common_xfer.FileSenderThread(
                    //             json_message["mm_sync_options_json"]["TargetIP"],
                    //             json_message["mm_sync_options_json"]["TargetPort"],
                    //             json_message["mm_sync_path_to"]
                    //                 + "."
                    //                 + json_message["mm_sync_options_json"]["Options"]
                    //                     ["VContainer"],
                    //             json_message["mm_sync_path_to"],
                    //         );
                    //     } else {
                    //         // cloud item
                    //         CLOUD_HANDLE = common_cloud.CommonCloud(option_config_json);
                    //         CLOUD_HANDLE.com_cloud_file_store(
                    //             json_message["mm_sync_options_json"]["Type"],
                    //             json_message["mm_sync_path_to"],
                    //             json_message["mm_sync_path_to"]
                    //                 + "."
                    //                 + json_message["mm_sync_options_json"]["Options"]
                    //                     ["VContainer"]
                    //                     .split("/", 1)[1],
                    //             false,
                    //         );
                    //     }
                    //     db_connection.db_sync_delete(json_message[0]); // guid of sync record
                    // }
                }

                if let Some(deliver) = msg.deliver
                    && let Err(error) = mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_ack(
                        &rabbit_channel,
                        deliver.delivery_tag(),
                    )
                    .await
                    {
                        eprintln!("mktranscode: rabbit ack failed ({error})");
                    }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_value_to_string_handles_scalars() {
        assert_eq!(json_value_to_string(&json!("hi")).as_deref(), Some("hi"));
        assert_eq!(json_value_to_string(&json!(42)).as_deref(), Some("42"));
        assert_eq!(json_value_to_string(&json!(-7)).as_deref(), Some("-7"));
        assert_eq!(json_value_to_string(&json!(1.5)).as_deref(), Some("1.5"));
        assert_eq!(json_value_to_string(&json!(true)).as_deref(), Some("true"));
        assert!(json_value_to_string(&json!(null)).is_none());
        assert!(json_value_to_string(&json!({"a": 1})).is_none());
    }

    #[test]
    fn cast_stream_argument_detects_url_vs_file() {
        let message = json!({"Data": {"URL": "https://example.com/stream.m3u8"}});
        assert_eq!(
            cast_stream_argument(&message),
            Some(("-playurl", "https://example.com/stream.m3u8".to_string()))
        );

        let message = json!({"Data": {"Path": "/media/movie.mkv"}});
        assert_eq!(
            cast_stream_argument(&message),
            Some(("-playfile", "/media/movie.mkv".to_string()))
        );
    }

    #[test]
    fn cast_stream_argument_falls_back_to_scalar_data() {
        let message = json!({"Data": "http://example.com/a.mp4"});
        assert_eq!(
            cast_stream_argument(&message),
            Some(("-playurl", "http://example.com/a.mp4".to_string()))
        );

        let message = json!({"Data": null, "Media Path": "/tv/show.mkv"});
        assert_eq!(
            cast_stream_argument(&message),
            Some(("-playfile", "/tv/show.mkv".to_string()))
        );
    }

    #[test]
    fn cast_stream_argument_missing_returns_none() {
        let message = json!({"Data": {}});
        assert!(cast_stream_argument(&message).is_none());
    }

    #[test]
    fn ebook_conversion_targets_uses_explicit_output() {
        let message = json!({
            "Data": {"Input": "/books/a.epub", "Output": "/books/a.mobi"}
        });
        assert_eq!(
            ebook_conversion_targets(&message),
            Some(("/books/a.epub".to_string(), "/books/a.mobi".to_string()))
        );
    }

    #[test]
    fn ebook_conversion_targets_derives_output_from_format() {
        let message = json!({
            "Data": {"Source Path": "/books/a.epub", "Format": ".MOBI"}
        });
        let (input, output) =
            ebook_conversion_targets(&message).expect("expected conversion targets for .MOBI");
        assert_eq!(input, "/books/a.epub");
        assert_eq!(output, "/books/a.mobi");
    }

    #[test]
    fn ebook_conversion_targets_requires_input() {
        let message = json!({"Data": {"Format": "mobi"}});
        assert!(ebook_conversion_targets(&message).is_none());
    }

    #[test]
    fn ebook_conversion_targets_requires_output_info() {
        let message = json!({"Data": {"Input": "/books/a.epub"}});
        assert!(ebook_conversion_targets(&message).is_none());
    }

    #[test]
    fn cast_session_target_parses_default_selection() {
        let url = "http://192.168.50.201/user/playback/hls/\
                   01a28c4b-38fa-708b-b76f-45e5f669d6bb/default/master.m3u8?token=abc";
        let (guid, tracks) = cast_session_target(url).expect("default selection parses");
        assert_eq!(guid.to_string(), "01a28c4b-38fa-708b-b76f-45e5f669d6bb");
        assert_eq!(tracks, hls::TrackSelection::default());
    }

    #[test]
    fn cast_session_target_rejects_other_selections_and_shapes() {
        // A non-default selection label gets no watcher (casts always use
        // the default selection).
        let other = "http://x/user/playback/hls/\
                     01a28c4b-38fa-708b-b76f-45e5f669d6bb/a0/master.m3u8";
        assert!(cast_session_target(other).is_none());
        // Legacy file-path targets and unrelated URLs carry no session.
        assert!(cast_session_target("smb://share/movie.mkv").is_none());
        assert!(cast_session_target("http://x/watch?v=1").is_none());
        // A malformed guid is not a session.
        assert!(
            cast_session_target("http://x/user/playback/hls/notaguid/default/master.m3u8")
                .is_none()
        );
    }
}
