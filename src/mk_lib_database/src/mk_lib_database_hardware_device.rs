use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use sqlx::types::Uuid;

pub async fn mk_lib_database_hardware_manufacturer_upsert(
    sqlx_pool: &sqlx::PgPool,
    manufacturer_name: String,
    manufacturer_id: i32,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"insert into mm_hardware_manufacturer (mm_hardware_manu_guid, mm_hardware_manu_name, mm_hardware_manu_gc_id) values ($1, $2, $3) ON CONFLICT (mm_hardware_manu_name) DO NOTHING"#,
    )
    .bind(uuid::Uuid::now_v7())
    .bind(manufacturer_name)
    .bind(manufacturer_id)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

pub async fn mk_lib_database_hardware_type_upsert(
    sqlx_pool: &sqlx::PgPool,
    hardware_type: String,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"insert into mm_hardware_type (mm_hardware_type_guid, mm_hardware_type_name) values ($1, $2) ON CONFLICT (mm_hardware_type_name) DO NOTHING"#,
    )
    .bind(uuid::Uuid::now_v7())
    .bind(hardware_type)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

pub async fn mk_lib_database_hardware_model_insert(
    sqlx_pool: &sqlx::PgPool,
    hardware_manufacturer: String,
    hardware_type: String,
    hardware_model: String,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"insert into mm_hardware_model (mm_hardware_model_guid, mm_hardware_manufacturer, mm_hardware_model_type, mm_hardware_model_name) values ($1, $2, $3, $4)"#,
    )
    .bind(uuid::Uuid::now_v7())
    .bind(hardware_manufacturer)
    .bind(hardware_type)
    .bind(hardware_model)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

pub async fn mk_lib_database_hardware_model_device_count_by_type(
    sqlx_pool: &sqlx::PgPool,
    hardware_manufacturer: String,
    hardware_type: String,
    hardware_model: String,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) = sqlx::query_as(
            r#"select count(*) from mm_hardware_model where mm_hardware_manufacturer = $1 and mm_hardware_model_type = $2 and mm_hardware_model_name = $3"#,
        )
        .bind(hardware_manufacturer)
        .bind(hardware_type)
        .bind(hardware_model)
        .fetch_one(sqlx_pool)
        .await?;
    Ok(row.0)
}

