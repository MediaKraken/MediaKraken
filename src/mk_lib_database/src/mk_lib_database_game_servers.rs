use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use sqlx::postgres::PgRow;
use sqlx::types::Uuid;

pub async fn mk_lib_database_game_server_delete(
    sqlx_pool: &sqlx::PgPool,
    game_server_uuid: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"delete from mm_game_dedicated_servers where mm_game_server_guid = $1"#)
        .bind(game_server_uuid)
        .execute(sqlx_pool)
        .await?;
    Ok(())
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBGameServerList {
    pub mm_game_server_guid: uuid::Uuid,
    pub mm_game_server_name: String,
    pub mm_game_server_json: serde_json::Value,
}

pub async fn mk_lib_database_game_server_read(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBGameServerList>, sqlx::Error> {
    if !search_value.is_empty() {
        sqlx::query_as(
            r#"select mm_game_server_guid, mm_game_server_name, mm_game_server_json from mm_game_dedicated_servers where mm_game_server_name = $1 order by mm_game_server_name offset $2 limit $3"#,
        )
        .bind(search_value)
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    } else {
        sqlx::query_as(
            r#"select mm_game_server_guid, mm_game_server_name, mm_game_server_json from mm_game_dedicated_servers order by mm_game_server_name offset $1 limit $2"#,
        )
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    }
}

pub async fn mk_lib_database_game_server_detail(
    sqlx_pool: &sqlx::PgPool,
    game_server_uuid: Uuid,
) -> Result<PgRow, sqlx::Error> {
    let row: PgRow = sqlx::query(
        r#"select mm_game_server_name, mm_game_server_json from mm_game_dedicated_servers where mm_game_server_guid = $1"#,
    )
    .bind(game_server_uuid)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row)
}

pub async fn mk_lib_database_game_server_count(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
) -> Result<i64, sqlx::Error> {
    if !search_value.is_empty() {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*) from mm_game_dedicated_servers where mm_game_server_name = $1"#,
        )
        .bind(search_value)
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    } else {
        let row: (i64,) = sqlx::query_as(r#"select count(*) from mm_game_dedicated_servers"#)
            .fetch_one(sqlx_pool)
            .await?;
        Ok(row.0)
    }
}

pub async fn mk_lib_database_game_server_upsert(
    sqlx_pool: &sqlx::PgPool,
    server_name: String,
    server_json: serde_json::Value,
) -> Result<uuid::Uuid, sqlx::Error> {
    let new_guid = uuid::Uuid::now_v7();
    // RETURNING covers both the insert and the on-conflict update path, so the
    // returned guid is always the guid of the row that was actually written
    let row: (uuid::Uuid,) = sqlx::query_as(
        r#"INSERT INTO mm_game_dedicated_servers(mm_game_server_guid, mm_game_server_name, mm_game_server_json) VALUES($1, $2, $3) ON CONFLICT(mm_game_server_name) DO UPDATE SET mm_game_server_json = $4 RETURNING mm_game_server_guid"#,
    )
    .bind(new_guid)
    .bind(server_name)
    .bind(&server_json)
    .bind(&server_json)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

/// One game server row: the display name and the full metadata json.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBGameServerDetail {
    pub mm_game_server_json: serde_json::Value,
    pub server_name: String,
}

/// One game server by guid.
///
/// The pre-existing `mk_lib_database_game_server_detail` returns a raw
/// row without the aliased `server_name` column the detail pages need.
pub async fn mk_lib_database_game_server_detail_by_guid(
    sqlx_pool: &sqlx::PgPool,
    game_server_uuid: Uuid,
) -> Result<Option<DBGameServerDetail>, sqlx::Error> {
    sqlx::query_as(
        r#"select mm_game_server_json,
           COALESCE(mm_game_server_name, '') as server_name
           from mm_game_dedicated_servers
           where mm_game_server_guid = $1"#,
    )
    .bind(game_server_uuid)
    .fetch_optional(sqlx_pool)
    .await
}
