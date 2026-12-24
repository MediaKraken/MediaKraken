use serde::{Deserialize, Serialize};
use sqlx::FromRow;

/// One local episode file of a show with the current user's status slots.
///
/// Season/episode numbers are not stored on the media row — the caller
/// parses them from `mm_media_path` (parse_torrent_title, the same parser
/// the admin unmatched-media report uses). The status slots come from the
/// media json's per-user `UserStats` document: `watched` (boolean) and
/// `Rating` (string, e.g. "good"/"bad"), the same slots
/// `mk_lib_database_media_rating_update` writes and
/// `mk_lib_database_metadata_tv_watched_progress` counts.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaTVEpisodeRow {
    pub mm_media_guid: uuid::Uuid,
    pub mm_media_path: String,
    pub watched: bool,
    pub rating: Option<String>,
}

/// Every local episode file of one show (class `TV_EPISODE`, linked
/// through `mm_media_metadata_guid`) with the user's watched/rating slots.
pub async fn mk_lib_database_media_tv_episodes_by_show(
    sqlx_pool: &sqlx::PgPool,
    show_guid: uuid::Uuid,
    user_id: i64,
) -> Result<Vec<DBMediaTVEpisodeRow>, sqlx::Error> {
    sqlx::query_as(
        r#"select mm_media_guid,
                  coalesce(mm_media_path, '') as mm_media_path,
                  coalesce(((mm_media_json->'UserStats'->($2::text))->>'watched')::boolean, false) as watched,
                  mm_media_json->'UserStats'->($2::text)->>'Rating' as rating
           from mm_media
           where mm_media_metadata_guid = $1
             and mm_media_class_enum = $3
           order by mm_media_path"#,
    )
    .bind(show_guid)
    .bind(user_id.to_string())
    .bind(mk_lib_common::mk_lib_common_enum_media_type::DLMediaType::TV_EPISODE as i32)
    .fetch_all(sqlx_pool)
    .await
}

/// The subset of `media_guids` that are episode files of `show_guid` —
/// the validation step before a bulk status write, so a client-supplied
/// guid list can only ever touch this show's episodes (never a movie or
/// another show's files).
pub async fn mk_lib_database_media_tv_episode_guids_for_show(
    sqlx_pool: &sqlx::PgPool,
    show_guid: uuid::Uuid,
    media_guids: &[uuid::Uuid],
) -> Result<Vec<uuid::Uuid>, sqlx::Error> {
    if media_guids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(uuid::Uuid,)> = sqlx::query_as(
        r#"select mm_media_guid
           from mm_media
           where mm_media_guid = any($1)
             and mm_media_metadata_guid = $2
             and mm_media_class_enum = $3"#,
    )
    .bind(media_guids)
    .bind(show_guid)
    .bind(mk_lib_common::mk_lib_common_enum_media_type::DLMediaType::TV_EPISODE as i32)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(rows.into_iter().map(|(guid,)| guid).collect())
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaTVShowList {
    pub mm_metadata_tvshow_guid: uuid::Uuid,
    pub mm_metadata_tvshow_name: String,
    /// `mm_metadata_tvshow_json->'first_air_date'` (json string or null);
    /// the media TV list shows the year behind the title from it.
    pub air_date: serde_json::Value,
    mm_count: i32,
    mm_poster: serde_json::Value,
}

pub async fn mk_lib_database_media_tv_read(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMediaTVShowList>, sqlx::Error> {
    if !search_value.is_empty() {
        sqlx::query_as(
            r#"select mm_metadata_tvshow_guid,
            mm_metadata_tvshow_name,
            mm_metadata_tvshow_json->'first_air_date' as air_date,
            count(*) as mm_count,
            mm_metadata_tvshow_localimage_json->'Images'->>'Poster' as mm_poster
            from mm_metadata_tvshow,
            mm_media where mm_media_metadata_guid = mm_metadata_tvshow_guid
            and mm_metadata_tvshow_name % $1
            group by mm_metadata_tvshow_guid
            order by LOWER(mm_metadata_tvshow_name)
            offset $2 limit $3"#,
        )
        .bind(search_value)
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    } else {
        sqlx::query_as(
            r#"select mm_metadata_tvshow_guid,
            mm_metadata_tvshow_name,
            mm_metadata_tvshow_json->'first_air_date' as air_date,
            count(*) as mm_count,
            mm_metadata_tvshow_localimage_json->'Images'->>'Poster' as mm_poster
            from mm_metadata_tvshow,
            mm_media where mm_media_metadata_guid
            = mm_metadata_tvshow_guid
            group by mm_metadata_tvshow_guid
            order by LOWER(mm_metadata_tvshow_name)
            offset $1 limit $2"#,
        )
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    }
}

pub async fn mk_lib_database_media_tv_count(
    sqlx_pool: &sqlx::PgPool,
    search_string: String,
) -> Result<i64, sqlx::Error> {
    if !search_string.is_empty() {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*) from mm_metadata_tvshow,
        mm_media where mm_media_metadata_guid = mm_metadata_tvshow_guid
        mm_metadata_tvshow_name = %1"#,
        )
        .bind(search_string)
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    } else {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*) from mm_metadata_tvshow,
        mm_media where mm_media_metadata_guid = mm_metadata_tvshow_guid"#,
        )
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    }
}
