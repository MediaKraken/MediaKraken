use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMUsageMovieList {
    pub mm_metadata_name: String,
    pub mm_metadata_times: i64,
}

/// Top 10 movies by watched users.
///
/// The legacy `mm_metadata_user_json->'Watched'->'Times'` play-count model
/// does not exist in the live schema (nor does any writer for a "Times"
/// counter); the closest real metric is the number of users who marked the
/// title watched in `mm_metadata_user_status`.
pub async fn mk_lib_database_usage_top10_movie(
    sqlx_pool: &sqlx::PgPool,
) -> Result<Vec<DBMUsageMovieList>, sqlx::Error> {
    let table_rows: Vec<DBMUsageMovieList> = sqlx::query_as(
        r#"select COALESCE(m.mm_metadata_movie_name, '') as mm_metadata_name,
         count(*) as mm_metadata_times
         from mm_metadata_movie m
         join mm_metadata_user_status s
           on s.mm_status_type_movie = m.mm_metadata_movie_guid
         where COALESCE((s.mm_status_user_json->>'watched')::boolean, false)
         group by m.mm_metadata_movie_guid, m.mm_metadata_movie_name
         order by mm_metadata_times desc
         limit 10"#,
    )
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBUsageTVList {
    mm_metadata_tvshow_name: String,
    mm_metadata_times: i64,
}

/// Top 10 TV shows by watched users. See
/// [`mk_lib_database_usage_top10_movie`] for the metric note.
pub async fn mk_lib_database_usage_top10_tv(
    sqlx_pool: &sqlx::PgPool,
) -> Result<Vec<DBUsageTVList>, sqlx::Error> {
    let table_rows: Vec<DBUsageTVList> = sqlx::query_as(
        r#"select COALESCE(t.mm_metadata_tvshow_name, '') as mm_metadata_tvshow_name,
         count(*) as mm_metadata_times
         from mm_metadata_tvshow t
         join mm_metadata_user_status s
           on s.mm_status_type_tvshow = t.mm_metadata_tvshow_guid
         where COALESCE((s.mm_status_user_json->>'watched')::boolean, false)
         group by t.mm_metadata_tvshow_guid, t.mm_metadata_tvshow_name
         order by mm_metadata_times desc
         limit 10"#,
    )
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBUsageAllTimeList {
    mm_review_guid: uuid::Uuid,
    mm_review_json: serde_json::Value,
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBUsageTVEpisodeList {
    mm_review_guid: uuid::Uuid,
    mm_review_json: serde_json::Value,
}

/*
// Not ported: both Python originals are `select 1 limit 10` stubs whose result
// does not match DBUsageAllTimeList / DBUsageTVEpisodeList (mm_review_* columns).
// Port once the Python stubs contain real SQL.

// TODO port query
pub async fn db_usage_top10_alltime(self):
    """
     Top 10 of all time
     """
    return await db_conn.fetch('select 1 limit 10')


// TODO port query
pub async fn db_usage_top10_tv_episode(self):
    """
     Top 10 TV episode
     """
    return await db_conn.fetch('select 1 limit 10')

*/
