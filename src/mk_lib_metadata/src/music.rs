use mk_lib_common::mk_lib_common_enum_media_type::DLMediaType;
use mk_lib_database::database_media::mk_lib_database_media::mk_lib_database_media_path_probe_by_guid;
use mk_lib_database::database_metadata::mk_lib_database_metadata_download_queue::DBDownloadQueueByProviderList;
use mk_lib_database::database_metadata::mk_lib_database_metadata_music::{
    mk_lib_database_metadata_album_add, mk_lib_database_metadata_album_by_provider_uuid,
    mk_lib_database_metadata_music_by_provider_uuid, mk_lib_database_metadata_song_add,
};
use mk_lib_database::database_metadata::mk_lib_database_metadata_musicbrainz::{
    mk_lib_database_metadata_musicbrainz_album_match,
    mk_lib_database_metadata_musicbrainz_track_match,
};
use serde_json::{Value, json};
use std::error::Error;

use crate::base::metadata_debug_log;
use crate::metadata_provider::musicbrainz as provider_musicbrainz;
use crate::metadata_provider::pitchfork as provider_pitchfork;
use crate::metadata_provider::shoutcast as provider_shoutcast;

/// Provider key under which the MusicBrainz match id is stored inside
/// `mm_metadata_media_music_id` / `mm_metadata_album_id` — the key shape the
/// pre-existing by-provider lookups expect.
const MBRAINZ_PROVIDER_KEY: &str = "Mbrainz";

/// The ID3 tags needed to match a music file, extracted from the scanner's
/// ffprobe document. ffmpeg preserves the container's tag casing (ID3v2 is
/// usually upper case, Vorbis comments mixed), so keys are lowercased on
/// extraction and looked up case-insensitively.
struct MusicFileTags {
    artist: String,
    album: Option<String>,
    title: Option<String>,
    length_ms: Option<i32>,
}

