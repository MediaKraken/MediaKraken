use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use sqlx::postgres::PgRow;
use sqlx::types::Uuid;

pub async fn mk_lib_database_metadata_exists_collection(
    sqlx_pool: &sqlx::PgPool,
    metadata_id: i32,
) -> Result<bool, sqlx::Error> {
    let row: (bool,) = sqlx::query_as(
        r#"select exists(
            select 1 from mm_metadata_collection
            where (mm_metadata_collection_json->>'id')::int = $1
            limit 1
        ) as found_record limit 1"#,
    )
    .bind(metadata_id)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

pub async fn mk_lib_database_metadata_collection_count(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
) -> Result<i64, sqlx::Error> {
    if !search_value.is_empty() {
        // The name column is jsonb (`{"name": ...}` or a scalar); search the
        // extracted display name with pg_trgm `%` (the pgroonga `&@`
        // operator is gone from the stack).
        let sql = format!(
            r#"select count(*) from mm_metadata_collection
            where ({name}) % $1"#,
            name = COLLECTION_DISPLAY_NAME_SQL,
        );
        let row: (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(search_value)
            .fetch_one(sqlx_pool)
            .await?;
        Ok(row.0)
    } else {
        let row: (i64,) = sqlx::query_as(r#"select count(*) from mm_metadata_collection"#)
            .fetch_one(sqlx_pool)
            .await?;
        Ok(row.0)
    }
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaCollectionList {
    pub mm_metadata_collection_guid: uuid::Uuid,
    pub mm_metadata_collection_name: String,
    pub mm_metadata_collection_imagelocal_json: serde_json::Value,
}

pub async fn mk_lib_database_metadata_collection_read(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetaCollectionList>, sqlx::Error> {
    if !search_value.is_empty() {
        let sql = format!(
            r#"select mm_metadata_collection_guid,
            {name} as mm_metadata_collection_name,
            mm_metadata_collection_imagelocal as mm_metadata_collection_imagelocal_json
            from mm_metadata_collection
            where mm_metadata_collection_guid in (
                select mm_metadata_collection_guid
                from mm_metadata_collection
                where ({name}) % $1
                offset $2 limit $3
            )"#,
            name = COLLECTION_DISPLAY_NAME_SQL,
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(search_value)
            .bind(offset)
            .bind(limit)
            .fetch_all(sqlx_pool)
            .await
    } else {
        let sql = format!(
            r#"select mm_metadata_collection_guid,
            {name} as mm_metadata_collection_name,
            mm_metadata_collection_imagelocal as mm_metadata_collection_imagelocal_json
            from mm_metadata_collection
            where mm_metadata_collection_guid in (
                select mm_metadata_collection_guid
                from mm_metadata_collection
                order by ({name})
                offset $1 limit $2
            )"#,
            name = COLLECTION_DISPLAY_NAME_SQL,
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(offset)
            .bind(limit)
            .fetch_all(sqlx_pool)
            .await
    }
}

pub async fn mk_lib_database_meta_collection_detail(
    sqlx_pool: &sqlx::PgPool,
    collection_uuid: String,
) -> Result<PgRow, sqlx::Error> {
    let row: PgRow = sqlx::query(
        r#"select mm_metadata_collection_json,
        mm_metadata_collection_imagelocal from mm_metadata_collection
        where mm_metadata_collection_guid = $1"#,
    )
    .bind(collection_uuid)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaCollectionByNameList {
    mm_metadata_guid: uuid::Uuid,
    mm_metadata_json: serde_json::Value,
}

pub async fn mk_lib_database_meta_collection_by_name(
    sqlx_pool: &sqlx::PgPool,
    collection_name: String,
) -> Result<Vec<DBMetaCollectionByNameList>, sqlx::Error> {
    // Movies whose TMDB json links them to the named collection. The
    // original predicate ignored the bound name and compared the jsonb
    // extraction to a text literal (no such operator); match on the
    // collection's `name` field instead.
    let table_rows: Vec<DBMetaCollectionByNameList> = sqlx::query_as(
        r#"select mm_metadata_movie_guid as mm_metadata_guid,
         mm_metadata_movie_json as mm_metadata_json
         from mm_metadata_movie
         where mm_metadata_movie_json->'belongs_to_collection'->>'name' = $1
         order by mm_metadata_movie_json->'belongs_to_collection'->>'name'"#,
    )
    .bind(collection_name)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}

pub async fn mk_lib_database_metadata_collection_guid_by_name(
    sqlx_pool: &sqlx::PgPool,
    collection_name: String,
) -> Result<uuid::Uuid, sqlx::Error> {
    let row: (uuid::Uuid,) = sqlx::query_as(
        r#"select mm_metadata_collection_guid
        from mm_metadata_collection
        where mm_metadata_collection_name->>'name' = $1"#,
    )
    .bind(collection_name)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

pub async fn mk_lib_database_metadata_collection_guid_by_tmdb(
    sqlx_pool: &sqlx::PgPool,
    tmdb_id: String,
) -> Result<uuid::Uuid, sqlx::Error> {
    let row: (uuid::Uuid,) = sqlx::query_as(
        r#"select mm_metadata_collection_guid from mm_metadata_collection
        where mm_metadata_collection_json->>'id' = $1"#,
    )
    .bind(tmdb_id)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

pub async fn mk_lib_database_meta_collection_insert(
    sqlx_pool: &sqlx::PgPool,
    collection_name: String,
    guid_json: serde_json::Value,
    metadata_json: serde_json::Value,
    local_image_json: serde_json::Value,
) -> Result<Uuid, sqlx::Error> {
    let new_guid = uuid::Uuid::now_v7();
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"insert into mm_metadata_collection (
        mm_metadata_collection_guid,
        mm_metadata_collection_name,
        mm_metadata_collection_media_ids,
        mm_metadata_collection_json,
        mm_metadata_collection_imagelocal
        ) values ($1,$2,$3,$4,$5)"#,
    )
    .bind(new_guid)
    // The name column is jsonb; sync writes `{"name": ...}` (see
    // COLLECTION_DISPLAY_NAME_SQL), so store the same shape.
    .bind(serde_json::json!({ "name": collection_name }))
    .bind(guid_json)
    .bind(metadata_json)
    .bind(local_image_json)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(new_guid)
}

/// The display name extracted from the jsonb `mm_metadata_collection_name`
/// column: the sync writes an object (`{"name": ...}`), so prefer
/// `->>'name'`, falling back to `#>> '{}'` so a scalar-string row still
/// yields its unquoted value; a NULL name becomes `''`.
const COLLECTION_DISPLAY_NAME_SQL: &str = "case
    when jsonb_typeof(mm_metadata_collection_name) = 'object'
    then coalesce(mm_metadata_collection_name->>'name', '')
    else coalesce(mm_metadata_collection_name #>> '{}', '')
end";

/// Count collections matching the A-Z / digit / `#` filter.
///
/// `starts_with` is "", "#", or a single ASCII letter/digit (any case);
/// `first_char` is the lower-cased value of the letter/digit branch. The
/// letter/digit branch is an equality on the first character of the
/// lowercased display name, which stays exact under any database
/// collation. `mm_metadata_collection` is a small table, so a plain
/// scan is fine and no index is added.
pub async fn mk_lib_database_metadata_collection_filter_count(
    sqlx_pool: &sqlx::PgPool,
    starts_with: &str,
    first_char: &str,
) -> Result<i64, sqlx::Error> {
    let sql = format!(
        r#"select count(*)::bigint
           from mm_metadata_collection
           where (
              $1 = ''
              or (
                  $1 = '#'
                  and left(lower({name}), 1) !~ '^[a-z0-9]'
              )
              or (
                  $1 <> '#'
                  and left(lower({name}), 1) = $2
              )
           )"#,
        name = COLLECTION_DISPLAY_NAME_SQL,
    );
    let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(starts_with)
        .bind(first_char)
        .fetch_one(sqlx_pool)
        .await?;
    Ok(count)
}

/// One row of the A-Z / digit / `#` filtered collection list. The name is
/// the extracted display name; the image data is the full
/// `mm_metadata_collection_imagelocal` jsonb, aliased to the
/// `mm_metadata_collection_imagelocal_json` column name the templates read.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaCollectionFilterList {
    pub mm_metadata_collection_guid: uuid::Uuid,
    pub mm_metadata_collection_name: String,
    pub mm_metadata_collection_imagelocal_json: serde_json::Value,
}

/// Read collections matching the A-Z / digit / `#` filter, name ordered,
/// paginated.
pub async fn mk_lib_database_metadata_collection_filter_read(
    sqlx_pool: &sqlx::PgPool,
    starts_with: &str,
    first_char: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetaCollectionFilterList>, sqlx::Error> {
    let sql = format!(
        r#"select mm_metadata_collection_guid,
           {name} as mm_metadata_collection_name,
           mm_metadata_collection_imagelocal as mm_metadata_collection_imagelocal_json
           from mm_metadata_collection
           where (
              $1 = ''
              or (
                  $1 = '#'
                  and left(lower({name}), 1) !~ '^[a-z0-9]'
              )
              or (
                  $1 <> '#'
                  and left(lower({name}), 1) = $2
              )
           )
           order by mm_metadata_collection_name asc
           limit $3 offset $4"#,
        name = COLLECTION_DISPLAY_NAME_SQL,
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(starts_with)
        .bind(first_char)
        .bind(limit)
        .bind(offset)
        .fetch_all(sqlx_pool)
        .await
}

/// Collection detail: the full metadata json plus the poster cover path.
/// The cover comes from the `mm_metadata_collection_imagelocal` column
/// (the list query aliases it to `..._imagelocal_json` for its struct).
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaCollectionDetail {
    pub mm_metadata_collection_json: serde_json::Value,
    pub cover_path: String,
}

pub async fn mk_lib_database_metadata_collection_detail_by_guid(
    sqlx_pool: &sqlx::PgPool,
    guid: Uuid,
) -> Result<Option<DBMetaCollectionDetail>, sqlx::Error> {
    sqlx::query_as(
        r#"select mm_metadata_collection_json,
           COALESCE(mm_metadata_collection_imagelocal->>'Poster',
                    mm_metadata_collection_imagelocal->'Images'->>'Poster', '') as cover_path
           from mm_metadata_collection
           where mm_metadata_collection_guid = $1"#,
    )
    .bind(guid)
    .fetch_optional(sqlx_pool)
    .await
}
