use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetadataGenreCountList {
    pub genre: String,
    pub mm_count: i64,
}

pub async fn mk_lib_database_metadata_genre_count_read(
    sqlx_pool: &sqlx::PgPool,
) -> Result<Vec<DBMetadataGenreCountList>, sqlx::Error> {
    let table_rows: Vec<DBMetadataGenreCountList> = sqlx::query_as(
        r#"select jsonb_array_elements_text(mm_metadata_movie_json->'genres') as genre,
         count(*) as mm_count
         from mm_metadata_movie
         group by genre
         order by genre"#,
    )
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetadataGenreList {
    genre: String,
}

pub async fn mk_lib_database_metadata_genre_read(
    sqlx_pool: &sqlx::PgPool,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetadataGenreList>, sqlx::Error> {
    let table_rows: Vec<DBMetadataGenreList> = sqlx::query_as(
        r#"select distinct jsonb_array_elements_text(mm_metadata_movie_json->'genres') as genre
         from mm_metadata_movie
         order by genre
         offset $1 limit $2"#,
    )
    .bind(offset)
    .bind(limit)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(table_rows)
}

pub async fn mk_lib_database_metadata_genre_count(
    sqlx_pool: &sqlx::PgPool,
) -> Result<i64, sqlx::Error> {
    // Count the distinct genres (the original fetched a single row of a
    // multi-row text result into an i64, which could never decode).
    let row: (i64,) = sqlx::query_as(
        r#"select count(*) from (
             select distinct jsonb_array_elements_text(mm_metadata_movie_json->'genres') as genre
             from mm_metadata_movie
           ) as genres"#,
    )
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row.0)
}

/// Lookup a movie metadata guid by name (and release year, when given).
///
/// Name matching goes through `mediakraken.mm_title_normalize` on both
/// sides (version 99 generated columns): case, a leading "the", accents,
/// quotes/apostrophes, hyphens and "&"/"and" differences all fold away
/// before the comparison, so "The Matrix" matches "Matrix" and
/// "Schindler’s List" matches "Schindlers List". With a year, matches on
/// `name` or `original_title` against the `release_date` year plus/minus
/// 3 years. Returns the first match.
pub async fn mk_lib_database_metadata_find_guid(
    sqlx_pool: &sqlx::PgPool,
    media_name: &str,
    media_release_year: Option<i32>,
) -> Result<Option<uuid::Uuid>, sqlx::Error> {
    // The bound name needs no pre-lowercasing: mm_title_normalize does
    // the case folding (and more) itself, from the single SQL-side
    // definition both the stored columns and this query share.
    let row: Option<(uuid::Uuid,)> = match media_release_year {
        Some(year) => {
            // for the year and -3/+3 year as well
            sqlx::query_as(
                r#"select mm_metadata_movie_guid from mm_metadata_movie
                where (mm_metadata_movie_name_normalized_gen = mediakraken.mm_title_normalize($1)
                or mm_metadata_movie_original_title_normalized_gen = mediakraken.mm_title_normalize($1))
                and substring(mm_metadata_movie_json->>'release_date' from 0 for 5)
                in ($2,$3,$4,$5,$6,$7,$8)"#,
            )
            .bind(media_name)
            .bind(year.to_string())
            .bind((year + 1).to_string())
            .bind((year + 2).to_string())
            .bind((year + 3).to_string())
            .bind((year - 1).to_string())
            .bind((year - 2).to_string())
            .bind((year - 3).to_string())
            .fetch_optional(sqlx_pool)
            .await?
        }
        None => {
            sqlx::query_as(
                r#"select mm_metadata_movie_guid from mm_metadata_movie
                where (mm_metadata_movie_name_normalized_gen = mediakraken.mm_title_normalize($1)
                or mm_metadata_movie_original_title_normalized_gen = mediakraken.mm_title_normalize($1))"#,
            )
            .bind(media_name)
            .fetch_optional(sqlx_pool)
            .await?
        }
    };
    // TODO should probably handle multiple results better. Perhaps a notification?
    Ok(row.map(|row| row.0))
}