/// Pull the match tags out of the scanner's ffprobe document. Returns None
/// when the document carries no artist tag (the only required one).
fn parse_music_tags(ffprobe: &Value) -> Option<MusicFileTags> {
    let tags = ffprobe.pointer("/format/tags").and_then(Value::as_object)?;
    let mut lowered = std::collections::HashMap::new();
    for (key, value) in tags {
        let text = match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        lowered.insert(key.to_lowercase(), text);
    }
    let artist = lowered.get("artist")?.trim().to_string();
    if artist.is_empty() {
        return None;
    }
    let tag = |key: &str| {
        lowered
            .get(key)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    // format.duration is seconds as a string ("103.533333"); some
    // containers only carry it on the stream.
    let length_ms = ffprobe
        .pointer("/format/duration")
        .and_then(Value::as_str)
        .or_else(|| {
            ffprobe
                .pointer("/streams/0/duration")
                .and_then(Value::as_str)
        })
        .and_then(|duration| duration.parse::<f64>().ok())
        .and_then(|seconds| i32::try_from((seconds * 1000.0).round() as i64).ok());
    Some(MusicFileTags {
        artist,
        album: tag("album"),
        title: tag("title"),
        length_ms,
    })
}

/// Match a scanned music file against the imported MusicBrainz schema — the
/// `musicbrainz` schema the mkmusicbrainz service fills from the fullexport,
/// queried over SQL with no API involved.
///
/// The match id is the integer surrogate key from that schema
/// (`recording.id` for songs, `release.id` for albums; the replicate schema
/// keeps PKs as integers and carries the MBID uuid in `gid`), stored in
/// `mm_download_provider_id`-shaped integer columns and inside the provider
/// id json alongside the MBID. On a match the local metadata record is
/// created — or the existing one returned, so re-scans stay idempotent —
/// and the caller links the media row and removes the queue row. Returns
/// nil when nothing matches.
pub async fn metadata_music_lookup(
    sqlx_pool: &sqlx::PgPool,
    download_data: &DBDownloadQueueByProviderList,
) -> Result<uuid::Uuid, Box<dyn Error>> {
    // The scanner stores the file's ffprobe document on the media row and
    // mm_download_new_uuid is that row's guid.
    let ffprobe =
        mk_lib_database_media_path_probe_by_guid(sqlx_pool, download_data.mm_download_new_uuid)
            .await?
            .and_then(|(_path, ffprobe)| ffprobe);
    let Some(ffprobe) = ffprobe else {
        metadata_debug_log(json!({
            "Type": "MusicLookupNoProbe",
            "Module": std::module_path!(),
            "DL Guid": download_data.mm_download_guid,
            "MediaGuid": download_data.mm_download_new_uuid,
        }))
        .await;
        return Ok(uuid::Uuid::nil());
    };
    let Some(tags) = parse_music_tags(&ffprobe) else {
        metadata_debug_log(json!({
            "Type": "MusicLookupNoTags",
            "Module": std::module_path!(),
            "DL Guid": download_data.mm_download_guid,
            "MediaGuid": download_data.mm_download_new_uuid,
        }))
        .await;
        return Ok(uuid::Uuid::nil());
    };

    let metadata_uuid = match download_data.mm_download_que_type {
        DLMediaType::MUSIC_ALBUM => music_album_lookup(sqlx_pool, &tags).await?,
        _ => music_song_lookup(sqlx_pool, &tags).await?,
    };
    metadata_debug_log(json!({
        "Type": "MusicLookup",
        "Module": std::module_path!(),
        "DL Guid": download_data.mm_download_guid,
        "QueType": download_data.mm_download_que_type,
        "Artist": tags.artist,
        "Album": tags.album,
        "Title": tags.title,
        "MetadataUuid": metadata_uuid,
    }))
    .await;
    Ok(metadata_uuid)
}

/// Song (recording) match: artist + title tags against the schema, then
/// create or reuse the `mm_metadata_music` record for the matched recording.
async fn music_song_lookup(
    sqlx_pool: &sqlx::PgPool,
    tags: &MusicFileTags,
) -> Result<uuid::Uuid, Box<dyn Error>> {
    let Some(title) = tags.title.as_deref() else {
        return Ok(uuid::Uuid::nil());
    };
    let matches = mk_lib_database_metadata_musicbrainz_track_match(
        sqlx_pool,
        &tags.artist,
        title,
        tags.album.as_deref(),
        tags.length_ms,
    )
    .await?;
    let Some(best) = matches.first() else {
        return Ok(uuid::Uuid::nil());
    };

    // Idempotent: a record for this recording already exists (re-scan or
    // re-poll), so link the media row to it instead of inserting a second.
    let provider_id = best.mb_recording_id.to_string();
    if let Some(guid) = mk_lib_database_metadata_music_by_provider_uuid(
        sqlx_pool,
        MBRAINZ_PROVIDER_KEY,
        &provider_id,
    )
    .await?
    {
        return Ok(guid);
    }

    // The integer recording id is the provider id (matching the integer
    // mm_download_provider_id column); the MBID uuid rides along inside
    // the json value.
    let provider_json = json!({
        MBRAINZ_PROVIDER_KEY: {
            provider_id: {
                "gid": best.mb_recording_gid.to_string(),
                "name": best.mb_recording_name,
                "length_ms": best.mb_recording_length_ms,
            }
        }
    });
    let meta_json = json!({
        "source": "musicbrainz",
        "recording": {
            "id": best.mb_recording_id,
            "mbid": best.mb_recording_gid.to_string(),
            "name": best.mb_recording_name,
            "length_ms": best.mb_recording_length_ms,
        },
        "release": {
            "id": best.mb_release_id,
            "mbid": best.mb_release_gid.to_string(),
            "name": best.mb_release_name,
        },
        "artist_credit": {
            "id": best.mb_artist_credit_id,
            "mbid": best.mb_artist_credit_gid.to_string(),
            "name": best.mb_artist_credit_name,
        },
        "track": {
            "medium_position": best.mb_medium_position,
            "position": best.mb_track_position,
            "number": best.mb_track_number,
            "length_ms": best.mb_track_length_ms,
        },
        "matched_tags": {
            "artist": tags.artist,
            "album": tags.album,
            "title": tags.title,
        },
    });
    let guid =
        mk_lib_database_metadata_song_add(sqlx_pool, title, &provider_json, &meta_json).await?;
    Ok(guid)
}

/// Album (release) match: artist + album tags against the schema, then
/// create or reuse the `mm_metadata_album` record for the matched release.
async fn music_album_lookup(
    sqlx_pool: &sqlx::PgPool,
    tags: &MusicFileTags,
) -> Result<uuid::Uuid, Box<dyn Error>> {
    // Album-class rows still need an album name: fall back to the title
    // tag when the file carries no ALBUM tag.
    let Some(album_name) = tags
        .album
        .clone()
        .or_else(|| tags.title.clone())
        .filter(|name| !name.is_empty())
    else {
        return Ok(uuid::Uuid::nil());
    };
    let matches = mk_lib_database_metadata_musicbrainz_album_match(
        sqlx_pool,
        &tags.artist,
        &album_name,
        tags.title.as_deref(),
    )
    .await?;
    let Some(best) = matches.first() else {
        return Ok(uuid::Uuid::nil());
    };

    // Idempotent: a record for this release already exists (re-scan or
    // re-poll), so link the media row to it instead of inserting a second.
    let provider_id = best.mb_release_id.to_string();
    if let Some(guid) = mk_lib_database_metadata_album_by_provider_uuid(
        sqlx_pool,
        MBRAINZ_PROVIDER_KEY,
        &provider_id,
    )
    .await?
    {
        return Ok(guid);
    }

    let provider_json = json!({
        MBRAINZ_PROVIDER_KEY: {
            provider_id: {
                "gid": best.mb_release_gid.to_string(),
                "name": best.mb_release_name,
            }
        }
    });
    let meta_json = json!({
        "source": "musicbrainz",
        "release": {
            "id": best.mb_release_id,
            "mbid": best.mb_release_gid.to_string(),
            "name": best.mb_release_name,
            "track_count": best.mb_release_track_count,
        },
        "artist_credit": {
            "id": best.mb_artist_credit_id,
            "mbid": best.mb_artist_credit_gid.to_string(),
            "name": best.mb_artist_credit_name,
        },
        "matched_tags": {
            "artist": tags.artist,
            "album": tags.album,
            "title": tags.title,
        },
    });
    let guid =
        mk_lib_database_metadata_album_add(sqlx_pool, &album_name, &provider_json, &meta_json)
            .await?;
    Ok(guid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_music_tags_upper_case_id3() {
        // The ffprobe shape from the Python-era example in this file's
        // history: ID3v2-style upper case tags.
        let ffprobe = json!({
            "format": {
                "duration": "103.533333",
                "tags": {
                    "DATE": "1996",
                    "disc": "1",
                    "ALBUM": "Theli",
                    "TITLE": "Preludium",
                    "track": "01",
                    "ARTIST": "Therion",
                }
            },
            "streams": [{"duration": "103.533333"}],
        });
        let tags = parse_music_tags(&ffprobe).expect("tags should parse");
        assert_eq!(tags.artist, "Therion");
        assert_eq!(tags.album.as_deref(), Some("Theli"));
        assert_eq!(tags.title.as_deref(), Some("Preludium"));
        assert_eq!(tags.length_ms, Some(103533));
    }

    #[test]
    fn test_parse_music_tags_mixed_case_vorbis() {
        let ffprobe = json!({
            "format": {
                "tags": {
                    "Artist": "Miles Davis",
                    "Album": "Kind of Blue",
                    "Title": "So What",
                }
            },
        });
        let tags = parse_music_tags(&ffprobe).expect("tags should parse");
        assert_eq!(tags.artist, "Miles Davis");
        assert_eq!(tags.album.as_deref(), Some("Kind of Blue"));
        assert_eq!(tags.title.as_deref(), Some("So What"));
        assert_eq!(tags.length_ms, None);
    }

    #[test]
    fn test_parse_music_tags_stream_duration_fallback() {
        let ffprobe = json!({
            "format": {
                "tags": {"ARTIST": "A", "TITLE": "B"}
            },
            "streams": [{"duration": "61.5"}],
        });
        let tags = parse_music_tags(&ffprobe).expect("tags should parse");
        assert_eq!(tags.length_ms, Some(61500));
    }

    #[test]
    fn test_parse_music_tags_missing_artist_is_none() {
        let ffprobe = json!({
            "format": {"tags": {"ALBUM": "X", "TITLE": "Y"}},
        });
        assert!(parse_music_tags(&ffprobe).is_none());
    }

    #[test]
    fn test_parse_music_tags_blank_tags_dropped() {
        let ffprobe = json!({
            "format": {
                "tags": {"ARTIST": "  A  ", "ALBUM": "   ", "TITLE": " B "}
            },
        });
        let tags = parse_music_tags(&ffprobe).expect("tags should parse");
        assert_eq!(tags.artist, "A");
        assert_eq!(tags.album, None);
        assert_eq!(tags.title.as_deref(), Some("B"));
    }

    #[test]
    fn test_parse_music_tags_no_format_tags() {
        let ffprobe = json!({"format": {"duration": "1.0"}});
        assert!(parse_music_tags(&ffprobe).is_none());
    }
}

/*

# example ffprobe output for music file
# {"format": {"size": "9396411", "tags": {"DATE": "1996", "disc": "1", "ALBUM": "Theli", "GENRE": "Symphonic Metal",
#  "TITLE": "Preludium", "track": "01", "ARTIST": "Therion", "TOTALDISCS": "1", "TOTALTRACKS": "10"},
#  "bit_rate": "726058", "duration": "103.533333", "filename": "/home/spoot/nfsmount/Music_CD/Therion/Theli/01 - Preludium.flac", "nb_streams": 1,
#  "start_time": "0.000000", "format_name": "flac", "nb_programs": 0, "probe_score": 50, "format_long_name": "raw FLAC"},
#  "streams": [{"index": 0, "channels": 2, "duration": "103.533333", "codec_tag": "0x0000", "start_pts": 0, "time_base": "1/44100",
#  "codec_name": "flac", "codec_type": "audio", "sample_fmt": "s16", "start_time": "0.000000",
#  "disposition": {"dub": 0, "forced": 0, "lyrics": 0, "comment": 0, "default": 0, "karaoke": 0, "original": 0, "attached_pic": 0,
#  "clean_effects": 0, "visual_impaired": 0, "hearing_impaired": 0}, "duration_ts": 4565820, "sample_rate": "44100",
#  "r_frame_rate": "0/0", "avg_frame_rate": "0/0", "channel_layout": "stereo", "bits_per_sample": 0,
#  "codec_long_name": "FLAC (Free Lossless Audio Codec)", "codec_time_base": "1/44100", "codec_tag_string": "[0][0][0][0]",
#  "bits_per_raw_sample": "16"}], "chapters": []}

pub async fn metadata_music_lookup(db_connection, download_json):
    """
    Music lookup
    """
    // don't bother checking title/year as the main_server_metadata_api_worker does it already
    if not hasattr(metadata_music_lookup, "metadata_last_id"):
        // it doesn't exist yet, so initialize it
        metadata_music_lookup.metadata_last_id = None
    metadata_uuid = None
    // get ffmpeg data from database
    ffmpeg_data_json = await db_connection.db_ffprobe_data(download_json['MediaID'])
    await mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(message_type='info',
                                                                     message_text={
                                                                         "meta music ffmpeg": ffmpeg_data_json})
    // see if record is stored locally as long as there is valid tagging
    if 'format' in ffmpeg_data_json \
            and 'tags' in ffmpeg_data_json['format'] \
            and 'ARTIST' in ffmpeg_data_json['format']['tags'] \
            and 'ALBUM' in ffmpeg_data_json['format']['tags'] \
            and 'TITLE' in ffmpeg_data_json['format']['tags']:
        db_result = await db_connection.db_music_lookup(ffmpeg_data_json['format']['tags']['ARTIST'],
                                                  ffmpeg_data_json['format']['tags']['ALBUM'],
                                                  ffmpeg_data_json['format']['tags']['TITLE'])
        if db_result != None:
            metadata_uuid = db_result['mm_metadata_music_guid']
    if metadata_uuid is None:
        metadata_uuid = download_json['mdq_new_uuid']
        // no matches on local database
        // search musicbrainz since not matched above via DB
        // save the updated status
        await db_connection.db_begin()
        await db_connection.db_download_update(guid=download_json['mdq_id'],
                                               status='Search')
        // set provider last so it's not picked up by the wrong thread
        await db_connection.db_download_update_provider('musicbrainz', download_json['mdq_id'])
        await db_connection.db_commit()
    await mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(message_type='info',
                                                                     message_text=
                                                                     {
                                                                         "metadata_music_lookup return uuid": metadata_uuid})
    metadata_music_lookup.metadata_last_id = metadata_uuid
    return metadata_uuid

 */
