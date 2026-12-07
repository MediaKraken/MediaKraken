use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use sqlx::postgres::PgRow;
use sqlx::types::Uuid;

pub async fn mk_lib_database_metadata_exists_person(
    sqlx_pool: &sqlx::PgPool,
    metadata_id: i32,
) -> Result<bool, sqlx::Error> {
    let row: (bool,) = sqlx::query_as(
        r#"select exists(select 1 from mm_metadata_person where mm_metadata_person_media_id = $1 limit 1) as found_record limit 1"#,
    )
    .bind(metadata_id)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

pub async fn mk_lib_database_metadata_person_count(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
) -> Result<i64, sqlx::Error> {
    if !search_value.is_empty() {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*) from mm_metadata_person where mm_metadata_person_name % $1"#,
        )
        .bind(search_value)
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    } else {
        let row: (i64,) = sqlx::query_as(r#"select count(*) from mm_metadata_person"#)
            .fetch_one(sqlx_pool)
            .await?;
        Ok(row.0)
    }
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaPersonList {
    pub mm_metadata_person_guid: uuid::Uuid,
    pub mm_metadata_person_name: String,
    pub mm_metadata_person_image: String,
    pub mm_metadata_person_profile: String,
}

pub async fn mk_lib_database_metadata_person_read(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetaPersonList>, sqlx::Error> {
    // TODO order by birth date
    // `mm_metadata_person_image` is a plain text path column (not jsonb),
    // so select it directly; COALESCE keeps the non-Option String fields
    // decodable when the column or the json key is NULL.
    if !search_value.is_empty() {
        sqlx::query_as(
            r#"select mm_metadata_person_guid,
            mm_metadata_person_name,
            COALESCE(mm_metadata_person_image, '') as mm_metadata_person_image,
            COALESCE(mm_metadata_person_meta_json->>'profile_path', '') as mm_metadata_person_profile
            from mm_metadata_person where mm_metadata_person_name % $1 offset $2 limit $3"#,
        )
        .bind(search_value)
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    } else {
        sqlx::query_as(
            r#"select mm_metadata_person_guid,
            mm_metadata_person_name,
            COALESCE(mm_metadata_person_image, '') as mm_metadata_person_image,
            COALESCE(mm_metadata_person_meta_json->>'profile_path', '') as mm_metadata_person_profile
            from mm_metadata_person order by LOWER(mm_metadata_person_name) offset $1 limit $2"#,
        )
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    }
}

pub async fn mk_lib_database_meta_person_detail(
    sqlx_pool: &sqlx::PgPool,
    person_uuid: String,
) -> Result<PgRow, sqlx::Error> {
    let row: PgRow = sqlx::query(
        r#"select mm_metadata_person_guid, mm_metadata_person_media_id, mm_metadata_person_meta_json, 
        mm_metadata_person_image, mm_metadata_person_name, 
        mm_metadata_person_meta_json->'profile_path' as mm_metadata_person_profile 
        from mm_metadata_person where mm_metadata_person_guid = $1"#,
    )
    .bind(person_uuid)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaPersonNameList {
    mm_metadata_person_id: uuid::Uuid,
    mm_metadata_person_person_media_id: String,
    mm_metadata_person_person_meta_json: String,
    mm_metadata_person_person_image: String,
    mm_metadata_person_person_name: String,
}

pub async fn mk_lib_database_meta_person_by_name(
    sqlx_pool: &sqlx::PgPool,
    person_name: String,
) -> Result<Vec<DBMetaPersonNameList>, sqlx::Error> {
    // The pre-rename `mm_metadata_person_person_*` columns do not exist;
    // select the real columns, cast to the String field types (the struct
    // predates the rename and is kept for callers of the old shape).
    let table_rows: Vec<DBMetaPersonNameList> = sqlx::query_as(
        r#"select mm_metadata_person_guid as mm_metadata_person_id,
         COALESCE(mm_metadata_person_media_id::text, '') as mm_metadata_person_person_media_id,
         COALESCE(mm_metadata_person_meta_json::text, '') as mm_metadata_person_person_meta_json,
         COALESCE(mm_metadata_person_image, '') as mm_metadata_person_person_image,
         mm_metadata_person_name as mm_metadata_person_person_name
         from mm_metadata_person where mm_metadata_person_name = $1"#,
    )
    .bind(person_name)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}

pub async fn mk_lib_database_metadata_person_insert(
    sqlx_pool: &sqlx::PgPool,
    uuid_id: Uuid,
    media_id: i32,
    person_json: &serde_json::Value,
    person_image_path: serde_json::Value,
) -> Result<Uuid, sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"insert into mm_metadata_person (mm_metadata_person_guid, mm_metadata_person_name, mm_metadata_person_media_id, mm_metadata_person_meta_json, mm_metadata_person_image) values ($1,$2,$3,$4,$5)"#,
    )
    .bind(uuid_id)
    .bind(person_json["name"].as_str().unwrap_or("").to_string())
    .bind(media_id)
    .bind(person_json)
    .bind(person_image_path)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(uuid_id)
}

pub async fn mk_lib_database_metadata_person_insert_cast_crew(
    _sqlx_pool: &sqlx::PgPool,
    _person_json: &serde_json::Value,
) {
    // for person_data in person_json {
    //     let person_id = person_data["id"];
    //     let person_name = person_data["name"];
    //     // TODO do an upsert instead
    //     if database::mk_lib_database_metadata_exists_person(sqlx_pool_rw, person_id).await.unwrap() == 0
    //     {
    //         let new_guid = Uuid::now_v7();
    //         // Shouldn't need to verify fetch doesn't exist as the person insert
    //         // is right below.  As then the next person record read will find
    //         // the inserted record.
    //         // insert download record for bio/info
    //         database::mk_lib_database_metadata_download_queue::mk_lib_database_metadata_download_queue_insert(
    //             sqlx_pool_rw,
    //             "themoviedb".to_string(),
    //             mk_lib_common_enum_media_type::DLMediaType::PERSON,
    //             new_guid,
    //             person_id,
    //             "Fetch".to_string(),
    //         ).await;
    //         // insert person record
    //         database::mk_lib_database_metadata_person_insert(sqlx_pool_rw,
    //                                                person_name,
    //                                                person_id,
    //                                                json!({}),
    //                                                json!({})).await;
    //     }
    // }
}
/// List movies whose cast credits include the given person, ordered by name.
/// Returns `Ok(None)` when the person record does not exist.
pub async fn mk_lib_database_metadata_person_as_seen_in(
    sqlx_pool: &sqlx::PgPool,
    person_guid: uuid::Uuid,
) -> Result<Option<Vec<PgRow>>, sqlx::Error> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"select mm_metadata_person_media_id from mm_metadata_person
        where mm_metadata_person_guid = $1"#,
    )
    .bind(person_guid)
    .fetch_optional(sqlx_pool)
    .await?;
    let Some((media_id,)) = row else {
        return Ok(None);
    };
    // TODO index the credits
    let cast_check = serde_json::json!([{"id": media_id}]);
    let rows: Vec<PgRow> = sqlx::query(
        r#"select mm_metadata_movie_guid, mm_metadata_movie_name,
        mm_metadata_movie_localimage_json->'Poster'
        from mm_metadata_movie
        where mm_metadata_movie_json->'credits'->'cast' @> $1
        order by LOWER(mm_metadata_movie_name)"#,
    )
    .bind(cast_check)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(Some(rows))
}