/// Lookup a TV show metadata guid by name (and first-air year, when given).
///
/// The TV counterpart of [`mk_lib_database_metadata_find_guid`], same
/// method: name matching goes through `mediakraken.mm_title_normalize` on
/// both sides (version 102 generated columns over `mm_metadata_tvshow_name`
/// and `mm_metadata_tvshow_name_alt`), so case, a leading "the", accents,
/// quotes/apostrophes, hyphens and "&"/"and" differences all fold away
/// before the comparison — "Breaking Bad" matches "the breaking bad" and
/// foreign shows filed under their original name match the alt column.
/// With a year, matches against the `first_air_date` year plus/minus 3
/// years. Returns the first match.
pub async fn mk_lib_database_metadata_find_tv_guid(
    sqlx_pool: &sqlx::PgPool,
    media_name: &str,
    media_release_year: Option<i32>,
) -> Result<Option<uuid::Uuid>, sqlx::Error> {
    // The bound name needs no pre-lowercasing: mm_title_normalize does
    // the case folding (and more) itself, from the single SQL-side
    // definition both the stored columns and this query share.
    let row: Option<(uuid::Uuid,)> = match media_release_year {
        Some(year) => {
            // for the year and -3/+3 year as well
            sqlx::query_as(
                r#"select mm_metadata_tvshow_guid from mm_metadata_tvshow
                where (mm_metadata_tvshow_name_normalized_gen = mediakraken.mm_title_normalize($1)
                or mm_metadata_tvshow_name_alt_normalized_gen = mediakraken.mm_title_normalize($1))
                and substring(mm_metadata_tvshow_json->>'first_air_date' from 0 for 5)
                in ($2,$3,$4,$5,$6,$7,$8)"#,
            )
            .bind(media_name)
            .bind(year.to_string())
            .bind((year + 1).to_string())
            .bind((year + 2).to_string())
            .bind((year + 3).to_string())
            .bind((year - 1).to_string())
            .bind((year - 2).to_string())
            .bind((year - 3).to_string())
            .fetch_optional(sqlx_pool)
            .await?
        }
        None => {
            sqlx::query_as(
                r#"select mm_metadata_tvshow_guid from mm_metadata_tvshow
                where (mm_metadata_tvshow_name_normalized_gen = mediakraken.mm_title_normalize($1)
                or mm_metadata_tvshow_name_alt_normalized_gen = mediakraken.mm_title_normalize($1))"#,
            )
            .bind(media_name)
            .fetch_optional(sqlx_pool)
            .await?
        }
    };
    // TODO should probably handle multiple results better. Perhaps a notification?
    Ok(row.map(|row| row.0))
}

/*
// Not ported: the Python original calls `db_meta_fetch_series_media_id_json`,
// which does not exist anywhere, and its movie-branch fetch
// (`db_meta_fetch_media_id_json` with `->>$1 = $2` on two placeholders and
// one bind) is broken. Legacy scudlee import path.

// TODO port query
def db_meta_update_media_id_from_scudlee(self, media_tvid, media_imdbid,
                                         media_aniid):
    """
     # update the mediaid in metadata
     """
    # do tvdb first due to datadump
    if media_tvid != None:
        media_type = 'thetvdb'
        media_id = media_tvid
    else if media_imdbid != None:
        media_type = 'imdb'
        media_id = media_imdbid
    else if media_aniid != None:
        media_type = 'anidb'
        media_id = media_aniid
    # lookup id from metadata json or collections
    row_data = self.db_meta_fetch_media_id_json(media_id, False)
    # do the update if a record is found
    if row_data != None:
        # update json data
        mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(message_type='info',
                                                             message_text={"id": media_tvid,
                                                                           'imdb': media_imdbid,
                                                                           'ani': media_aniid})
        json_data = json.loads(row_data['mm_metadata_media_id'])
        if media_imdbid != None:
            json_data.update({'imdb': media_imdbid})
        if media_tvid != None:
            json_data.update({'thetvdb': media_tvid})
        if media_aniid != None:
            json_data.update({'anidb': media_aniid})
        self.db_cursor.execute('update mm_metadata_movie set mm_metadata_media_id = $1'
                               ' where mm_metadata_guid = $2',
                               (json.dumps(json_data), row_data['mm_metadata_guid']))
    # lookup id from series
    row_data = self.db_meta_fetch_series_media_id_json(media_type, media_id)
    # do the update if a record is found
    if row_data != None:
        # update json data
        mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(message_type='info',
                                                             message_text={"id2": media_tvid,
                                                                           'imdb': media_imdbid,
                                                                           'anidb': media_aniid})
        json_data = json.loads(row_data['mm_metadata_media_tvshow_id'])
        if media_imdbid != None:
            json_data.update({'imdb': media_imdbid})
        if media_tvid != None:
            json_data.update({'thetvdb': media_tvid})
        if media_aniid != None:
            json_data.update({'anidb': media_aniid})
        self.db_cursor.execute('update mm_metadata_tvshow set mm_metadata_media_tvshow_id = $1'
                               ' where mm_metadata_tvshow_guid = $2', (json.dumps(json_data),
                                                                       row_data[
                                                                           'mm_metadata_tvshow_guid']))
*/

