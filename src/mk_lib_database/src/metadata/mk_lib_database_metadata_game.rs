use crate::mk_lib_database::MediaStatusUpdatePayload;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use sqlx::postgres::PgRow;
use sqlx::types::Uuid;

pub async fn mk_lib_database_metadata_game_detail(
    sqlx_pool: &sqlx::PgPool,
    game_uuid: String,
) -> Result<(uuid::Uuid, serde_json::Value), sqlx::Error> {
    let row: (uuid::Uuid, serde_json::Value) = sqlx::query_as(
        r#"select gi_game_info_system_id, gi_game_info_json from mm_metadata_game_software_info where gi_game_info_id = $1"#,
    )
    .bind(game_uuid)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row)
}

pub async fn mk_lib_database_metadata_game_by_sha1(
    sqlx_pool: &sqlx::PgPool,
    sha1_hash: String,
) -> Result<uuid::Uuid, sqlx::Error> {
    let row: (uuid::Uuid,) = sqlx::query_as(
        r#"select gi_game_info_id from mm_metadata_game_software_info where gi_game_info_sha1 = $1"#,
    )
    .bind(sha1_hash)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

pub async fn mk_lib_database_metadata_game_by_blake3(
    sqlx_pool: &sqlx::PgPool,
    blake3_hash: String,
) -> Result<uuid::Uuid, sqlx::Error> {
    let row: (uuid::Uuid,) = sqlx::query_as(
        r#"select gi_game_info_id from mm_metadata_game_software_info where gi_game_info_blake3 = $1"#,
    )
    .bind(blake3_hash)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

/// NOTE: superseded by [`mk_lib_database_metadata_game_filter_count`].
/// This legacy variant references the non-existent `gi_gc_category` column
/// and the legacy `gi_game_info_json->'user_status'` model; the live
/// per-user data lives in `mm_metadata_user_status` (joined by the filter
/// count/read). Do not wire it up.
pub async fn mk_lib_database_metadata_game_count(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
    starts_with: String,
    genre: String,
    status_filter: String,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) = sqlx::query_as(
        r#"select count(*)
           from mm_metadata_game_software_info
           where
             ($1 = '' or gi_game_info_name &@ $1)
             and (
               $2 = ''
               or ($2 = '#' and left(lower(gi_game_info_name), 1) !~ '^[a-z0-9]$')
               or ($2 <> '#' and lower(gi_game_info_name) like lower($2) || '%')
             )
             and ($3 = '' or lower(coalesce(gi_gc_category, '')) = lower($3))
             and (
               $4 = ''
               or ($4 = 'favorite' and coalesce((gi_game_info_json->'user_status'->>'favorite')::boolean, false))
               or ($4 = 'watched' and coalesce((gi_game_info_json->'user_status'->>'watched')::boolean, false))
               or ($4 = 'unwatched' and not coalesce((gi_game_info_json->'user_status'->>'watched')::boolean, false))
               or ($4 = 'good' and coalesce((gi_game_info_json->'user_status'->>'good')::boolean, false))
               or ($4 = 'bad' and coalesce((gi_game_info_json->'user_status'->>'bad')::boolean, false))
               or ($4 = 'trash' and coalesce((gi_game_info_json->'user_status'->>'trash')::boolean, false))
             )"#,
    )
    .bind(search_value)
    .bind(starts_with)
    .bind(genre)
    .bind(status_filter)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaGameList {
    pub gi_game_info_id: uuid::Uuid,
    pub gi_game_info_short_name: String,
    pub gi_game_info_name: String,
    pub gi_year: Option<String>,
    pub gi_game_info_localimage: Option<serde_json::Value>,
    pub gs_game_system_name: String,
    pub gi_gc_category: Option<String>,
}

/// NOTE: superseded by [`mk_lib_database_metadata_game_filter_read`]. This
/// legacy variant references the non-existent `gi_gc_category` column and
/// the legacy `gi_game_info_json->'user_status'` model; the live per-user
/// data lives in `mm_metadata_user_status` (joined by the filter
/// count/read). Do not wire it up.
pub async fn mk_lib_database_metadata_game_read(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
    starts_with: String,
    genre: String,
    status_filter: String,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetaGameList>, sqlx::Error> {
    sqlx::query_as(
        r#"select gi_game_info_id,
           gi_game_info_short_name,
           gi_game_info_name,
           gi_game_info_json->'machine'->>'year' as gi_year,
           gi_game_info_localimage,
           gs_game_system_name,
           gi_gc_category
           from mm_metadata_game_software_info, mm_metadata_game_systems_info
           where gi_game_info_system_id = gs_game_system_id
           and ($1 = '' or gi_game_info_name &@ $1)
           and (
               $2 = ''
               or ($2 = '#' and left(lower(gi_game_info_name), 1) !~ '^[a-z0-9]$')
               or ($2 <> '#' and lower(gi_game_info_name) like lower($2) || '%')
           )
           and ($3 = '' or lower(coalesce(gi_gc_category, '')) = lower($3))
           and (
               $4 = ''
               or ($4 = 'favorite' and coalesce((gi_game_info_json->'user_status'->>'favorite')::boolean, false))
               or ($4 = 'watched' and coalesce((gi_game_info_json->'user_status'->>'watched')::boolean, false))
               or ($4 = 'unwatched' and not coalesce((gi_game_info_json->'user_status'->>'watched')::boolean, false))
               or ($4 = 'good' and coalesce((gi_game_info_json->'user_status'->>'good')::boolean, false))
               or ($4 = 'bad' and coalesce((gi_game_info_json->'user_status'->>'bad')::boolean, false))
               or ($4 = 'trash' and coalesce((gi_game_info_json->'user_status'->>'trash')::boolean, false))
           )
           order by gi_game_info_name, gi_year
           offset $5
           limit $6"#,
    )
    .bind(search_value)
    .bind(starts_with)
    .bind(genre)
    .bind(status_filter)
    .bind(offset)
    .bind(limit)
    .fetch_all(sqlx_pool)
    .await
}

/// Distinct game categories for the metadata game filter dropdown.
///
/// NOTE: the live schema has no game category column (`gi_gc_category`
/// never existed here) and no `mm_game_category` table; category data
/// (progettosnaps catver) is not fetched yet — the `[Category]` parsing in
/// `mkmetadatamame` is a TODO. The dropdown is therefore empty until that
/// data model lands; this used to select the non-existent
/// `gi_gc_category` column.
pub async fn mk_lib_database_metadata_game_genres(
    sqlx_pool: &sqlx::PgPool,
) -> Result<Vec<String>, sqlx::Error> {
    let _ = sqlx_pool;
    Ok(Vec::new())
}

pub async fn mk_lib_database_metadata_game_uuid_by_name_and_system(
    sqlx_pool: &sqlx::PgPool,
    game_name: String,
    game_system_short_name: String,
) -> Result<uuid::Uuid, sqlx::Error> {
    if !game_system_short_name.is_empty() {
        let row: (uuid::Uuid,) = sqlx::query_as(
            r#"select gi.gi_game_info_id
               from mm_metadata_game_software_info gi
               join mm_metadata_game_systems_info gs
                 on gs.gs_game_system_id = gi.gi_game_info_system_id
               where gi.gi_game_info_name = $1 and gs.gs_game_system_name = $2 limit 1"#,
        )
        .bind(game_name)
        .bind(game_system_short_name)
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    } else {
        let row: (uuid::Uuid,) = sqlx::query_as(
            r#"select gi_game_info_id from mm_metadata_game_software_info where gi_game_info_name = $1 and gi_game_info_system_id IS NULL limit 1"#,
        )
        .bind(game_name)
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    }
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaGameNameMatchList {
    gi_id: uuid::Uuid,
    gi_game_info_json: String,
}

pub async fn mk_lib_database_metadata_game_by_name_and_system(
    sqlx_pool: &sqlx::PgPool,
    game_name: String,
    game_system_short_name: String,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetaGameNameMatchList>, sqlx::Error> {
    if !game_system_short_name.is_empty() {
        sqlx::query_as(
            r#"select gi_game_info_id as gi_id, gi_game_info_json from mm_metadata_game_software_info, mm_metadata_game_systems_info where gi_game_info_name = $1 and gs_game_system_name = $2 and gi_game_info_system_id = gs_game_system_id offset $3 limit $4"#,
        )
        .bind(game_name)
        .bind(game_system_short_name)
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    } else {
        sqlx::query_as(
            r#"select gi_game_info_id as gi_id, gi_game_info_json from mm_metadata_game_software_info where gi_game_info_name = $1 and gi_game_info_system_id IS NULL offset $2 limit $3"#,
        )
        .bind(game_name)
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    }
}

pub async fn mk_lib_database_metadata_game_insert(
    sqlx_pool: &sqlx::PgPool,
    game_system_id: Uuid,
    game_short_name: String,
    game_name: String,
    game_json: serde_json::Value,
) -> Result<uuid::Uuid, sqlx::Error> {
    let new_guid = uuid::Uuid::now_v7();
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"insert into mm_metadata_game_software_info(gi_game_info_id, gi_game_info_system_id, gi_game_info_short_name, gi_game_info_name, gi_game_info_json) values ($1, $2, $3, $4, $5)"#,
    )
    .bind(new_guid)
    .bind(game_system_id)
    .bind(game_short_name)
    .bind(game_name)
    .bind(&game_json)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(new_guid)
}

/// Update a game's json found by system guid, short name and name.
pub async fn mk_lib_database_metadata_game_update(
    sqlx_pool: &sqlx::PgPool,
    game_json: &serde_json::Value,
    game_system_id: uuid::Uuid,
    game_short_name: &str,
    game_name: &str,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"update mm_metadata_game_software_info
        set gi_game_info_json = $1
        where gi_game_info_system_id = $2
        and gi_game_info_short_name = $3
        and gi_game_info_name = $4"#,
    )
    .bind(game_json)
    .bind(game_system_id)
    .bind(game_short_name)
    .bind(game_name)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

/// Insert a game or update its json when a row with the same
/// `(system, short name, name)` already exists, so re-running an importer
/// does not duplicate rows. The table has no unique constraint on those
/// columns, so this selects then branches inside one transaction; the only
/// writer (`mkmetadatamame`) runs single-consumer. Returns the row guid.
pub async fn mk_lib_database_metadata_game_upsert(
    sqlx_pool: &sqlx::PgPool,
    game_system_id: Uuid,
    game_short_name: String,
    game_name: String,
    game_json: serde_json::Value,
) -> Result<uuid::Uuid, sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    let existing: Option<(uuid::Uuid,)> = sqlx::query_as(
        r#"select gi_game_info_id from mm_metadata_game_software_info
           where gi_game_info_system_id = $1
           and gi_game_info_short_name = $2
           and gi_game_info_name = $3
           limit 1"#,
    )
    .bind(game_system_id)
    .bind(&game_short_name)
    .bind(&game_name)
    .fetch_optional(&mut *transaction)
    .await?;
    if let Some((existing_guid,)) = existing {
        sqlx::query(
            r#"update mm_metadata_game_software_info
               set gi_game_info_json = $2
               where gi_game_info_id = $1"#,
        )
        .bind(existing_guid)
        .bind(&game_json)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        return Ok(existing_guid);
    }
    let new_guid = uuid::Uuid::now_v7();
    sqlx::query(
        r#"insert into mm_metadata_game_software_info(gi_game_info_id, gi_game_info_system_id, gi_game_info_short_name, gi_game_info_name, gi_game_info_json) values ($1, $2, $3, $4, $5)"#,
    )
    .bind(new_guid)
    .bind(game_system_id)
    .bind(game_short_name)
    .bind(game_name)
    .bind(&game_json)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(new_guid)
}

/// Game info (id, system id, json) by name or short name.
pub async fn mk_lib_database_metadata_game_by_name(
    sqlx_pool: &sqlx::PgPool,
    game_name: &str,
    game_short_name: &str,
) -> Result<Vec<(uuid::Uuid, uuid::Uuid, serde_json::Value)>, sqlx::Error> {
    let rows: Vec<(uuid::Uuid, uuid::Uuid, serde_json::Value)> = sqlx::query_as(
        r#"select gi_game_info_id, gi_game_info_system_id, gi_game_info_json
        from mm_metadata_game_software_info
        where gi_game_info_name = $1
        or gi_game_info_short_name = $2"#,
    )
    .bind(game_name)
    .bind(game_short_name)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(rows)
}

/// Update a game's json by its guid.
pub async fn mk_lib_database_metadata_game_update_by_guid(
    sqlx_pool: &sqlx::PgPool,
    game_json: &serde_json::Value,
    game_guid: uuid::Uuid,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"update mm_metadata_game_software_info
        set gi_game_info_json = $1
        where gi_game_info_id = $2"#,
    )
    .bind(game_json)
    .bind(game_guid)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

/// Count of games for a game system guid.
pub async fn mk_lib_database_metadata_game_by_system_count(
    sqlx_pool: &sqlx::PgPool,
    system_guid: uuid::Uuid,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) = sqlx::query_as(
        r#"select count(*) from mm_metadata_game_software_info, mm_metadata_game_systems_info
        where gi_game_info_system_id = gs_game_system_id
        and gs_game_system_id = $1"#,
    )
    .bind(system_guid)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

/// Games for a game system guid, all columns, with pagination.
///
/// NOTE: the Python original had `offset $2, limit $3` (comma typo); ported
/// as `offset $2 limit $3`, and used fetchone-with-try/except (returns at most
/// one row); ported as fetch_all.
pub async fn mk_lib_database_metadata_game_by_system(
    sqlx_pool: &sqlx::PgPool,
    system_guid: uuid::Uuid,
    offset: i64,
    records: Option<i64>,
) -> Result<Vec<PgRow>, sqlx::Error> {
    let rows: Vec<PgRow> = match records {
        Some(records) => {
            sqlx::query(
                r#"select * from mm_metadata_game_software_info, mm_metadata_game_systems_info
                where gi_game_info_system_id = gs_game_system_id
                and gs_game_system_id = $1
                offset $2 limit $3"#,
            )
            .bind(system_guid)
            .bind(offset)
            .bind(records)
            .fetch_all(sqlx_pool)
            .await?
        }
        None => {
            sqlx::query(
                r#"select * from mm_metadata_game_software_info, mm_metadata_game_systems_info
                where gi_game_info_system_id = gs_game_system_id
                and gs_game_system_id = $1
                offset $2"#,
            )
            .bind(system_guid)
            .bind(offset)
            .fetch_all(sqlx_pool)
            .await?
        }
    };
    Ok(rows)
}

/// Find a random game image of the requested type (e.g. "Poster").
///
/// NOTE: the Python original used double-quoted jsonb keys
/// (`gi_game_info_json->"Images"->"thegamesdb"->>"X"`), which is not valid
/// Postgres jsonb syntax; ported as single-quoted keys.
/// The image type is embedded in a JSON path in the SQL, so it is restricted
/// to `[A-Za-z0-9_-]`; the Python original was injectable ("little bobby
/// tables").
pub async fn mk_lib_database_metadata_game_image_random(
    sqlx_pool: &sqlx::PgPool,
    return_image_type: &str,
) -> Result<Option<(serde_json::Value, uuid::Uuid)>, sqlx::Error> {
    if !is_valid_image_type(return_image_type) {
        return Err(sqlx::Error::Configuration(
            format!("invalid image type: {return_image_type}").into(),
        ));
    }
    let sql = format!(
        r#"select gi_game_info_json->'Images'->'thegamesdb'->{return_image_type} as image_json,
        gi_game_info_id
        from mm_media, mm_metadata_game_software_info
        where mm_media_metadata_guid = gi_game_info_id
        and (gi_game_info_json->'Images'->'thegamesdb'->>'{return_image_type}')::text != 'null'
        order by random() limit 1"#,
    );
    let row: Option<(serde_json::Value, uuid::Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .fetch_optional(sqlx_pool)
        .await?;
    Ok(row)
}

/// Game category guid by category name.
///
/// NOTE: non-functional against the live schema — the `mm_game_category`
/// table does not exist (and the referenced
/// `mk_lib_database_metadata_game_category_insert` was never ported);
/// game category data (progettosnaps catver) is not fetched yet. Kept for
/// when that data model lands.
pub async fn mk_lib_database_metadata_game_category_by_name(
    sqlx_pool: &sqlx::PgPool,
    category_name: &str,
) -> Result<Option<uuid::Uuid>, sqlx::Error> {
    let row: Option<(uuid::Uuid,)> =
        sqlx::query_as(r#"select gc_id from mm_game_category where gc_category = $1"#)
            .bind(category_name)
            .fetch_optional(sqlx_pool)
            .await?;
    Ok(row.map(|row| row.0))
}

/// True when the image type is safe to embed in a SQL JSON path.
fn is_valid_image_type(image_type: &str) -> bool {
    !image_type.is_empty()
        && image_type
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Count games using the A-Z / digit / `#` filter and the per-user status
/// filter. `starts_with` is "", "#", or a single letter/digit (any case);
/// an empty `status_filter` disables the status filter (it matches
/// favorite/watched/unwatched/good/bad/trash). Status comes from
/// `mm_metadata_user_status` joined on `mm_status_type_game` for `user_id`,
/// mirroring the movie list query.
pub async fn mk_lib_database_metadata_game_filter_count(
    sqlx_pool: &sqlx::PgPool,
    starts_with: &str,
    status_filter: &str,
    user_id: i64,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) = sqlx::query_as(
        r#"select count(*)
           from mm_metadata_game_software_info gi
           left join mm_metadata_user_status mus
             on mus.mm_status_type_game = gi.gi_game_info_id
            and mus.mm_status_user_id = $3
           where (
                $1 = ''
                or ($1 = '#' and left(lower(gi.gi_game_info_name), 1) !~ '^[a-z0-9]$')
                or ($1 <> '#' and lower(gi.gi_game_info_name) like lower($1) || '%')
              )
           and (
                $2 = ''
                or ($2 = 'favorite' and coalesce((mus.mm_status_user_json->>'favorite')::boolean, false))
                or ($2 = 'watched' and coalesce((mus.mm_status_user_json->>'watched')::boolean, false))
                or ($2 = 'unwatched' and not coalesce((mus.mm_status_user_json->>'watched')::boolean, false))
                or ($2 = 'good' and coalesce((mus.mm_status_user_json->>'good')::boolean, false))
                or ($2 = 'bad' and coalesce((mus.mm_status_user_json->>'bad')::boolean, false))
                or ($2 = 'trash' and coalesce((mus.mm_status_user_json->>'trash')::boolean, false))
              )"#,
    )
    .bind(starts_with)
    .bind(status_filter)
    .bind(user_id)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

/// One row of the A-Z / digit / `#` + status filtered game list. The
/// pre-existing `mk_lib_database_metadata_game_read` references the
/// non-existent `gi_gc_category` column and cannot be used.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaGameFilterList {
    pub gi_game_info_id: uuid::Uuid,
    pub gi_game_info_name: String,
    pub gi_year: Option<String>,
    pub gs_game_system_name: String,
    pub gi_gc_category: Option<String>,
}

/// Read games using the A-Z / digit / `#` + per-user status filter, name
/// ordered, paginated. Status comes from `mm_metadata_user_status` joined on
/// `mm_status_type_game` for `user_id`, mirroring the movie list query.
pub async fn mk_lib_database_metadata_game_filter_read(
    sqlx_pool: &sqlx::PgPool,
    starts_with: &str,
    status_filter: &str,
    user_id: i64,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetaGameFilterList>, sqlx::Error> {
    sqlx::query_as(
        r#"select gi.gi_game_info_id,
           coalesce(gi.gi_game_info_name, '') as gi_game_info_name,
           gi.gi_game_info_json->'machine'->>'year' as gi_year,
           coalesce(gs.gs_game_system_name, '') as gs_game_system_name,
           null::text as gi_gc_category
           from mm_metadata_game_software_info gi
           left join mm_metadata_game_systems_info gs
             on gs.gs_game_system_id = gi.gi_game_info_system_id
           left join mm_metadata_user_status mus
             on mus.mm_status_type_game = gi.gi_game_info_id
            and mus.mm_status_user_id = $4
           where (
                $1 = ''
                or ($1 = '#' and left(lower(gi.gi_game_info_name), 1) !~ '^[a-z0-9]$')
                or ($1 <> '#' and lower(gi.gi_game_info_name) like lower($1) || '%')
              )
           and (
                $2 = ''
                or ($2 = 'favorite' and coalesce((mus.mm_status_user_json->>'favorite')::boolean, false))
                or ($2 = 'watched' and coalesce((mus.mm_status_user_json->>'watched')::boolean, false))
                or ($2 = 'unwatched' and not coalesce((mus.mm_status_user_json->>'watched')::boolean, false))
                or ($2 = 'good' and coalesce((mus.mm_status_user_json->>'good')::boolean, false))
                or ($2 = 'bad' and coalesce((mus.mm_status_user_json->>'bad')::boolean, false))
                or ($2 = 'trash' and coalesce((mus.mm_status_user_json->>'trash')::boolean, false))
              )
           order by lower(coalesce(gi.gi_game_info_name, '')), gi_year, gi.gi_game_info_id
           offset $5 limit $6"#,
    )
    .bind(starts_with)
    .bind(status_filter)
    .bind(user_id)
    .bind(offset)
    .bind(limit)
    .fetch_all(sqlx_pool)
    .await
}

/// Game detail: the full metadata json, display name, platform (game system
/// name) and the poster cover path.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaGameDetail {
    pub gi_game_info_json: serde_json::Value,
    pub game_name: String,
    pub platform: String,
    pub cover_path: String,
}

pub async fn mk_lib_database_metadata_game_detail_by_guid(
    sqlx_pool: &sqlx::PgPool,
    guid: Uuid,
) -> Result<Option<DBMetaGameDetail>, sqlx::Error> {
    sqlx::query_as(
        r#"select gi.gi_game_info_json,
           COALESCE(gi.gi_game_info_name, '') as game_name,
           COALESCE(gs.gs_game_system_name, '') as platform,
           COALESCE(gi.gi_game_info_localimage->>'Poster',
                    gi.gi_game_info_localimage->'Images'->>'Poster', '') as cover_path
           from mm_metadata_game_software_info gi
           left join mm_metadata_game_systems_info gs
             on gs.gs_game_system_id = gi.gi_game_info_system_id
           where gi.gi_game_info_id = $1"#,
    )
    .bind(guid)
    .fetch_optional(sqlx_pool)
    .await
}

/// Per-user game status flags (favorite/watched/good/bad/trash) for the game
/// detail page. `None` when the user has no status row yet. Read from
/// `mm_metadata_user_status` joined on `mm_status_type_game`, mirroring
/// `mk_lib_database_metadata_movie_detail_by_guid`.
pub async fn mk_lib_database_metadata_game_status_by_guid(
    sqlx_pool: &sqlx::PgPool,
    guid: Uuid,
    user_id: i64,
) -> Result<Option<serde_json::Value>, sqlx::Error> {
    let row: Option<(Option<serde_json::Value>,)> = sqlx::query_as(
        r#"select mm_status_user_json
           from mm_metadata_user_status
           where mm_status_type_game = $1
             and mm_status_user_id = $2"#,
    )
    .bind(guid)
    .bind(user_id)
    .fetch_optional(sqlx_pool)
    .await?;
    Ok(row.and_then(|(status_json,)| status_json))
}

/// Upsert the per-user game status flags. Mirrors
/// `mk_lib_database_metadata_movie_status`; requires the
/// `mm_status_type_game` column and its unique index on
/// `(mm_status_user_id, mm_status_type_game)` in `mm_metadata_user_status`.
pub async fn mk_lib_database_metadata_game_status(
    sqlx_pool: &sqlx::PgPool,
    payload: MediaStatusUpdatePayload,
    user_id: i64,
) -> Result<(), sqlx::Error> {
    let guid = uuid::Uuid::now_v7();
    sqlx::query(
        r#"
        INSERT INTO mm_metadata_user_status (
            mm_status_guid,
            mm_status_user_id,
            mm_status_user_json,
            mm_status_type_game
        )
        VALUES ($1, $2, $3, $4)
        ON CONFLICT (mm_status_user_id, mm_status_type_game)
        DO UPDATE
        SET mm_status_user_json = EXCLUDED.mm_status_user_json
        "#,
    )
    .bind(guid) // $1
    .bind(user_id) // $2
    .bind(sqlx::types::Json(&payload)) // $3
    .bind(payload.guid) // $4
    .execute(sqlx_pool)
    .await?;
    Ok(())
}