/// Count people matching the A-Z / digit / `#` filter.
///
/// `starts_with` is "", "#", or a single ASCII letter/digit (any case);
/// `first_char` is the lower-cased value of the letter/digit branch. The
/// letter/digit branch is an equality on
/// `left(lower(coalesce(mm_metadata_person_name, '')), 1)`, which is indexed
/// by `mm_metadata_person_idx_name_first`; equality stays exact under any
/// database collation.
pub async fn mk_lib_database_metadata_person_filter_count(
    sqlx_pool: &sqlx::PgPool,
    starts_with: &str,
    first_char: &str,
) -> Result<i64, sqlx::Error> {
    let count: i64 = sqlx::query_scalar(
        r#"select count(*)::bigint
           from mm_metadata_person
           where (
              $1 = ''
              or (
                  $1 = '#'
                  and left(lower(coalesce(mm_metadata_person_name, '')), 1) !~ '^[a-z0-9]'
              )
              or (
                  $1 <> '#'
                  and left(lower(coalesce(mm_metadata_person_name, '')), 1) = $2
              )
           )"#,
    )
    .bind(starts_with)
    .bind(first_char)
    .fetch_one(sqlx_pool)
    .await?;
    Ok(count)
}

/// One row of the A-Z / digit / `#` filtered person list.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaPersonFilterList {
    pub mm_metadata_person_guid: uuid::Uuid,
    pub mm_metadata_person_name: String,
    pub mm_metadata_person_image: Option<String>,
}

