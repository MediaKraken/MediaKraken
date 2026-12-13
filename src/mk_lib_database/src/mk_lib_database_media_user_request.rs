use chrono::prelude::*;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use sqlx::types::Uuid;

/// One grouped media-request row for the admin summary: every request for
/// a single (type, metadata) title, the users who requested it, and the
/// first/last request times. `mm_metadata_movie_name` is populated only
/// for movie-type rows (the join in `..._read_all` matches movie guids);
/// other types fall back to the guid in the UI.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaUserRequestSummary {
    pub mm_media_type_enum: i32,
    pub mm_media_type_metadata: Uuid,
    pub mm_media_requests_count: i64,
    pub mm_media_requests_users: String,
    pub mm_media_requests_first: DateTime<Utc>,
    pub mm_media_requests_last: DateTime<Utc>,
    pub mm_metadata_movie_name: Option<String>,
}

/// Insert one media request. The guid (UUIDv7) and timestamp default in
/// the database, so only the trio is bound. Returns whether a row was
/// inserted: the unique index on (user, type, metadata) plus
/// `on conflict do nothing` make a repeated request for the same title a
/// no-op, which is what enforces "a user can only request the same movie
/// once" at the database level.
pub async fn mk_lib_database_media_user_request_insert(
    sqlx_pool: &sqlx::PgPool,
    user_id: i64,
    media_type_enum: i32,
    media_type_metadata: Uuid,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        r#"insert into mm_media_user_requests
               (mm_media_requests_user, mm_media_type_enum, mm_media_type_metadata)
           values ($1, $2, $3)
           on conflict (mm_media_requests_user, mm_media_type_enum, mm_media_type_metadata)
           do nothing"#,
    )
    .bind(user_id)
    .bind(media_type_enum)
    .bind(media_type_metadata)
    .execute(sqlx_pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Remove one media request; returns the number of rows deleted. Zero
/// means the user had not requested it — callers should treat that as
/// success, the end state is identical.
pub async fn mk_lib_database_media_user_request_delete(
    sqlx_pool: &sqlx::PgPool,
    user_id: i64,
    media_type_enum: i32,
    media_type_metadata: Uuid,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        r#"delete from mm_media_user_requests
           where mm_media_requests_user = $1
             and mm_media_type_enum = $2
             and mm_media_type_metadata = $3"#,
    )
    .bind(user_id)
    .bind(media_type_enum)
    .bind(media_type_metadata)
    .execute(sqlx_pool)
    .await?;
    Ok(result.rows_affected())
}

/// Remove every request for one (type, metadata) title — the admin
/// summary page deletes per grouped row, so one click clears the whole
/// title. Returns the number of rows deleted.
pub async fn mk_lib_database_media_user_request_delete_title(
    sqlx_pool: &sqlx::PgPool,
    media_type_enum: i32,
    media_type_metadata: Uuid,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        r#"delete from mm_media_user_requests
           where mm_media_type_enum = $1
             and mm_media_type_metadata = $2"#,
    )
    .bind(media_type_enum)
    .bind(media_type_metadata)
    .execute(sqlx_pool)
    .await?;
    Ok(result.rows_affected())
}

/// The metadata guids the user has requested of one media type — used to
/// mark requested titles on list pages with a single query instead of one
/// lookup per row.
pub async fn mk_lib_database_media_user_request_guids_for_user(
    sqlx_pool: &sqlx::PgPool,
    user_id: i64,
    media_type_enum: i32,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let rows: Vec<(Uuid,)> = sqlx::query_as(
        r#"select mm_media_type_metadata
           from mm_media_user_requests
           where mm_media_requests_user = $1
             and mm_media_type_enum = $2"#,
    )
    .bind(user_id)
    .bind(media_type_enum)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(rows.into_iter().map(|row| row.0).collect())
}

/// Every request grouped by (type, metadata), most-requested titles
/// first, with the requesting users and the first/last request times.
/// Movie names are joined in for movie-type rows via `DLMediaType::MOVIE`;
/// rows of other types carry `mm_metadata_movie_name = None`.
pub async fn mk_lib_database_media_user_request_read_all(
    sqlx_pool: &sqlx::PgPool,
) -> Result<Vec<DBMediaUserRequestSummary>, sqlx::Error> {
    let table_rows: Vec<DBMediaUserRequestSummary> = sqlx::query_as(
        r#"select r.mm_media_type_enum,
                  r.mm_media_type_metadata,
                  count(*) as mm_media_requests_count,
                  string_agg(distinct u.username, ', ' order by u.username) as mm_media_requests_users,
                  min(r.mm_media_requests_timestamp) as mm_media_requests_first,
                  max(r.mm_media_requests_timestamp) as mm_media_requests_last,
                  max(m.mm_metadata_movie_name) as mm_metadata_movie_name
           from mm_media_user_requests r
           join mm_axum_users u on u.id = r.mm_media_requests_user
           left join mm_metadata_movie m
             on m.mm_metadata_movie_guid = r.mm_media_type_metadata
            and r.mm_media_type_enum = $1
           group by r.mm_media_type_enum, r.mm_media_type_metadata
           order by mm_media_requests_count desc, mm_media_requests_last desc"#,
    )
    .bind(mk_lib_common::mk_lib_common_enum_media_type::DLMediaType::MOVIE as i32)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}
