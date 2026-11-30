use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaBookList {
    pub mm_metadata_book_guid: uuid::Uuid,
    pub mm_metadata_book_name: String,
    pub mm_metadata_book_cover: String,
}

pub async fn mk_lib_database_media_book_read(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMediaBookList>, sqlx::Error> {
    if !search_value.is_empty() {
        sqlx::query_as(
            r#"select mm_metadata_book_guid, mm_metadata_book_name
            from mm_metadata_book, mm_media
            where mm_media_metadata_guid = mm_metadata_book_guid
            and mm_metadata_book_name % $1
            order by LOWER(mm_metadata_book_name)
            offset $2 limit $3"#,
        )
        .bind(search_value)
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    } else {
        sqlx::query_as(
            r#"select mm_metadata_book_guid, mm_metadata_book_name
            from mm_metadata_book, mm_media
            where mm_media_metadata_guid = mm_metadata_book_guid
            order by LOWER(mm_metadata_book_name)
            offset $1 limit $2"#,
        )
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    }
}

pub async fn mk_lib_database_media_book_count(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
) -> Result<i64, sqlx::Error> {
    if !search_value.is_empty() {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*) from mm_metadata_book,
            mm_media
            where mm_media_metadata_guid = mm_metadata_book_guid
            and mm_metadata_book_name % $1"#,
        )
        .bind(search_value)
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    } else {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*) from mm_metadata_book,
            mm_media
            where mm_media_metadata_guid = mm_metadata_book_guid"#,
        )
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    }
}

/// Read the book metadata titles that have local media, name ordered,
/// paginated. The cover is the local poster path prefixed with
/// `/metadata`; `''` means no cover.
///
/// The pre-existing `mk_lib_database_media_book_read` does not select the
/// cover column and searches with the pgroonga operator, so it cannot be
/// used for the media book list.
pub async fn mk_lib_database_media_book_list(
    sqlx_pool: &sqlx::PgPool,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMediaBookList>, sqlx::Error> {
    sqlx::query_as(
        r#"select b.mm_metadata_book_guid,
           b.mm_metadata_book_name,
           CASE WHEN COALESCE(b.mm_metadata_book_localimage->>'Poster',
                             b.mm_metadata_book_localimage->'Images'->>'Poster', '') = ''
                THEN ''
                ELSE '/metadata' || COALESCE(b.mm_metadata_book_localimage->>'Poster',
                                             b.mm_metadata_book_localimage->'Images'->>'Poster')
           END as mm_metadata_book_cover
           from mm_metadata_book b, mm_media m
           where m.mm_media_metadata_guid = b.mm_metadata_book_guid
           order by LOWER(b.mm_metadata_book_name)
           offset $1 limit $2"#,
    )
    .bind(offset)
    .bind(limit)
    .fetch_all(sqlx_pool)
    .await
}