/// Read people matching the A-Z / digit / `#` filter, name ordered,
/// paginated.
pub async fn mk_lib_database_metadata_person_filter_read(
    sqlx_pool: &sqlx::PgPool,
    starts_with: &str,
    first_char: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetaPersonFilterList>, sqlx::Error> {
    sqlx::query_as(
        r#"select mm_metadata_person_guid,
           coalesce(mm_metadata_person_name, '') as mm_metadata_person_name,
           mm_metadata_person_image
           from mm_metadata_person
           where (
              $1 = ''
              or (
                  $1 = '#'
                  and left(lower(coalesce(mm_metadata_person_name, '')), 1) !~ '^[a-z0-9]'
              )
              or (
                  $1 <> '#'
                  and left(lower(coalesce(mm_metadata_person_name, '')), 1) = $2
              )
           )
           order by mm_metadata_person_name asc
           limit $3 offset $4"#,
    )
    .bind(starts_with)
    .bind(first_char)
    .bind(limit)
    .bind(offset)
    .fetch_all(sqlx_pool)
    .await
}

/// Person detail: metadata json (empty object when NULL), the display name
/// and the raw image column. `mm_metadata_person_image` is a text column
/// (JSON when present), so the jsonb `->>` operator cannot be used on it;
/// the caller parses it.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaPersonDetail {
    pub mm_metadata_person_meta_json: serde_json::Value,
    pub person_name: String,
    pub mm_metadata_person_image: Option<String>,
}

pub async fn mk_lib_database_metadata_person_detail_by_guid(
    sqlx_pool: &sqlx::PgPool,
    guid: Uuid,
) -> Result<Option<DBMetaPersonDetail>, sqlx::Error> {
    sqlx::query_as(
        r#"select coalesce(mm_metadata_person_meta_json, '{}'::jsonb) as mm_metadata_person_meta_json,
           COALESCE(mm_metadata_person_name, '') as person_name,
           mm_metadata_person_image
           from mm_metadata_person
           where mm_metadata_person_guid = $1"#,
    )
    .bind(guid)
    .fetch_optional(sqlx_pool)
    .await
}

/// Person guids for the given `mm_metadata_person_media_id` values (cast and
/// crew entries reference people by that id).
pub async fn mk_lib_database_metadata_person_by_media_ids(
    sqlx_pool: &sqlx::PgPool,
    media_ids: Vec<i32>,
) -> Result<Vec<(i32, Uuid)>, sqlx::Error> {
    sqlx::query_as(
        r#"select mm_metadata_person_media_id, mm_metadata_person_guid
           from mm_metadata_person
           where mm_metadata_person_media_id = any($1)"#,
    )
    .bind(media_ids)
    .fetch_all(sqlx_pool)
    .await
}