/// NOTE: non-functional against the live schema — the `mm_hardware_json`
/// table does not exist (hardware metadata lives in `mm_hardware_model` /
/// `mm_hardware_specifications`); no caller. Kept for reference.
pub async fn mk_lib_database_hardware_json_read_by_type(
    sqlx_pool: &sqlx::PgPool,
    manufacturer: String,
    model_name: String,
) -> Result<serde_json::Value, sqlx::Error> {
    let row: (serde_json::Value,) = sqlx::query_as(
        r#"select mm_hardware_json from mm_hardware_json where mm_hardware_manufacturer = $1 and mm_hardware_model = $2"#,
    )
    .bind(manufacturer)
    .bind(model_name)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

/// NOTE: non-functional against the live schema — the `mm_hardware_json`
/// table does not exist; see
/// [`mk_lib_database_hardware_json_read_by_type`]. No caller.
pub async fn mk_lib_database_hardware_device_count(
    sqlx_pool: &sqlx::PgPool,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) = sqlx::query_as(r#"select count(*) from mm_hardware_json"#)
        .fetch_one(sqlx_pool)
        .await?;
    Ok(row.0)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBDeviceList {
    pub mm_hardware_manufacturer: String,
    pub mm_hardware_model_type: String,
    pub mm_hardware_model_name: String,
}

pub async fn mk_lib_database_hardware_device_read(
    sqlx_pool: &sqlx::PgPool,
) -> Result<Vec<DBDeviceList>, sqlx::Error> {
    let table_rows: Vec<DBDeviceList> = sqlx::query_as(
        r#"select mm_hardware_manufacturer, mm_hardware_model_type, mm_hardware_model_name from mm_hardware_model order by mm_hardware_manufacturer, mm_hardware_model_type, mm_hardware_model_name desc"#,
    )
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}

/// NOTE: non-functional against the live schema — the `mm_hardware_json`
/// table does not exist; see
/// [`mk_lib_database_hardware_json_read_by_type`]. No caller.
pub async fn mk_lib_database_hardware_insert(
    sqlx_pool: &sqlx::PgPool,
    manufacturer: String,
    model_name: String,
    json_data: serde_json::Value,
) -> Result<uuid::Uuid, sqlx::Error> {
    let new_guid = uuid::Uuid::now_v7();
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"insert into mm_hardware_json(mm_hardware_id, mm_hardware_manufacturer, mm_hardware_model, mm_hardware_json) values($1, $2, $3, $4)"#,
    )
    .bind(new_guid)
    .bind(manufacturer)
    .bind(model_name)
    .bind(json_data)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(new_guid)
}

/// NOTE: non-functional against the live schema — the `mm_hardware_json`
/// table does not exist; see
/// [`mk_lib_database_hardware_json_read_by_type`]. No caller.
pub async fn mk_lib_database_hardware_delete(
    sqlx_pool: &sqlx::PgPool,
    hardware_uuid: Uuid,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(r#"delete from mm_hardware_json where mm_hardware_id = $1"#)
        .bind(hardware_uuid)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

/// One saved Chromecast from `mm_hardware_device`. The table has no type
/// column, so the device type lives inside `mm_device_json` as
/// `{"Type": "Chromecast", "Name": ..., "Model": ..., "IP": ...}`.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBChromecastDevice {
    pub mm_device_guid: uuid::Uuid,
    pub device_name: String,
    pub device_model: String,
    pub device_ip: String,
}

/// Saved Chromecast devices, for the Cast button device picker.
pub async fn mk_lib_database_hardware_device_chromecast_list(
    sqlx_pool: &sqlx::PgPool,
) -> Result<Vec<DBChromecastDevice>, sqlx::Error> {
    sqlx::query_as(
        r#"select mm_device_guid,
           COALESCE(mm_device_json->>'Name', '') as device_name,
           COALESCE(mm_device_json->>'Model', '') as device_model,
           COALESCE(mm_device_json->>'IP', '') as device_ip
           from mm_hardware_device
           where mm_device_json->>'Type' = 'Chromecast'
           order by device_name"#,
    )
    .fetch_all(sqlx_pool)
    .await
}

/// Insert a Chromecast device row unless one with the same name and IP
/// already exists (mirrors the legacy `db_device_check` + `db_device_upsert`
/// pair). Returns `true` when a new row was inserted.
pub async fn mk_lib_database_hardware_device_chromecast_add(
    sqlx_pool: &sqlx::PgPool,
    device_name: String,
    device_ip: String,
) -> Result<bool, sqlx::Error> {
    let existing: (i64,) = sqlx::query_as(
        r#"select count(*) from mm_hardware_device
           where mm_device_json->>'Type' = 'Chromecast'
           and mm_device_json->>'Name' = $1
           and mm_device_json->>'IP' = $2"#,
    )
    .bind(&device_name)
    .bind(&device_ip)
    .fetch_one(sqlx_pool)
    .await?;
    if existing.0 > 0 {
        return Ok(false);
    }
    let device_json = serde_json::json!({
        "Type": "Chromecast",
        "Name": device_name,
        "Model": "NA",
        "IP": device_ip,
    });
    sqlx::query(
        r#"insert into mm_hardware_device(mm_device_guid, mm_device_json) values ($1, $2)"#,
    )
    .bind(uuid::Uuid::now_v7())
    .bind(device_json)
    .execute(sqlx_pool)
    .await?;
    Ok(true)
}

/// Save a discovered Roku into mm_hardware_device. Idempotent: a row with
/// the same Type+Name+IP is skipped (returns false). The model is the
/// device's model number (e.g. "4630X") — the capability-mapping key the
/// playback path resolves audio channels from.
pub async fn mk_lib_database_hardware_device_roku_add(
    sqlx_pool: &sqlx::PgPool,
    device_name: String,
    device_model: String,
    device_ip: String,
) -> Result<bool, sqlx::Error> {
    let existing: (i64,) = sqlx::query_as(
        r#"select count(*) from mm_hardware_device
           where mm_device_json->>'Type' = 'Roku'
           and mm_device_json->>'Name' = $1
           and mm_device_json->>'IP' = $2"#,
    )
    .bind(&device_name)
    .bind(&device_ip)
    .fetch_one(sqlx_pool)
    .await?;
    if existing.0 > 0 {
        return Ok(false);
    }
    let device_json = serde_json::json!({
        "Type": "Roku",
        "Name": device_name,
        "Model": device_model,
        "IP": device_ip,
    });
    sqlx::query(
        r#"insert into mm_hardware_device(mm_device_guid, mm_device_json) values ($1, $2)"#,
    )
    .bind(uuid::Uuid::now_v7())
    .bind(device_json)
    .execute(sqlx_pool)
    .await?;
    Ok(true)
}

/// Delete a saved device row by guid.
pub async fn mk_lib_database_hardware_device_delete_by_guid(
    sqlx_pool: &sqlx::PgPool,
    guid: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"delete from mm_hardware_device where mm_device_guid = $1"#)
        .bind(guid)
        .execute(sqlx_pool)
        .await?;
    Ok(())
}

/// A saved ONVIF camera: `mm_hardware_device` row with
/// `{"Type": "Onvif", "Name": ..., "Model": ..., "IP": ..., "StreamURL": ...}`.
/// `StreamURL` is the browser-playable feed the CCTV grid renders (MJPEG or
/// HLS endpoint; ONVIF's native RTSP is not playable in a browser).
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBOnvifDevice {
    pub mm_device_guid: uuid::Uuid,
    pub device_name: String,
    pub device_model: String,
    pub device_ip: String,
    pub device_stream_url: String,
}

/// Saved ONVIF cameras, for the CCTV grid page and the hardware ONVIF page.
pub async fn mk_lib_database_hardware_device_onvif_list(
    sqlx_pool: &sqlx::PgPool,
) -> Result<Vec<DBOnvifDevice>, sqlx::Error> {
    sqlx::query_as(
        r#"select mm_device_guid,
           COALESCE(mm_device_json->>'Name', '') as device_name,
           COALESCE(mm_device_json->>'Model', '') as device_model,
           COALESCE(mm_device_json->>'IP', '') as device_ip,
           COALESCE(mm_device_json->>'StreamURL', '') as device_stream_url
           from mm_hardware_device
           where mm_device_json->>'Type' = 'Onvif'
           order by device_name"#,
    )
    .fetch_all(sqlx_pool)
    .await
}

/// One `mm_hardware_device` row, projected from `mm_device_json`. The table
/// has no type column; the device type lives inside the JSON as
/// `{"Type": ..., "Name": ..., "Model": ..., "IP": ..., "StreamURL": ...}`.
/// Fields a given device type doesn't store come back empty.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBHardwareDevice {
    pub mm_device_guid: uuid::Uuid,
    pub device_type: String,
    pub device_name: String,
    pub device_model: String,
    pub device_ip: String,
    pub device_stream_url: String,
}

/// Every saved device row from `mm_hardware_device`, for the admin hardware
/// page (unlike the type-specific lists, this is not filtered by type).
pub async fn mk_lib_database_hardware_device_list_all(
    sqlx_pool: &sqlx::PgPool,
) -> Result<Vec<DBHardwareDevice>, sqlx::Error> {
    sqlx::query_as(
        r#"select mm_device_guid,
               COALESCE(mm_device_json->>'Type', '') as device_type,
               COALESCE(mm_device_json->>'Name', '') as device_name,
               COALESCE(mm_device_json->>'Model', '') as device_model,
               COALESCE(mm_device_json->>'IP', '') as device_ip,
               COALESCE(mm_device_json->>'StreamURL', '') as device_stream_url
            from mm_hardware_device
            order by device_type, device_name"#,
    )
    .fetch_all(sqlx_pool)
    .await
}

/// Insert an ONVIF camera row unless one with the same name and IP already
/// exists (mirrors [`mk_lib_database_hardware_device_chromecast_add`]).
/// Returns `true` when a new row was inserted.
pub async fn mk_lib_database_hardware_device_onvif_add(
    sqlx_pool: &sqlx::PgPool,
    device_name: String,
    device_model: String,
    device_ip: String,
    device_stream_url: String,
) -> Result<bool, sqlx::Error> {
    let existing: (i64,) = sqlx::query_as(
        r#"select count(*) from mm_hardware_device
           where mm_device_json->>'Type' = 'Onvif'
           and mm_device_json->>'Name' = $1
           and mm_device_json->>'IP' = $2"#,
    )
    .bind(&device_name)
    .bind(&device_ip)
    .fetch_one(sqlx_pool)
    .await?;
    if existing.0 > 0 {
        return Ok(false);
    }
    let device_json = serde_json::json!({
        "Type": "Onvif",
        "Name": device_name,
        "Model": device_model,
        "IP": device_ip,
        "StreamURL": device_stream_url,
    });
    sqlx::query(
        r#"insert into mm_hardware_device(mm_device_guid, mm_device_json) values ($1, $2)"#,
    )
    .bind(uuid::Uuid::now_v7())
    .bind(device_json)
    .execute(sqlx_pool)
    .await?;
    Ok(true)
}