/// Queued metadata items across movie, tv show, music and music video.
///
/// NOTE: the Python original selected `mm_metadata_guid` / `mm_metadata_name`
/// (no such movie columns) and `mm_media_music_video_band` (typo); ported to
/// `mm_metadata_movie_*` / `mm_metadata_music_video_band`.
///
/// The legacy `mm_metadata_*_user_json->'UserStats'[user]->>'queue'` model
/// does not exist in the live schema; per-user state lives in
/// `mm_metadata_user_status` (one row per user + item). This reads a
/// `queue` flag from `mm_status_user_json` — no current writer sets it, so
/// the list is empty until a status writer adds the key (the value shape
/// `'True'` matches the original). The `mm_user_queue` table exists but has
/// no writer either, and its only reader
/// (`mk_lib_database_user_queue::mk_lib_database_meta_queue_count`) is
/// uncalled; its `user_id` column
/// is a uuid while the app's user ids are i64, so it was not used here.
pub async fn mk_lib_database_metadata_queue_list(
    sqlx_pool: &sqlx::PgPool,
    user_id: i64,
    offset: i64,
    records: Option<i64>,
) -> Result<Vec<(uuid::Uuid, String)>, sqlx::Error> {
    // TODO sort by release date as well
    // TODO use the search value
    match records {
        Some(records) => {
            let rows: Vec<(uuid::Uuid, String)> = sqlx::query_as(
                r#"(select m.mm_metadata_movie_guid, m.mm_metadata_movie_name
                from mm_metadata_movie m
                join mm_metadata_user_status s
                  on s.mm_status_type_movie = m.mm_metadata_movie_guid
                 and s.mm_status_user_id = $1
                where s.mm_status_user_json->>'queue' = 'True'
                order by LOWER(m.mm_metadata_movie_name))
                UNION ALL
                (select t.mm_metadata_tvshow_guid, t.mm_metadata_tvshow_name
                from mm_metadata_tvshow t
                join mm_metadata_user_status s
                  on s.mm_status_type_tvshow = t.mm_metadata_tvshow_guid
                 and s.mm_status_user_id = $1
                where s.mm_status_user_json->>'queue' = 'True'
                order by LOWER(t.mm_metadata_tvshow_name))
                UNION ALL
                (select mu.mm_metadata_music_guid, mu.mm_metadata_music_name
                from mm_metadata_music mu
                join mm_metadata_user_status s
                  on s.mm_status_type_music = mu.mm_metadata_music_guid
                 and s.mm_status_user_id = $1
                where s.mm_status_user_json->>'queue' = 'True'
                order by LOWER(mu.mm_metadata_music_name))
                UNION ALL
                (select mv.mm_metadata_music_video_guid, mv.mm_metadata_music_video_band
                from mm_metadata_music_video mv
                join mm_metadata_user_status s
                  on s.mm_status_type_music_video = mv.mm_metadata_music_video_guid
                 and s.mm_status_user_id = $1
                where s.mm_status_user_json->>'queue' = 'True'
                order by LOWER(mv.mm_metadata_music_video_band))
                offset $2 limit $3"#,
            )
            .bind(user_id)
            .bind(offset)
            .bind(records)
            .fetch_all(sqlx_pool)
            .await?;
            Ok(rows)
        }
        None => {
            let rows: Vec<(uuid::Uuid, String)> = sqlx::query_as(
                r#"(select m.mm_metadata_movie_guid, m.mm_metadata_movie_name
                from mm_metadata_movie m
                join mm_metadata_user_status s
                  on s.mm_status_type_movie = m.mm_metadata_movie_guid
                 and s.mm_status_user_id = $1
                where s.mm_status_user_json->>'queue' = 'True'
                order by LOWER(m.mm_metadata_movie_name))
                UNION ALL
                (select t.mm_metadata_tvshow_guid, t.mm_metadata_tvshow_name
                from mm_metadata_tvshow t
                join mm_metadata_user_status s
                  on s.mm_status_type_tvshow = t.mm_metadata_tvshow_guid
                 and s.mm_status_user_id = $1
                where s.mm_status_user_json->>'queue' = 'True'
                order by LOWER(t.mm_metadata_tvshow_name))
                UNION ALL
                (select mu.mm_metadata_music_guid, mu.mm_metadata_music_name
                from mm_metadata_music mu
                join mm_metadata_user_status s
                  on s.mm_status_type_music = mu.mm_metadata_music_guid
                 and s.mm_status_user_id = $1
                where s.mm_status_user_json->>'queue' = 'True'
                order by LOWER(mu.mm_metadata_music_name))
                UNION ALL
                (select mv.mm_metadata_music_video_guid, mv.mm_metadata_music_video_band
                from mm_metadata_music_video mv
                join mm_metadata_user_status s
                  on s.mm_status_type_music_video = mv.mm_metadata_music_video_guid
                 and s.mm_status_user_id = $1
                where s.mm_status_user_json->>'queue' = 'True'
                order by LOWER(mv.mm_metadata_music_video_band))
                offset $2"#,
            )
            .bind(user_id)
            .bind(offset)
            .fetch_all(sqlx_pool)
            .await?;
            Ok(rows)
        }
    }
}
