use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use sqlx::types::Uuid;

pub async fn mk_lib_database_media_update_metadata_guid(
    sqlx_pool: &sqlx::PgPool,
    mm_media_guid: Uuid,
    mm_metadata_guid: Uuid,
    mm_download_uuid: &Uuid,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"update mm_media set mm_media_metadata_guid = $1
        where mm_media_guid = $2"#,
    )
    .bind(mm_metadata_guid)
    .bind(mm_media_guid)
    .execute(&mut *transaction)
    .await?;
    if mm_download_uuid != &uuid::Uuid::nil() {
        sqlx::query(r#"delete from mm_metadata_download_que where mm_download_guid = $1"#)
            .bind(mm_download_uuid)
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    Ok(())
}

/// Media rows with no metadata attached, excluding subtitle and theme
/// files (`.srt`, `.sub`, `theme.mp3`, `theme.mp4`), which carry no
/// movie metadata of their own, and files under `trailer`/`trailers`
/// or `extras` directories (extras, not the movie itself). Keep in
/// sync with [`mk_lib_database_media_unmatched_read`] — the count
/// drives the report's pagination.
pub async fn mk_lib_database_media_unmatched_count(
    sqlx_pool: &sqlx::PgPool,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) = sqlx::query_as(
        r#"select count(*) from mm_media
        where mm_media_metadata_guid is NULL
        and lower(coalesce(mm_media_path, '')) !~ '(\.srt|\.sub|theme\.mp3|theme\.mp4)$'
        and lower(coalesce(mm_media_path, '')) !~ '(^|/)(trailers?|extras)/'"#,
    )
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaUnmatchedList {
    pub mm_media_guid: uuid::Uuid,
    pub mm_media_path: String,
}

/// Unmatched media rows, paginated. Applies the same subtitle/theme and
/// trailer/extras-directory skips as
/// [`mk_lib_database_media_unmatched_count`].
pub async fn mk_lib_database_media_unmatched_read(
    sqlx_pool: &sqlx::PgPool,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMediaUnmatchedList>, sqlx::Error> {
    let table_rows: Vec<DBMediaUnmatchedList> = sqlx::query_as(
        r#"select mm_media_guid,
        coalesce(mm_media_path, '') as mm_media_path
        from mm_media
        where mm_media_metadata_guid is NULL
        and lower(coalesce(mm_media_path, '')) !~ '(\.srt|\.sub|theme\.mp3|theme\.mp4)$'
        and lower(coalesce(mm_media_path, '')) !~ '(^|/)(trailers?|extras)/'
        order by mm_media_path offset $1 limit $2"#,
    )
    .bind(offset)
    .bind(limit)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}

pub async fn mk_lib_database_media_matched_count(
    sqlx_pool: &sqlx::PgPool,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) = sqlx::query_as(
        r#"select count(*) from mm_media
        where mm_media_metadata_guid is not NULL"#,
    )
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

pub async fn mk_lib_database_media_known_count(
    sqlx_pool: &sqlx::PgPool,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) = sqlx::query_as(r#"select count(*) from mm_media"#)
        .fetch_one(sqlx_pool)
        .await?;
    Ok(row.0)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaKnownList {
    pub mm_media_path: String,
}

pub async fn mk_lib_database_media_known(
    sqlx_pool: &sqlx::PgPool,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMediaKnownList>, sqlx::Error> {
    let table_rows: Vec<DBMediaKnownList> = sqlx::query_as(
        r#"select mm_media_path
        from mm_media where mm_media_guid
        order by mm_media_path offset $1 limit $2"#,
    )
    .bind(offset)
    .bind(limit)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}

#[allow(clippy::too_many_arguments)]
pub async fn mk_lib_database_media_insert(
    sqlx_pool: &sqlx::PgPool,
    mm_media_guid: Uuid,
    mm_media_class_enum: i16,
    mm_media_path: &str,
    mm_media_share_guid: Uuid,
    mm_media_metadata_guid: Option<Uuid>,
    mm_media_ffprobe_json: serde_json::Value,
    mm_media_json: serde_json::Value,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"insert into mm_media (mm_media_guid, mm_media_class_enum,
         mm_media_path, mm_media_share_guid, mm_media_metadata_guid,
         mm_media_ffprobe_json, mm_media_json)
         values ($1, $2, $3, $4, $5, $6, $7)"#,
    )
    .bind(mm_media_guid)
    .bind(mm_media_class_enum)
    .bind(mm_media_path)
    .bind(mm_media_share_guid)
    .bind(mm_media_metadata_guid)
    .bind(mm_media_ffprobe_json)
    .bind(mm_media_json)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

pub async fn mk_lib_database_media_duplicate_detail_count(
    sqlx_pool: &sqlx::PgPool,
    mm_metadata_guid: Uuid,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) = sqlx::query_as(
        r#"select count(*) from mm_media
        where mm_media_metadata_guid = $1"#,
    )
    .bind(mm_metadata_guid)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

pub async fn mk_lib_database_media_duplicate_count(
    sqlx_pool: &sqlx::PgPool,
) -> Result<i64, sqlx::Error> {
    // TODO technically this will "dupe" things like subtitles atm
    let row: (i64,) = sqlx::query_as(
        r#"select count(*) from (select mm_media_metadata_guid
        from mm_media where mm_media_metadata_guid is not null
        group by mm_media_metadata_guid HAVING count(*) > 1) as total"#,
    )
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

pub async fn mk_lib_database_media_path_by_uuid(
    sqlx_pool: &sqlx::PgPool,
    mm_media_guid: Uuid,
) -> Result<String, sqlx::Error> {
    let row: (String,) = sqlx::query_as(
        r#"select mm_media_path from mm_media
        where mm_media_guid = $1"#,
    )
    .bind(mm_media_guid)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaDuplicateList {
    mm_media_metadata_guid: uuid::Uuid,
    mm_media_name: String,
    mm_count: i64,
}

pub async fn mk_lib_database_media_duplicate(
    sqlx_pool: &sqlx::PgPool,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMediaDuplicateList>, sqlx::Error> {
    // TODO technically this will "dupe" things like subtitles atm
    let table_rows: Vec<DBMediaDuplicateList> = sqlx::query_as(
        r#"select mm_media_metadata_guid,
        mm_metadata_movie_name as mm_media_name, count(*) as mm_count
        from mm_media, mm_metadata_movie
        where mm_media_metadata_guid is not null
        and mm_media_metadata_guid = mm_metadata_movie_guid
        group by mm_media_metadata_guid,
        mm_metadata_movie_name HAVING count(*) > 1 order by LOWER(mm_metadata_movie_name)
        offset $1 limit $2"#,
    )
    .bind(offset)
    .bind(limit)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaDuplicateDetailList {
    mm_media_guid: uuid::Uuid,
    mm_media_path: String,
    mm_media_ffprobe_json: serde_json::Value,
}

pub async fn mk_lib_database_media_duplicate_detail(
    sqlx_pool: &sqlx::PgPool,
    mm_metadata_guid: Uuid,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMediaDuplicateDetailList>, sqlx::Error> {
    let table_rows: Vec<DBMediaDuplicateDetailList> = sqlx::query_as(
        r#"select mm_media_guid,
        mm_media_path, mm_media_ffprobe_json
        from mm_media where mm_media_guid
        in (select mm_media_guid from mm_media
        where mm_media_metadata_guid = $1 offset $2 limit $3"#,
    )
    .bind(mm_metadata_guid)
    .bind(offset)
    .bind(limit)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}

pub async fn mk_lib_database_media_image_path_by_uuid(
    sqlx_pool: &sqlx::PgPool,
    mm_media_guid: Uuid,
) -> Result<serde_json::Value, sqlx::Error> {
    let row: (serde_json::Value,) = sqlx::query_as(
        r#"select mm_metadata_movie_localimage_json
        from mm_media, mm_metadata_movie
        where mm_media_metadata_guid = mm_metadata_movie_guid
        and mm_media_guid = $1"#,
    )
    .bind(mm_media_guid)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

pub async fn mk_lib_database_media_ffmpeg_update_by_uuid(
    sqlx_pool: &sqlx::PgPool,
    mm_media_guid: Uuid,
    ffmpeg_json: serde_json::Value,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"update mm_media set mm_media_ffprobe_json = $1
        where mm_media_guid = $2"#,
    )
    .bind(ffmpeg_json)
    .bind(mm_media_guid)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

/// Store the file's blake3 digest on the media record (lowercase hex,
/// as produced by `mk_lib_hash::mk_lib_hash_blake3::mk_file_hash_blake3`).
pub async fn mk_lib_database_media_blake3_update(
    sqlx_pool: &sqlx::PgPool,
    mm_media_guid: Uuid,
    mm_media_blake3: &str,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"update mm_media set mm_media_blake3 = $1
        where mm_media_guid = $2"#,
    )
    .bind(mm_media_blake3)
    .bind(mm_media_guid)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

pub async fn mk_lib_database_media_new_count(
    sqlx_pool: &sqlx::PgPool,
    days_old: i64,
) -> Result<i64, sqlx::Error> {
    let date_added = (Utc::now() - Duration::days(days_old))
        .format("%Y-%m-%d")
        .to_string();
    let row: (i64,) = sqlx::query_as(
        r#"select count(*) from mm_media, mm_metadata_movie 
        where mm_media_metadata_guid = mm_metadata_movie_guid 
        and mm_media_json->>'Added' >= $1"#,
    )
    .bind(date_added)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

/// One row of the "new media" list: the display name (from the joined movie
/// metadata — `mm_media` has no name column), the media guid and the media
/// class.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaNewList {
    pub mm_media_name: String,
    pub mm_media_guid: uuid::Uuid,
    pub mm_media_class_enum: i16,
}

/// Media added within the last `days_old` days. The scanner writes the add
/// date as `mm_media_json->>'Added'` (mkmediascanner); the older
/// `DateAdded` key was never written by any current writer.
pub async fn mk_lib_database_media_new(
    sqlx_pool: &sqlx::PgPool,
    days_old: i64,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMediaNewList>, sqlx::Error> {
    let date_added = (Utc::now() - Duration::days(days_old))
        .format("%Y-%m-%d")
        .to_string();
    let table_rows: Vec<DBMediaNewList> = sqlx::query_as(
        r#"select mm_metadata_movie_name as mm_media_name,
         mm_media_guid,
         mm_media_class_enum
         from mm_media, mm_metadata_movie
         where mm_media_metadata_guid = mm_metadata_movie_guid
         and mm_media_json->>'Added' >= $1
         order by LOWER(mm_metadata_movie_name),
         mm_media_class_enum offset $2 limit $3"#,
    )
    .bind(date_added)
    .bind(offset)
    .bind(limit)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}

/// Set the per-user rating/watch status for media.
///
/// A status of "watched" or "mismatch" stores boolean `true` under that
/// status name; any other status is stored as its string value under the
/// `Rating` key.
pub async fn mk_lib_database_media_rating_update(
    sqlx_pool: &sqlx::PgPool,
    media_guid: Uuid,
    user_id: i64,
    status_text: &str,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    let row: Option<(serde_json::Value,)> = sqlx::query_as(
        r#"select mm_media_json
        from mm_media
        where mm_media_guid = $1 for update"#,
    )
    .bind(media_guid)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some((mut media_json,)) = row else {
        transaction.rollback().await?;
        return Err(sqlx::Error::RowNotFound);
    };
    let (status_key, status_value) = if status_text == "watched" || status_text == "mismatch" {
        (status_text, serde_json::Value::Bool(true))
    } else {
        ("Rating", serde_json::Value::String(status_text.to_string()))
    };
    upsert_media_user_stat(&mut media_json, user_id, status_key, status_value);
    sqlx::query(
        r#"update mm_media set mm_media_json = $1
        where mm_media_guid = $2"#,
    )
    .bind(&media_json)
    .bind(media_guid)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

/// Set one per-user status slot on a batch of media rows in a single
/// transaction — the set-based bulk twin of
/// [`mk_lib_database_media_rating_update`] (which is per-row and only
/// ever writes `watched: true`). Used by the TV metadata episode UI for
/// whole-season / whole-series marking.
///
/// `status_key` is the `UserStats[user]` key to write (`"watched"` with a
/// boolean value, or `"Rating"` with a string value; JSON null clears a
/// rating) and `status_value` its jsonb value. The three statements each
/// run set-based over the guid list: `jsonb_set` only creates the final
/// key of its path, so `UserStats` and the per-user object are seeded
/// with empty objects first (preserving whatever is already there), and
/// only then is the slot written. Rows whose json is NULL or whose
/// `UserStats`/per-user value is not an object are normalized by the
/// seed steps. Returns the number of media rows updated.
pub async fn mk_lib_database_media_user_status_bulk_set(
    sqlx_pool: &sqlx::PgPool,
    media_guids: &[Uuid],
    user_id: i64,
    status_key: &str,
    status_value: &serde_json::Value,
) -> Result<u64, sqlx::Error> {
    if media_guids.is_empty() {
        return Ok(0);
    }
    let mut transaction = sqlx_pool.begin().await?;
    // Seed the UserStats object where it is missing or not an object.
    sqlx::query(
        r#"update mm_media set mm_media_json =
           jsonb_set(coalesce(mm_media_json, '{}'::jsonb), '{UserStats}', '{}'::jsonb, true)
           where mm_media_guid = any($1)
           and jsonb_typeof(coalesce(mm_media_json->'UserStats', 'null'::jsonb))
               is distinct from 'object'"#,
    )
    .bind(media_guids)
    .execute(&mut *transaction)
    .await?;
    // Seed the per-user object where it is missing or not an object.
    sqlx::query(
        r#"update mm_media set mm_media_json =
           jsonb_set(mm_media_json, array['UserStats', $2::text], '{}'::jsonb, true)
           where mm_media_guid = any($1)
           and jsonb_typeof(coalesce(mm_media_json->'UserStats'->($2::text), 'null'::jsonb))
               is distinct from 'object'"#,
    )
    .bind(media_guids)
    .bind(user_id.to_string())
    .execute(&mut *transaction)
    .await?;
    // Write the status slot itself (the seed steps above guarantee both
    // parent objects exist, so the final key is created when missing).
    let result = sqlx::query(
        r#"update mm_media set mm_media_json =
           jsonb_set(mm_media_json, array['UserStats', $2::text, $3], $4, true)
           where mm_media_guid = any($1)"#,
    )
    .bind(media_guids)
    .bind(user_id.to_string())
    .bind(status_key)
    .bind(status_value)
    .execute(&mut *transaction)
    .await?;
    let updated = result.rows_affected();
    transaction.commit().await?;
    Ok(updated)
}

/// Set the per-user ffmpeg playback checkpoint for media
/// (so a user can pick up where they left off).
///
/// The Python original took an untyped `ffmpeg_time`; ported as `f64`
/// (seconds, fractional).
pub async fn mk_lib_database_media_watched_checkpoint_update(
    sqlx_pool: &sqlx::PgPool,
    media_guid: Uuid,
    user_id: i64,
    ffmpeg_time: f64,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    let row: Option<(serde_json::Value,)> = sqlx::query_as(
        r#"select mm_media_json
        from mm_media
        where mm_media_guid = $1 for update"#,
    )
    .bind(media_guid)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some((mut media_json,)) = row else {
        transaction.rollback().await?;
        return Err(sqlx::Error::RowNotFound);
    };
    upsert_media_user_stat(
        &mut media_json,
        user_id,
        "ffmpeg_checkpoint",
        serde_json::Value::from(ffmpeg_time),
    );
    sqlx::query(
        r#"update mm_media set mm_media_json = $1
        where mm_media_guid = $2"#,
    )
    .bind(&media_json)
    .bind(media_guid)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

/// Update the media json for the media guid.
pub async fn mk_lib_database_media_update_json(
    sqlx_pool: &sqlx::PgPool,
    media_guid: Uuid,
    media_json: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"update mm_media set mm_media_json = $1
        where mm_media_guid = $2"#,
    )
    .bind(media_json)
    .bind(media_guid)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

/// All media matching a metadata guid and media class.
///
/// NOTE: the Python self-join `mm_media_metadata_guid = mm_metadata_guid` was
/// a tautology against a non-existent column; ported as
/// `= mm_metadata_movie_guid`. `mm_media_name` / `mm_media_class_guid`
/// follow the live `mk_lib_database_media_new` idiom; the schema dump only
/// lists `mm_media_class_enum` (confirm against the live database). The
/// Python `media_class_uuid` param is bound as the `DLMediaType` i16,
/// matching the live `mk_lib_database_media_movie_genre_count` bind.
pub async fn mk_lib_database_media_by_metadata_guid(
    sqlx_pool: &sqlx::PgPool,
    metadata_guid: Uuid,
    media_class: i16,
) -> Result<Vec<(String, Uuid)>, sqlx::Error> {
    let rows: Vec<(String, Uuid)> = sqlx::query_as(
        r#"select mm_metadata_movie_name,
        mm_media_guid
        from mm_media, mm_metadata_movie
        where mm_media_metadata_guid = mm_metadata_movie_guid
        and mm_media_metadata_guid = $1
        and mm_media_class_enum = $2"#,
    )
    .bind(metadata_guid)
    .bind(media_class)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(rows)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaMetadataBothList {
    pub mm_media_name: String,
    pub mm_media_metadata_guid: Option<Uuid>,
    pub mm_media_ffprobe_json: serde_json::Value,
    pub mm_media_json: serde_json::Value,
    pub mm_metadata_movie_json: serde_json::Value,
    pub mm_metadata_movie_localimage_json: serde_json::Value,
    pub mm_metadata_movie_media_id: i32,
}

/// Read media and its movie metadata together by media guid.
///
/// NOTE: the Python original used the short names `mm_metadata_json` /
/// `mm_metadata_localimage_json` / `mm_metadata_media_id` (no such movie
/// columns); ported to `mm_metadata_movie_*`. The Python self-join
/// `mm_media_metadata_guid = mm_metadata_guid` was a tautology against a
/// non-existent column; ported as `= mm_metadata_movie_guid`.
pub async fn mk_lib_database_media_read_media_metadata_both(
    sqlx_pool: &sqlx::PgPool,
    media_guid: Uuid,
) -> Result<Option<DBMediaMetadataBothList>, sqlx::Error> {
    let row: Option<DBMediaMetadataBothList> = sqlx::query_as(
        r#"select mm_metadata_movie_name as mm_media_name,
        mm_media_metadata_guid,
        mm_media_ffprobe_json,
        mm_media_json,
        mm_metadata_movie_json,
        mm_metadata_movie_localimage_json,
        mm_metadata_movie_media_id
        from mm_media, mm_metadata_movie
        where mm_media_metadata_guid = mm_metadata_movie_guid
        and mm_media_guid = $1"#,
    )
    .bind(media_guid)
    .fetch_optional(sqlx_pool)
    .await?;
    Ok(row)
}

/// The first media metadata guid whose path starts with the given path
/// (used for trailer and extras matching, since the media live within the
/// root directory, not at it).
pub async fn mk_lib_database_media_read_path_like(
    sqlx_pool: &sqlx::PgPool,
    media_path: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    let row: Option<(Option<Uuid>,)> = sqlx::query_as(
        r#"select mm_media_metadata_guid
        from mm_media
        where mm_media_path like $1
        and mm_media_metadata_guid is not NULL limit 1"#,
    )
    .bind(format!("{media_path}%"))
    .fetch_optional(sqlx_pool)
    .await?;
    Ok(row.and_then(|row| row.0))
}

/// All media guids and ffprobe json sharing the metadata of the given media
/// and media class.
///
/// NOTE: the Python original comma-joined `mm_metadata_movie` with no
/// predicate (relies on `distinct`); ported with the proper join
/// `mm_media_metadata_guid = mm_metadata_movie_guid`. `mm_media_class_guid`
/// follows the live `mk_lib_database_media_new` idiom; the schema dump only
/// lists `mm_media_class_enum` (confirm against the live database). The
/// Python `media_class_uuid` param is bound as the `DLMediaType` i16,
/// matching the live `mk_lib_database_media_movie_genre_count` bind.
pub async fn mk_lib_database_media_ffprobe_all_media_guid(
    sqlx_pool: &sqlx::PgPool,
    media_guid: Uuid,
    media_class: i16,
) -> Result<Vec<(Uuid, serde_json::Value)>, sqlx::Error> {
    let rows: Vec<(Uuid, serde_json::Value)> = sqlx::query_as(
        r#"select distinct mm_media_guid,
        mm_media_ffprobe_json
        from mm_media, mm_metadata_movie
        where mm_media_metadata_guid = mm_metadata_movie_guid
        and mm_media_metadata_guid =
        (select mm_media_metadata_guid
        from mm_media where mm_media_guid = $1)
        and mm_media_class_enum = $2"#,
    )
    .bind(media_guid)
    .bind(media_class)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(rows)
}

/// Set `UserStats[user_id][stat_key]` in the media json, creating the
/// `UserStats` and per-user objects when missing.
fn upsert_media_user_stat(
    media_json: &mut serde_json::Value,
    user_id: i64,
    stat_key: &str,
    stat_value: serde_json::Value,
) {
    let user_key = user_id.to_string();
    if !media_json
        .get("UserStats")
        .is_some_and(serde_json::Value::is_object)
    {
        media_json["UserStats"] = serde_json::json!({});
    }
    if !media_json
        .get("UserStats")
        .and_then(|stats| stats.get(user_key.as_str()))
        .is_some_and(serde_json::Value::is_object)
    {
        media_json["UserStats"][user_key.as_str()] = serde_json::json!({});
    }
    if let Some(user_stats) = media_json
        .get_mut("UserStats")
        .and_then(|stats| stats.get_mut(user_key.as_str()))
        .and_then(serde_json::Value::as_object_mut)
    {
        user_stats.insert(stat_key.to_string(), stat_value);
    }
}

/// Count media of any type added since `date_added` (a `%Y-%m-%d` string
/// compared against `mm_media_json->>'Added'`, the key mkmediascanner
/// writes; the legacy `DateAdded` key was never written).
pub async fn mk_lib_database_media_new_all_count(
    sqlx_pool: &sqlx::PgPool,
    date_added: &str,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) = sqlx::query_as(
        r#"select count(*)
           from mm_media
           where mm_media_json->>'Added' >= $1"#,
    )
    .bind(date_added)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

/// One row of the new-media list: a media file of any type added since
/// `date_added`. The media table carries no name column, so the caller
/// derives the display title from the path.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaNewAllList {
    pub mm_media_guid: uuid::Uuid,
    pub mm_media_metadata_guid: Option<uuid::Uuid>,
    pub mm_media_path: String,
    pub mm_media_class_enum: i16,
    pub date_added: String,
}

/// Read media of any type added since `date_added`, newest first,
/// paginated.
pub async fn mk_lib_database_media_new_all_read(
    sqlx_pool: &sqlx::PgPool,
    date_added: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMediaNewAllList>, sqlx::Error> {
    // Order by the raw `->>'Added'` expression so the
    // `mm_media_json_added_ndx` expression index can serve the sort (the
    // scanner writes ISO-like timestamps, so text order is chronological;
    // the `>= $1` filter already excludes rows without the key, so the
    // NULLS-FIRST default for DESC never surfaces).
    sqlx::query_as(
        r#"select mm_media_guid,
           mm_media_metadata_guid,
           coalesce(mm_media_path, '') as mm_media_path,
           -- the bare 0 literal is integer, which would widen coalesce's
           -- result to INT4 and break the i16 (INT2) row decode; cast back
           coalesce(mm_media_class_enum, 0)::smallint as mm_media_class_enum,
           coalesce(mm_media_json->>'Added', '') as date_added
           from mm_media
           where mm_media_json->>'Added' >= $1
           order by (mm_media_json->>'Added') desc, mm_media_path
           offset $2 limit $3"#,
    )
    .bind(date_added)
    .bind(offset)
    .bind(limit)
    .fetch_all(sqlx_pool)
    .await
}

/// The stored path, the scanner's ffprobe document and the owning share
/// guid of a media guid. The path is stored relative to the share root;
/// the caller rebuilds the connection header from the share row.
pub async fn mk_lib_database_media_path_probe_share_by_guid(
    sqlx_pool: &sqlx::PgPool,
    media_guid: Uuid,
) -> Result<(String, Option<serde_json::Value>, Uuid), sqlx::Error> {
    let row: (String, Option<serde_json::Value>, Uuid) = sqlx::query_as(
        r#"select mm_media_path, mm_media_ffprobe_json, mm_media_share_guid
           from mm_media
           where mm_media_guid = $1"#,
    )
    .bind(media_guid)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row)
}

/// The stored path and the scanner's ffprobe document of a media guid.
pub async fn mk_lib_database_media_path_probe_by_guid(
    sqlx_pool: &sqlx::PgPool,
    media_guid: Uuid,
) -> Result<Option<(String, Option<serde_json::Value>)>, sqlx::Error> {
    sqlx::query_as(
        r#"select mm_media_path, mm_media_ffprobe_json
           from mm_media
           where mm_media_guid = $1"#,
    )
    .bind(media_guid)
    .fetch_optional(sqlx_pool)
    .await
}

/// The guid and stored blake3 hash of the media row for an exact share
/// path (the inotify handler resolves changed files this way).
pub async fn mk_lib_database_media_guid_blake3_by_path(
    sqlx_pool: &sqlx::PgPool,
    path: &str,
) -> Result<Option<(Uuid, Option<String>)>, sqlx::Error> {
    sqlx::query_as(
        r#"select mm_media_guid, mm_media_blake3
           from mm_media
           where mm_media_path = $1 limit 1"#,
    )
    .bind(path)
    .fetch_optional(sqlx_pool)
    .await
}

/// The saved resume position (seconds) for one user and media file, or
/// None when nothing was reported yet. The web and Roku players report
/// positions periodically during playback (and on stop) and read this to
/// seek back to where the user left off.
pub async fn mk_lib_database_media_position_read(
    sqlx_pool: &sqlx::PgPool,
    user_id: i64,
    media_guid: Uuid,
) -> Result<Option<i64>, sqlx::Error> {
    let row: Option<(i64,)> = sqlx::query_as(
        r#"select mm_media_timestamp
           from mm_media_user_status
           where mm_media_user_id = $1
             and mm_media_guid = $2"#,
    )
    .bind(user_id)
    .bind(media_guid)
    .fetch_optional(sqlx_pool)
    .await?;
    Ok(row.map(|row| row.0))
}

/// Save the resume position (seconds) for one user and media file, upserting
/// against the unique (user, media) index added at version 95. Callers
/// validate the position range; a completed playback resets the position to
/// 0 (see [`crate::database_metadata::mk_lib_database_metadata_movie::mk_lib_database_metadata_movie_mark_watched`]),
/// so near-end values mid-playback are normal.
pub async fn mk_lib_database_media_position_write(
    sqlx_pool: &sqlx::PgPool,
    user_id: i64,
    media_guid: Uuid,
    position: i64,
) -> Result<(), sqlx::Error> {
    let new_guid = Uuid::now_v7();
    sqlx::query(
        r#"insert into mm_media_user_status
               (mm_media_user_status_guid, mm_media_guid, mm_media_timestamp,
                mm_media_user_id)
           values ($1, $2, $3, $4)
           on conflict (mm_media_user_id, mm_media_guid)
           do update set mm_media_timestamp = EXCLUDED.mm_media_timestamp"#,
    )
    .bind(new_guid)
    .bind(media_guid)
    .bind(position)
    .bind(user_id)
    .execute(sqlx_pool)
    .await?;
    Ok(())
}
