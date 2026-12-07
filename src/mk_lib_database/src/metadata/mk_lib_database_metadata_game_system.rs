use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use sqlx::types::Uuid;

pub async fn mk_lib_database_metadata_game_system_detail(
    sqlx_pool: &sqlx::PgPool,
    game_sys_uuid: Uuid,
) -> Result<serde_json::Value, sqlx::Error> {
    let row: (serde_json::Value,) = sqlx::query_as(
        r#"select gs_game_system_json from mm_metadata_game_systems_info where gs_game_system_id = $1"#,
    )
    .bind(game_sys_uuid)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

pub async fn mk_lib_database_metadata_game_system_count(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
) -> Result<i64, sqlx::Error> {
    if search_value != String::new() {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*) from mm_metadata_game_systems_info where gs_game_system_name % $1"#,
        )
        .bind(search_value)
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    } else {
        let row: (i64,) = sqlx::query_as(r#"select count(*) from mm_metadata_game_systems_info"#)
            .fetch_one(sqlx_pool)
            .await?;
        Ok(row.0)
    }
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaGameSystemList {
    pub gs_game_system_id: uuid::Uuid,
    pub gs_game_system_name: String,
    pub gs_description: Option<String>,
    pub gs_year: Option<String>,
    pub gs_game_system_alias: String,
}

pub async fn mk_lib_database_metadata_game_system_read(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetaGameSystemList>, sqlx::Error> {
    // TODO might need to sort by release year as well for machines with multiple releases
    if search_value != String::new() {
        sqlx::query_as(
            r#"select gs_game_system_id, gs_game_system_name, gs_game_system_json->>'description' as gs_description, gs_game_system_json->>'year' as gs_year, gs_game_system_alias from mm_metadata_game_systems_info where gs_game_system_name % $1 offset $2 limit $3"#,
        )
        .bind(search_value)
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    } else {
        sqlx::query_as(
            r#"select gs_game_system_id, gs_game_system_name, gs_game_system_json->>'description' as gs_description, gs_game_system_json->>'year' as gs_year, gs_game_system_alias from mm_metadata_game_systems_info order by gs_game_system_json->'description' offset $1 limit $2"#,
        )
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    }
}

pub async fn mk_lib_database_metadata_game_system_upsert(
    sqlx_pool: &sqlx::PgPool,
    system_name: String,
    system_alias: String,
    system_json: serde_json::Value,
) -> Result<uuid::Uuid, sqlx::Error> {
    let new_guid = uuid::Uuid::now_v7();
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO mm_metadata_game_systems_info (gs_game_system_id, gs_game_system_name, gs_game_system_alias, gs_game_system_json) VALUES ($1, $2, $3, $4) ON CONFLICT (gs_game_system_name) DO UPDATE SET gs_game_system_alias = $5, gs_game_system_json = $6"#,
    )
    .bind(new_guid)
    .bind(system_name)
    .bind(&system_alias)
    .bind(&system_json)
    .bind(&system_alias)
    .bind(&system_json)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(new_guid)
}

pub async fn mk_lib_database_metadata_game_system_guid_by_short_name(
    sqlx_pool: &sqlx::PgPool,
    game_system_short_name: &str,
) -> Result<Uuid, sqlx::Error> {
    let row: (Uuid,) = sqlx::query_as(
        r#"select gs_game_system_id from mm_metadata_game_systems_info where gs_game_system_name = $1"#,
    )
    .bind(game_system_short_name)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

pub async fn mk_lib_database_metadata_game_system_game_count_by_short_name(
    sqlx_pool: &sqlx::PgPool,
    game_system_short_name: &str,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) = sqlx::query_as(
        r#"select count(*) from mm_metadata_game_software_info, mm_metadata_game_systems_info where gi_game_info_system_id = gs_game_system_id and gs_game_system_name = $1"#,
    )
    .bind(game_system_short_name)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

/// Count game systems using the A-Z / digit / `#` filter. `starts_with` is
/// "", "#", or a single ASCII letter/digit (any case).
///
/// The pre-existing `mk_lib_database_metadata_game_system_count` searches
/// with the pgroonga operator, which is a different filter semantic.
pub async fn mk_lib_database_metadata_game_system_filter_count(
    sqlx_pool: &sqlx::PgPool,
    starts_with: &str,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) = sqlx::query_as(
        r#"select count(*)
           from mm_metadata_game_systems_info
           where (
                $1 = ''
                or ($1 = '#' and left(lower(gs_game_system_name), 1) !~ '^[a-z0-9]$')
                or ($1 <> '#' and lower(gs_game_system_name) like lower($1) || '%')
              )"#,
    )
    .bind(starts_with)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

/// One row of the A-Z / digit / `#` filtered game system list.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaGameSystemFilterList {
    pub gs_game_system_id: uuid::Uuid,
    pub gs_game_system_name: String,
    pub gs_year: Option<String>,
}

/// Read game systems using the A-Z / digit / `#` filter, name ordered,
/// paginated.
pub async fn mk_lib_database_metadata_game_system_filter_read(
    sqlx_pool: &sqlx::PgPool,
    starts_with: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetaGameSystemFilterList>, sqlx::Error> {
    sqlx::query_as(
        r#"select gs_game_system_id,
           coalesce(gs_game_system_name, '') as gs_game_system_name,
           gs_game_system_json->>'year' as gs_year
           from mm_metadata_game_systems_info
           where (
                $1 = ''
                or ($1 = '#' and left(lower(gs_game_system_name), 1) !~ '^[a-z0-9]$')
                or ($1 <> '#' and lower(gs_game_system_name) like lower($1) || '%')
              )
           order by lower(gs_game_system_name), gs_game_system_id
           offset $2 limit $3"#,
    )
    .bind(starts_with)
    .bind(offset)
    .bind(limit)
    .fetch_all(sqlx_pool)
    .await
}

/// Game system metadata json by guid (empty object when the column is
/// NULL). The pre-existing `mk_lib_database_metadata_game_system_detail`
/// references the pre-rename `gs_id` column and cannot be used.
pub async fn mk_lib_database_metadata_game_system_json_by_id(
    sqlx_pool: &sqlx::PgPool,
    guid: Uuid,
) -> Result<Option<serde_json::Value>, sqlx::Error> {
    let row: Option<(serde_json::Value,)> = sqlx::query_as(
        r#"select coalesce(gs_game_system_json, '{}'::jsonb)
           from mm_metadata_game_systems_info
           where gs_game_system_id = $1"#,
    )
    .bind(guid)
    .fetch_optional(sqlx_pool)
    .await?;
    Ok(row.map(|r| r.0))
}
