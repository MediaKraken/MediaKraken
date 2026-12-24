use super::mk_lib_database_metadata_movie::{genre_containment, refresh_mv_if_stale};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use sqlx::types::Uuid;

pub async fn mk_lib_database_metadata_exists_tv(
    sqlx_pool: &sqlx::PgPool,
    metadata_id: i32,
) -> Result<bool, sqlx::Error> {
    let row: (bool,) = sqlx::query_as(
        r#"select exists(select 1 from mm_metadata_tvshow where mm_metadata_media_tvshow_id = $1 limit 1) as found_record limit 1"#,
    )
    .bind(metadata_id)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaTVShowList {
    pub mm_metadata_tvshow_guid: uuid::Uuid,
    pub mm_metadata_tvshow_name: String,
    pub mm_metadata_tvshow_name_alt: Option<String>,
    pub air_date: Option<String>,
    pub image_json: Option<String>,
}

/// One page of the metadata TV show list. `genre_name` is the genre-filter
/// dropdown selection (empty for "All genres"): it matches the version 101
/// `mm_metadata_tvshow_genres_lower_gen` column with jsonb containment,
/// exactly like the movie list's genre filter (version 93's column).
pub async fn mk_lib_database_metadata_tv_read(
    sqlx_pool: &sqlx::PgPool,
    starts_with: String,
    genre_name: String,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetaTVShowList>, sqlx::Error> {
    if !starts_with.is_empty() {
        sqlx::query_as(
            r#"select mm_metadata_tvshow_guid,
            mm_metadata_tvshow_name,
            mm_metadata_tvshow_name_alt,
            mm_metadata_tvshow_json->>'first_air_date' as air_date,
            mm_metadata_tvshow_localimage_json->>'Poster' as image_json
            from mm_metadata_tvshow
            where (
                ($1 = '#' AND left(lower(mm_metadata_tvshow_name), 1) !~ '^[a-z0-9]$')
                OR ($1 <> '#' AND (
                    lower(mm_metadata_tvshow_name) LIKE lower($1) || '%'
                    OR lower(coalesce(mm_metadata_tvshow_name_alt, '')) LIKE lower($1) || '%'
                ))
            )
            AND (
                $2 = ''
                OR mm_metadata_tvshow_genres_lower_gen @> $3
            )
            order by lower(mm_metadata_tvshow_name), mm_metadata_tvshow_json->'first_air_date'
            offset $4 limit $5"#,
        )
        .bind(&starts_with)
        .bind(&genre_name)
        .bind(genre_containment(&genre_name))
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    } else {
        sqlx::query_as(
            r#"select mm_metadata_tvshow_guid, mm_metadata_tvshow_name, mm_metadata_tvshow_name_alt, mm_metadata_tvshow_json->>'first_air_date' as air_date, mm_metadata_tvshow_localimage_json->>'Poster' as image_json from mm_metadata_tvshow where ($1 = '' OR mm_metadata_tvshow_genres_lower_gen @> $2) order by LOWER(mm_metadata_tvshow_name), mm_metadata_tvshow_json->'first_air_date' offset $3 limit $4"#,
        )
        .bind(&genre_name)
        .bind(genre_containment(&genre_name))
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    }
}

pub async fn mk_lib_database_metadata_tv_count(
    sqlx_pool: &sqlx::PgPool,
    starts_with: String,
    genre_name: String,
) -> Result<i64, sqlx::Error> {
    if !starts_with.is_empty() {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*)
            from mm_metadata_tvshow
            where (
                ($1 = '#' AND left(lower(mm_metadata_tvshow_name), 1) !~ '^[a-z0-9]$')
                OR ($1 <> '#' AND (
                    lower(mm_metadata_tvshow_name) LIKE lower($1) || '%'
                    OR lower(coalesce(mm_metadata_tvshow_name_alt, '')) LIKE lower($1) || '%'
                ))
            )
            AND (
                $2 = ''
                OR mm_metadata_tvshow_genres_lower_gen @> $3
            )"#,
        )
        .bind(starts_with)
        .bind(&genre_name)
        .bind(genre_containment(&genre_name))
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    } else {
        let row: (i64,) =
            sqlx::query_as(r#"select count(*) from mm_metadata_tvshow where $1 = '' OR mm_metadata_tvshow_genres_lower_gen @> $2"#)
                .bind(&genre_name)
                .bind(genre_containment(&genre_name))
                .fetch_one(sqlx_pool)
                .await?;
        Ok(row.0)
    }
}

/// One show's episode-watched progress: how many of the show's local
/// episode files the user has marked watched. Episodes are `mm_media` rows
/// of class TV_EPISODE linked to the show through `mm_media_metadata_guid`;
/// the per-episode watched flag lives in the media json at
/// `UserStats[user_id].watched` (set by
/// [`mk_lib_database_media_rating_update`](super::super::media::mk_lib_database_media::mk_lib_database_media_rating_update)).
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaTVWatchedProgress {
    pub show_guid: uuid::Uuid,
    pub total_episodes: i64,
    pub watched_episodes: i64,
}

/// Per-show episode progress for the TV metadata list's watched badge —
/// one aggregate query for the whole page. Shows without local episode
/// media are absent from the result (the badge only renders for shows the
/// library actually has episodes of).
pub async fn mk_lib_database_metadata_tv_watched_progress(
    sqlx_pool: &sqlx::PgPool,
    user_id: i64,
    show_guids: &[uuid::Uuid],
) -> Result<Vec<DBMetaTVWatchedProgress>, sqlx::Error> {
    if show_guids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<DBMetaTVWatchedProgress> = sqlx::query_as(
        r#"select mm_media_metadata_guid as show_guid,
               count(*) as total_episodes,
               count(*) filter (where coalesce(
                   ((mm_media_json->'UserStats'->($2::text))->>'watched')::boolean,
                   false)) as watched_episodes
        from mm_media
        where mm_media_class_enum = $3
        and mm_media_metadata_guid = any($1)
        group by mm_media_metadata_guid"#,
    )
    .bind(show_guids)
    .bind(user_id.to_string())
    .bind(mk_lib_common::mk_lib_common_enum_media_type::DLMediaType::TV_EPISODE as i32)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(rows)
}

/// Distinct TV show genre names for the metadata TV filter dropdown.
///
/// Reads the `mm_metadata_tvshow_genres_mv` materialized view (version
/// 101) instead of expanding every show's jsonb with
/// `jsonb_array_elements` per request: the view holds the distinct genre
/// names and is rebuilt when its refresh stamp ages past
/// [`MV_REFRESH_TTL_SECS`](super::mk_lib_database_metadata_movie::MV_REFRESH_TTL_SECS).
/// Pass a writable pool — the reader-side refresh writes the view and its
/// stamp.
pub async fn mk_lib_database_metadata_tv_genres(
    sqlx_pool: &sqlx::PgPool,
) -> Result<Vec<String>, sqlx::Error> {
    refresh_mv_if_stale(sqlx_pool, "mm_metadata_tvshow_genres_mv").await?;
    let rows: Vec<(String,)> =
        sqlx::query_as(r#"select genre from mm_metadata_tvshow_genres_mv order by genre"#)
            .fetch_all(sqlx_pool)
            .await?;
    Ok(rows.into_iter().map(|(genre,)| genre).collect())
}

pub async fn mk_lib_database_metadata_tv_insert(
    sqlx_pool: &sqlx::PgPool,
    uuid_id: Uuid,
    series_id: i32,
    data_json: &serde_json::Value,
    data_image_json: serde_json::Value,
) -> Result<(), sqlx::Error> {
    let mut original_name = None;
    if !data_json["original_name"].is_null() && data_json["name"] != data_json["original_name"] {
        original_name = Some(data_json["original_name"].as_str().unwrap_or(""));
    }
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"insert into mm_metadata_tvshow (mm_metadata_tvshow_guid, mm_metadata_media_tvshow_id, mm_metadata_tvshow_name, mm_metadata_tvshow_name_alt, mm_metadata_tvshow_json, mm_metadata_tvshow_localimage_json) values ($1,$2,$3,$4,$5,$6)"#,
    )
    .bind(uuid_id)
    .bind(series_id)
    .bind(data_json["name"].as_str().unwrap_or("").to_string())
    .bind(original_name)
    .bind(data_json)
    .bind(data_image_json)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

pub async fn mk_lib_database_metadata_tv_guid_by_tmdb(
    sqlx_pool: &sqlx::PgPool,
    media_id: i32,
) -> Result<Option<Uuid>, sqlx::Error> {
    let row: Option<(Uuid,)> = sqlx::query_as(
        r#"select mm_metadata_tvshow_guid from mm_metadata_tvshow where mm_metadata_media_tvshow_id = $1"#,
    )
    .bind(media_id)
    .fetch_optional(sqlx_pool)
    .await?;
    Ok(row.map(|row| row.0))
}

/// One local TV show metadata row for the person "As seen in" credit cards:
/// the TMDB id used to match the credit, the guid for the detail link, the
/// display name, and the local poster path (NULL when the show has none).
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaTVShowCardByTmdb {
    pub mm_metadata_media_tvshow_id: i32,
    pub mm_metadata_tvshow_guid: Uuid,
    pub mm_metadata_tvshow_name: String,
    pub poster: Option<String>,
}

/// Local TV metadata for a batch of TMDB ids, as returned by the person
/// credit resolution (their TMDB `combined_credits` reference movies/TV by
/// id). Backed by the btree index `mm_metadata_media_tvshow_id_idx`; an
/// empty id list simply matches nothing.
pub async fn mk_lib_database_metadata_tv_cards_by_tmdb_ids(
    sqlx_pool: &sqlx::PgPool,
    media_ids: &[i32],
) -> Result<Vec<DBMetaTVShowCardByTmdb>, sqlx::Error> {
    sqlx::query_as(
        r#"select mm_metadata_media_tvshow_id,
                  mm_metadata_tvshow_guid,
                  coalesce(mm_metadata_tvshow_name, '') as mm_metadata_tvshow_name,
                  mm_metadata_tvshow_localimage_json->>'Poster' as poster
           from mm_metadata_tvshow
           where mm_metadata_media_tvshow_id = any($1)"#,
    )
    .bind(media_ids)
    .fetch_all(sqlx_pool)
    .await
}

/// Ensure the user has a status row for this TV show.
///
/// The legacy model stored per-user stats in a single
/// `mm_metadata_tv_user_json` document on a `mm_metadata_tv` table; neither
/// exists in the live schema. Per-user status lives in
/// `mm_metadata_user_status` (one row per user + show, keyed by the unique
/// index on `(mm_status_user_id, mm_status_type_tvshow)`), and the list
/// filters read boolean flags (`watched`, `favorite`, ...) from
/// `mm_status_user_json` — the same shape as `MediaStatusUpdatePayload`.
/// Existing rows are left untouched (defaults are only seeded when the row
/// is missing); `_key` stays unused, as in the ported original.
pub async fn mk_lib_database_metadata_tv_status(
    sqlx_pool: &sqlx::PgPool,
    uuid_id: Uuid,
    _key: String,
    user_id: i64,
) -> Result<(), sqlx::Error> {
    let default_status = serde_json::json!({
        "guid": uuid_id,
        "favorite": false,
        "watched": false,
        "good": false,
        "bad": false,
        "trash": false,
    });
    sqlx::query(
        r#"insert into mm_metadata_user_status
           (mm_status_guid, mm_status_user_id, mm_status_user_json, mm_status_type_tvshow)
           values ($1, $2, $3, $4)
           on conflict (mm_status_user_id, mm_status_type_tvshow) do nothing"#,
    )
    .bind(uuid::Uuid::now_v7())
    .bind(user_id)
    .bind(default_status)
    .bind(uuid_id)
    .execute(sqlx_pool)
    .await?;
    Ok(())
}

/// The current user's status document for one TV show (the
/// `MediaStatusUpdatePayload` shape: guid + favorite/watched/good/bad/trash
/// booleans), read back for the detail page's toggle row. The all-false
/// default (with the show guid filled in) when the user has no row yet —
/// [`mk_lib_database_metadata_tv_status`] seeds one, but the read must not
/// depend on a visit having seeded it.
pub async fn mk_lib_database_metadata_tv_status_by_guid(
    sqlx_pool: &sqlx::PgPool,
    show_guid: Uuid,
    user_id: i64,
) -> Result<serde_json::Value, sqlx::Error> {
    let row: Option<(serde_json::Value,)> = sqlx::query_as(
        r#"select mm_status_user_json
           from mm_metadata_user_status
           where mm_status_type_tvshow = $1
             and mm_status_user_id = $2"#,
    )
    .bind(show_guid)
    .bind(user_id)
    .fetch_optional(sqlx_pool)
    .await?;
    Ok(row.map(|(status_json,)| status_json).unwrap_or_else(|| {
        serde_json::json!({
            "guid": show_guid,
            "favorite": false,
            "watched": false,
            "good": false,
            "bad": false,
            "trash": false,
        })
    }))
}

/// TV show detail: the full metadata json, the display name, the poster
/// cover path and the backdrop image path.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaTVDetail {
    pub mm_metadata_tvshow_json: serde_json::Value,
    pub show_name: String,
    pub cover_path: String,
    pub backdrop_path: String,
}

pub async fn mk_lib_database_metadata_tv_detail_by_guid(
    sqlx_pool: &sqlx::PgPool,
    guid: Uuid,
) -> Result<Option<DBMetaTVDetail>, sqlx::Error> {
    sqlx::query_as(
        r#"select mm_metadata_tvshow_json,
           COALESCE(mm_metadata_tvshow_name, '') as show_name,
           COALESCE(mm_metadata_tvshow_localimage_json->>'Poster',
                    mm_metadata_tvshow_localimage_json->'Images'->>'Poster', '') as cover_path,
           COALESCE(mm_metadata_tvshow_localimage_json->>'Backdrop',
                    mm_metadata_tvshow_localimage_json->'Images'->>'Backdrop', '') as backdrop_path
           from mm_metadata_tvshow
           where mm_metadata_tvshow_guid = $1"#,
    )
    .bind(guid)
    .fetch_optional(sqlx_pool)
    .await
}
