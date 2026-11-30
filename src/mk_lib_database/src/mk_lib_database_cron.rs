use chrono::prelude::*;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use sqlx::types::Uuid;

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBCronList {
    pub mm_cron_guid: uuid::Uuid,
    pub mm_cron_name: String,
    pub mm_cron_description: String,
    pub mm_cron_enabled: bool,
    pub mm_cron_schedule_type: String,
    pub mm_cron_schedule_time: i16,
    pub mm_cron_last_run: Option<DateTime<Utc>>,
    pub mm_cron_json: serde_json::Value,
}

pub async fn mk_lib_database_cron_service_read(
    sqlx_pool: &sqlx::PgPool,
) -> Result<Vec<DBCronList>, sqlx::Error> {
    let table_rows: Vec<DBCronList> = sqlx::query_as(
        r#"select mm_cron_guid, mm_cron_name, mm_cron_description, mm_cron_enabled, 
        mm_cron_schedule_type, mm_cron_schedule_time, mm_cron_last_run, 
        mm_cron_json from mm_cron_jobs order by mm_cron_name"#,
    )
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}

pub async fn mk_lib_database_cron_service_json(
    sqlx_pool: &sqlx::PgPool,
    cron_uuid: Uuid,
) -> Result<serde_json::Value, sqlx::Error> {
    let row: (serde_json::Value,) =
        sqlx::query_as(r#"select mm_cron_json from mm_cron_jobs where mm_cron_guid = $1"#)
            .bind(cron_uuid)
            .fetch_one(sqlx_pool)
            .await?;
    Ok(row.0)
}

pub async fn mk_lib_database_cron_time_update(
    sqlx_pool: &sqlx::PgPool,
    cron_uuid: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"update mm_cron_jobs set mm_cron_last_run = NOW() where mm_cron_guid = $1"#)
        .bind(cron_uuid)
        .execute(sqlx_pool)
        .await?;
    Ok(())
}

pub async fn mk_lib_database_cron_delete(
    sqlx_pool: &sqlx::PgPool,
    cron_uuid: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"delete from mm_cron_jobs where mm_cron_guid = $1"#)
        .bind(cron_uuid)
        .execute(sqlx_pool)
        .await?;
    Ok(())
}

pub async fn mk_lib_database_cron_insert(
    sqlx_pool: &sqlx::PgPool,
    cron_name: String,
    cron_desc: String,
    cron_enabled: bool,
    cron_schedule_type: String,
    cron_json: serde_json::Value,
    cron_scedule_time: i16,
) -> Result<uuid::Uuid, sqlx::Error> {
    let new_guid = uuid::Uuid::now_v7();
    sqlx::query(
        r#"insert into mm_cron_jobs (mm_cron_guid, mm_cron_name, mm_cron_description, 
        mm_cron_enabled, mm_cron_schedule_type, mm_cron_last_run, mm_cron_json, 
        mm_cron_schedule_time) 
        values ($1,$2,$3,$4,$5,Null,$6,$7)"#,
    )
    .bind(new_guid)
    .bind(cron_name)
    .bind(cron_desc)
    .bind(cron_enabled)
    .bind(cron_schedule_type)
    .bind(cron_json)
    .bind(cron_scedule_time)
    .execute(sqlx_pool)
    .await?;
    Ok(new_guid)
}

pub async fn mk_lib_database_cron_count(
    sqlx_pool: &sqlx::PgPool,
    cron_enabled: bool,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) =
        sqlx::query_as(r#"select count(*) from mm_cron_jobs where mm_cron_enabled = $1"#)
            .bind(cron_enabled)
            .fetch_one(sqlx_pool)
            .await?;
    Ok(row.0)
}

/// Update a cron entry's fields; returns the number of affected rows (1
/// when the guid existed, 0 otherwise).
#[allow(clippy::too_many_arguments)]
pub async fn mk_lib_database_cron_update(
    sqlx_pool: &sqlx::PgPool,
    cron_name: &str,
    cron_description: &str,
    cron_enabled: bool,
    cron_schedule_type: &str,
    cron_schedule_time: i16,
    cron_json: &serde_json::Value,
    cron_uuid: Uuid,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        r#"
        update mm_cron_jobs
        set
            mm_cron_name = $1,
            mm_cron_description = $2,
            mm_cron_enabled = $3,
            mm_cron_schedule_type = $4,
            mm_cron_schedule_time = $5,
            mm_cron_json = $6
        where mm_cron_guid = $7
        "#,
    )
    .bind(cron_name)
    .bind(cron_description)
    .bind(cron_enabled)
    .bind(cron_schedule_type)
    .bind(cron_schedule_time)
    .bind(cron_json)
    .bind(cron_uuid)
    .execute(sqlx_pool)
    .await?;
    Ok(result.rows_affected())
}
