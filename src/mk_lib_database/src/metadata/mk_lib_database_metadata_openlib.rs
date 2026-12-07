use serde::{Deserialize, Serialize};
use sqlx::FromRow;

// The OpenLibrary mirror tables carry the legacy dump columns
// (`type`, `key`, `revision`, `last_modified`, `data`); the
// `mm_openlib_*_id` / `mm_openlib_*_json` columns referenced by earlier
// revisions of this module were never created. `key` holds the OpenLibrary
// key (e.g. `/works/OL123W`) and `data` the full record json.

/// Author record json by OpenLibrary author key.
pub async fn mk_lib_database_metadata_openlib_author_detail(
    sqlx_pool: &sqlx::PgPool,
    author_id: String,
) -> Result<serde_json::Value, sqlx::Error> {
    let row: (serde_json::Value,) =
        sqlx::query_as(r#"select data from mm_openlib_author where key = $1"#)
            .bind(author_id)
            .fetch_one(sqlx_pool)
            .await?;
    Ok(row.0)
}

/// Edition record json by OpenLibrary edition key.
pub async fn mk_lib_database_metadata_openlib_edition_detail(
    sqlx_pool: &sqlx::PgPool,
    edition_id: String,
) -> Result<serde_json::Value, sqlx::Error> {
    let row: (serde_json::Value,) =
        sqlx::query_as(r#"select data from mm_openlib_edition where key = $1"#)
            .bind(edition_id)
            .fetch_one(sqlx_pool)
            .await?;
    Ok(row.0)
}

/// Work record json by OpenLibrary work key.
pub async fn mk_lib_database_metadata_openlib_work_detail(
    sqlx_pool: &sqlx::PgPool,
    work_id: String,
) -> Result<serde_json::Value, sqlx::Error> {
    let row: (serde_json::Value,) =
        sqlx::query_as(r#"select data from mm_openlib_work where key = $1"#)
            .bind(work_id)
            .fetch_one(sqlx_pool)
            .await?;
    Ok(row.0)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaOpenLibWorkList {
    pub mm_openlib_work_id: String,
    pub mm_openlib_work_name: String,
}

pub async fn mk_lib_database_metadata_openlib_work_read(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetaOpenLibWorkList>, sqlx::Error> {
    // TODO sort by release date
    // Search the work title inside the record json; order by the OpenLibrary
    // key (ordering by the whole `data` jsonb document was meaningless).
    if !search_value.is_empty() {
        sqlx::query_as(
            r#"select key as mm_openlib_work_id,
            coalesce(data->>'title', '') as mm_openlib_work_name
            from mm_openlib_work
            where data->>'title' % $1
            order by key
            offset $2 limit $3"#,
        )
        .bind(search_value)
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    } else {
        sqlx::query_as(
            r#"select key as mm_openlib_work_id,
            coalesce(data->>'title', '') as mm_openlib_work_name
            from mm_openlib_work
            order by key
            offset $1 limit $2"#,
        )
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    }
}

pub async fn mk_lib_database_metadata_openlib_work_count(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
) -> Result<i64, sqlx::Error> {
    if !search_value.is_empty() {
        let row: (i64,) =
            sqlx::query_as(r#"select count(*) from mm_openlib_work where data->>'title' % $1"#)
                .bind(search_value)
                .fetch_one(sqlx_pool)
                .await?;
        Ok(row.0)
    } else {
        let row: (i64,) = sqlx::query_as(r#"select count(*) from mm_openlib_work"#)
            .fetch_one(sqlx_pool)
            .await?;
        Ok(row.0)
    }
}

/// OpenLibrary work key for the edition carrying the given ISBN(s). Works
/// carry no ISBN themselves (editions do), so resolve through the edition
/// mirror's `works` link. Returns the work key (e.g. `/works/OL123W`) —
/// the legacy `uuid` return type could never hold one.
pub async fn mk_lib_database_metadata_openlib_work_id_by_isbn(
    sqlx_pool: &sqlx::PgPool,
    isbn: String,
    isbn13: String,
) -> Result<String, sqlx::Error> {
    let row: (String,) = sqlx::query_as(
        r#"select e.data->'works'->0->>'key'
        from mm_openlib_edition e
        where e.data->'isbn_10' @> jsonb_build_array($1)
           or e.data->'isbn_13' @> jsonb_build_array($2)
        limit 1"#,
    )
    .bind(isbn)
    .bind(isbn13)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

/// Upsert an author record.
///
/// The mirror table has no unique constraint on `key` (only a plain btree
/// index), so `ON CONFLICT` cannot be used; update first and insert when no
/// row matched. `type`/`revision` are left NULL — the callers only carry the
/// record json, and the legacy bulk importer fills them from its own COPY.
pub async fn mk_lib_database_metadata_openlib_author_upsert(
    sqlx_pool: &sqlx::PgPool,
    author_id: &str,
    json_data: &str,
) -> Result<(), sqlx::Error> {
    let json_json: serde_json::Value =
        serde_json::from_str(json_data).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
    let mut transaction = sqlx_pool.begin().await?;
    let updated = sqlx::query(
        r#"update mm_openlib_author set data = $2, last_modified = now() where key = $1"#,
    )
    .bind(author_id)
    .bind(&json_json)
    .execute(&mut *transaction)
    .await?;
    if updated.rows_affected() == 0 {
        sqlx::query(
            r#"insert into mm_openlib_author (key, last_modified, data) values ($1, now(), $2)"#,
        )
        .bind(author_id)
        .bind(&json_json)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(())
}

/// Upsert an edition record. See
/// [`mk_lib_database_metadata_openlib_author_upsert`] for the no-unique-key
/// pattern.
pub async fn mk_lib_database_metadata_openlib_edition_upsert(
    sqlx_pool: &sqlx::PgPool,
    edition_id: &str,
    json_data: &str,
) -> Result<(), sqlx::Error> {
    let json_json: serde_json::Value =
        serde_json::from_str(json_data).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
    let mut transaction = sqlx_pool.begin().await?;
    let updated = sqlx::query(
        r#"update mm_openlib_edition set data = $2, last_modified = now() where key = $1"#,
    )
    .bind(edition_id)
    .bind(&json_json)
    .execute(&mut *transaction)
    .await?;
    if updated.rows_affected() == 0 {
        sqlx::query(
            r#"insert into mm_openlib_edition (key, last_modified, data) values ($1, now(), $2)"#,
        )
        .bind(edition_id)
        .bind(&json_json)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(())
}

/// NOTE: non-functional against the live schema — the `mm_openlib_rating`
/// table does not exist (OpenLibrary ratings are not fetched into the
/// mirror). Kept for when that data model lands.
pub async fn mk_lib_database_metadata_openlib_rating_upsert(
    sqlx_pool: &sqlx::PgPool,
    rating_id: &str,
    json_data: &str,
) -> Result<(), sqlx::Error> {
    let _ = (sqlx_pool, rating_id, json_data);
    Err(sqlx::Error::Protocol(
        "mm_openlib_rating table does not exist".to_string(),
    ))
}

/// Upsert a work record. See
/// [`mk_lib_database_metadata_openlib_author_upsert`] for the no-unique-key
/// pattern.
pub async fn mk_lib_database_metadata_openlib_work_upsert(
    sqlx_pool: &sqlx::PgPool,
    work_id: &str,
    json_data: &str,
) -> Result<(), sqlx::Error> {
    let json_json: serde_json::Value =
        serde_json::from_str(json_data).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
    let mut transaction = sqlx_pool.begin().await?;
    let updated = sqlx::query(
        r#"update mm_openlib_work set data = $2, last_modified = now() where key = $1"#,
    )
    .bind(work_id)
    .bind(&json_json)
    .execute(&mut *transaction)
    .await?;
    if updated.rows_affected() == 0 {
        sqlx::query(
            r#"insert into mm_openlib_work (key, last_modified, data) values ($1, now(), $2)"#,
        )
        .bind(work_id)
        .bind(&json_json)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(())
}

pub async fn mk_lib_database_metadata_openlib_work_id_by_name(
    sqlx_pool: &sqlx::PgPool,
    work_name: String,
) -> Result<String, sqlx::Error> {
    // TODO can be more than one by name
    // TODO sort by release date
    let row: (String,) =
        sqlx::query_as(r#"select key from mm_openlib_work where data->>'title' = $1 limit 1"#)
            .bind(work_name)
            .fetch_one(sqlx_pool)
            .await?;
    Ok(row.0)
}

/// One row of the live `mm_openlib_work` legacy OpenLibrary mirror.
///
/// The live table carries the legacy columns (`key`, `data`); the
/// `mm_openlib_work_id`/`mm_openlib_work_json` columns the other openlib
/// functions reference were never created because the table pre-existed the
/// `CREATE TABLE IF NOT EXISTS` migration.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBOpenLibraryWorkLegacy {
    pub mm_openlib_work_id: String,
    pub mm_openlib_work_json: serde_json::Value,
}

/// Browse the legacy OpenLibrary work mirror, paginated, ordered
/// alphabetically by unaccented lowercased title with `key` as a
/// deterministic tiebreaker (works without a title sort last, by key).
/// The ORDER BY matches the `mm_openlib_work_title_sort_idx` composite
/// btree index expression exactly (migration v91) so the index supplies
/// the ordering without a sort step.
pub async fn mk_lib_database_metadata_openlib_legacy_browse(
    sqlx_pool: &sqlx::PgPool,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBOpenLibraryWorkLegacy>, sqlx::Error> {
    sqlx::query_as(
        r#"select key as mm_openlib_work_id,
           coalesce(data, '{}'::jsonb) as mm_openlib_work_json
           from mm_openlib_work
           order by lower(public.immutable_unaccent('unaccent'::regdictionary, data->>'title')), key
           offset $1 limit $2"#,
    )
    .bind(offset)
    .bind(limit)
    .fetch_all(sqlx_pool)
    .await
}

/// Total number of rows in the legacy OpenLibrary work mirror.
pub async fn mk_lib_database_metadata_openlib_legacy_count(
    sqlx_pool: &sqlx::PgPool,
) -> Result<i64, sqlx::Error> {
    let count: i64 = sqlx::query_scalar("select count(*) from mm_openlib_work")
        .fetch_one(sqlx_pool)
        .await?;
    Ok(count)
}

/// One legacy OpenLibrary work row by `key`.
pub async fn mk_lib_database_metadata_openlib_legacy_by_key(
    sqlx_pool: &sqlx::PgPool,
    key: &str,
) -> Result<Option<DBOpenLibraryWorkLegacy>, sqlx::Error> {
    sqlx::query_as(
        r#"select key as mm_openlib_work_id,
           coalesce(data, '{}'::jsonb) as mm_openlib_work_json
           from mm_openlib_work
           where key = $1"#,
    )
    .bind(key)
    .fetch_optional(sqlx_pool)
    .await
}
