use chrono::{Duration, Utc};
use mk_lib_common::mk_lib_common_enum_media_type;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use sqlx::postgres::PgRow;
use sqlx::types::Uuid;

pub async fn mk_lib_database_media_movie_genre_count(
    sqlx_pool: &sqlx::PgPool,
) -> Result<Vec<PgRow>, sqlx::Error> {
    let rows: Vec<PgRow> = sqlx::query(
        r#"select mm_metadata_movie_json->'genres' as gen,
        count(mm_metadata_movie_json->'genres') as gen_count
        from ((select distinct on (mm_media_metadata_guid)
        mm_metadata_movie_json from mm_media, mm_metadata_movie
        where mm_media_class_enum = $1
        and mm_media_metadata_guid = mm_metadata_movie_guid) union (select distinct
        on (mmr_media_metadata_guid) mm_metadata_movie_json from mm_media_remote,
        mm_metadata_movie where mmr_media_class_enum = $2
        and mmr_media_metadata_guid = mm_metadata_movie_guid))
        as temp group by gen"#,
    )
    .bind(mk_lib_common_enum_media_type::DLMediaType::MOVIE)
    .bind(mk_lib_common_enum_media_type::DLMediaType::MOVIE)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(rows)
}

pub async fn mk_lib_database_media_movie_random(
    sqlx_pool: &sqlx::PgPool,
) -> Result<(Uuid, Uuid), sqlx::Error> {
    let row: (Uuid, Uuid) = sqlx::query_as(
        r#"select mm_metadata_movie_guid, mm_media_guid
        from mm_media, mm_metadata_movie
        where mm_media_metadata_guid = mm_metadata_movie_guid
        and random() < 0.01 limit 1"#,
    )
    .fetch_one(sqlx_pool)
    .await?;
    Ok(row)
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaMovieList {
    pub mm_media_movie_video_guid: uuid::Uuid,
}

pub async fn mk_lib_database_media_movie_read(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMediaMovieList>, sqlx::Error> {
    if !search_value.is_empty() {
        sqlx::query_as(
            r#"select mm_media_guid as mm_media_movie_video_guid
            from (select distinct on (mm_metadata_movie_guid) mm_media_guid,
            mm_metadata_movie_guid,
            mm_metadata_movie_name
            from mm_media,
            mm_metadata_movie where mm_media_class_enum = $1
            and mm_media_metadata_guid = mm_metadata_movie_guid
            and mm_metadata_movie_name % $2
            order by mm_metadata_movie_guid, mm_media_path) as temp
            order by LOWER(temp.mm_metadata_movie_name),
            temp.mm_metadata_movie_guid
            offset $3 limit $4"#,
        )
        .bind(mk_lib_common_enum_media_type::DLMediaType::MOVIE)
        .bind(search_value)
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    } else {
        sqlx::query_as(
            r#"select mm_media_guid as mm_media_movie_video_guid
            from (select distinct on (mm_metadata_movie_guid) mm_media_guid,
            mm_metadata_movie_guid,
            mm_metadata_movie_name
            from mm_media,
            mm_metadata_movie where mm_media_class_enum = $1
            and mm_media_metadata_guid = mm_metadata_movie_guid
            order by mm_metadata_movie_guid, mm_media_path) as temp
            order by LOWER(temp.mm_metadata_movie_name),
            temp.mm_metadata_movie_guid
            offset $2 limit $3"#,
        )
        .bind(mk_lib_common_enum_media_type::DLMediaType::MOVIE)
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    }
}

pub async fn mk_lib_database_media_movie_count(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
) -> Result<i64, sqlx::Error> {
    if !search_value.is_empty() {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*) from (select distinct mm_metadata_movie_guid
            from mm_media,
            mm_metadata_movie where mm_media_class_enum = $1
            and mm_media_metadata_guid = mm_metadata_movie_guid
            and mm_metadata_movie_name % $2) as temp"#,
        )
        .bind(mk_lib_common_enum_media_type::DLMediaType::MOVIE)
        .bind(search_value)
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    } else {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*) from (select distinct mm_metadata_movie_guid
            from mm_media,
            mm_metadata_movie where mm_media_class_enum = $1
            and mm_media_metadata_guid = mm_metadata_movie_guid) as temp"#,
        )
        .bind(mk_lib_common_enum_media_type::DLMediaType::MOVIE)
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    }
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaMovieMetadataBothList {
    pub mm_media_ffprobe_json: serde_json::Value,
    pub mm_metadata_movie_json: serde_json::Value,
    pub mm_metadata_movie_localimage_json: serde_json::Value,
}

/// Read in movie metadata and ffprobe by media guid.
///
/// NOTE: the Python original used the short names `mm_metadata_json` /
/// `mm_metadata_localimage_json` (no such movie columns); ported to
/// `mm_metadata_movie_*`. The Python self-join
/// `mm_media_metadata_guid = mm_metadata_guid` was a tautology against a
/// non-existent column; ported as `= mm_metadata_movie_guid`.
pub async fn mk_lib_database_media_movie_read_media_metadata_both(
    sqlx_pool: &sqlx::PgPool,
    media_guid: Uuid,
) -> Result<Option<DBMediaMovieMetadataBothList>, sqlx::Error> {
    let row: Option<DBMediaMovieMetadataBothList> = sqlx::query_as(
        r#"select mm_media_ffprobe_json,
        mm_metadata_movie_json,
        mm_metadata_movie_localimage_json
        from mm_media, mm_metadata_movie
        where mm_media_metadata_guid = mm_metadata_movie_guid
        and mm_media_guid = $1"#,
    )
    .bind(media_guid)
    .fetch_optional(sqlx_pool)
    .await?;
    Ok(row)
}

/// The ffprobe json of all media sharing the metadata of the given media.
///
/// NOTE: the Python original had typos `mm_media_guild` (ported as
/// `mm_media_guid`) and selected the non-existent `mm_metadata_guid` from
/// `mm_media` (ported as `mm_media_metadata_guid`); both fixed. The Python
/// loop over the ffprobe streams built local audio/subtitle lists that were
/// never returned (the function always returned an empty list); that dead
/// loop and the ES logging were dropped.
pub async fn mk_lib_database_media_movie_read_media_list_by_uuid(
    sqlx_pool: &sqlx::PgPool,
    media_guid: Uuid,
) -> Result<Vec<serde_json::Value>, sqlx::Error> {
    let rows: Vec<(serde_json::Value,)> = sqlx::query_as(
        r#"select mm_media_ffprobe_json
        from mm_media
        where mm_media_metadata_guid in (select mm_media_metadata_guid
        from mm_media where mm_media_guid = $1)"#,
    )
    .bind(media_guid)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(rows.into_iter().map(|row| row.0).collect())
}

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaMovieListRow {
    pub mm_media_name: String,
    pub mm_media_guid: Uuid,
    pub mm_metadata_movie_user_json: serde_json::Value,
    pub mm_poster: serde_json::Value,
    pub mm_media_path: Option<String>,
    pub mm_metadata_movie_json: serde_json::Value,
}

/// The web media movie list.
///
/// `recent_addition` restricts to media added within the last 7 days;
/// `list_genre` is "all" (no genre filter) or a genre name matched against
/// any genre in the movie json via a GIN-indexed jsonb containment check;
/// `include_remote` unions in the
/// `mm_media_remote` rows.
///
/// NOTE: the Python original had a `group_collection` branch; all of its
/// variants were `select 1` stubs or referenced non-existent columns
/// (`nullb`, `mm_metadata_collection_name`, `xxxx`); not ported. The
/// `search_text` parameter was accepted but never used; not ported. The
/// remote branch selected `mmr_media_name`, which does not exist on
/// `mm_media_remote`; reconstructed as `mm_metadata_movie_name` (available
/// via the metadata join). Some of the Python remote-union variants had
/// unbalanced parentheses and an invalid `%6` placeholder; the builder
/// emits balanced SQL. The Python self-join
/// `mm_media_metadata_guid = mm_metadata_guid` was a tautology against a
/// non-existent column; ported as `= mm_metadata_movie_guid`. Short names
/// `mm_metadata_user_json` / `mm_metadata_localimage_json` /
/// `mm_metadata_json` ported to `mm_metadata_movie_*`.
/// The jsonb document used by the genre filter: `[{"name": "<genre>"}]`.
/// `mm_metadata_movie_json->'genres' @> <doc>` is indexable by the GIN
/// expression index `mm_metadata_movie_genre_idxgin_json` (jsonb_ops).
/// The previous `->0->'name' ? <genre>` predicate applied the jsonb
/// key-exists operator to a scalar string (always false) on an
/// un-indexed sub-expression, so it could never use that index.
fn movie_genre_filter_jsonb(genre: &str) -> serde_json::Value {
    serde_json::json!([{ "name": genre }])
}

/// The web media movie list.
///
/// NOTE: superseded by [`mk_lib_database_media_movie_filter_read`]. This
/// legacy variant references columns that do not exist in the live schema
/// (`mm_media_name`, `mm_media_class_guid`, `mmr_media_class_guid`,
/// `mm_metadata_movie_user_json`) and the never-written
/// `mm_media_json->>'DateAdded'` key (mkmediascanner writes `'Added'`).
/// Do not wire it up; the filter read/count join `mm_metadata_user_status`
/// for per-user data.
pub async fn mk_lib_database_media_movie_list(
    sqlx_pool: &sqlx::PgPool,
    class_enum: i16,
    recent_addition: bool,
    list_genre: &str,
    include_remote: bool,
    offset: Option<i64>,
    limit: i64,
) -> Result<Vec<DBMediaMovieListRow>, sqlx::Error> {
    let date_added = (Utc::now() - Duration::days(7))
        .format("%Y-%m-%d")
        .to_string();
    let has_genre = list_genre != "all";
    let mut query = sqlx::QueryBuilder::<sqlx::Postgres>::new(String::new());
    query.push(
        "select * from (select distinct on (mm_media_metadata_guid) mm_media_name, \
         mm_media_guid, mm_metadata_movie_user_json, \
         mm_metadata_movie_localimage_json->'Poster' as mm_poster, mm_media_path, \
         mm_metadata_movie_json from mm_media, mm_metadata_movie \
         where mm_media_class_guid = ",
    );
    query.push_bind(class_enum);
    query.push(" and mm_media_metadata_guid = mm_metadata_movie_guid");
    if recent_addition {
        query.push(" and mm_media_json->>'DateAdded' >= ");
        query.push_bind(&date_added);
    }
    if has_genre {
        query.push(" and mm_metadata_movie_json->'genres' @> ");
        query.push_bind(movie_genre_filter_jsonb(list_genre));
    }
    if include_remote {
        query.push(
            " union (select distinct on (mmr_media_metadata_guid) \
             mm_metadata_movie_name, mmr_media_guid, mmr_media_json, \
             mm_metadata_movie_localimage_json->'Poster' as mm_poster, \
             NULL as mmr_media_path, mm_metadata_movie_json \
             from mm_media_remote, mm_metadata_movie \
             where mmr_media_class_guid = ",
        );
        query.push_bind(class_enum);
        query.push(" and mmr_media_metadata_guid = mm_metadata_movie_guid");
        if recent_addition {
            query.push(" and mmr_media_json->>'DateAdded' >= ");
            query.push_bind(&date_added);
        }
        if has_genre {
            query.push(" and mm_metadata_movie_json->'genres' @> ");
            query.push_bind(movie_genre_filter_jsonb(list_genre));
        }
        query.push(")");
    }
    query.push(
        ") as temp order by LOWER(mm_media_name), \
         mm_metadata_movie_json->>'release_date' asc",
    );
    if let Some(offset) = offset {
        query.push(" offset ");
        query.push_bind(offset);
        query.push(" limit ");
        query.push_bind(limit);
    }
    let rows: Vec<DBMediaMovieListRow> = query.build_query_as().fetch_all(sqlx_pool).await?;
    Ok(rows)
}

/// The web media movie list count.
///
/// `recent_addition` restricts to media added within the last 7 days;
/// `list_genre` is "all" (no genre filter) or a genre name matched against
/// any genre in the movie json via a GIN-indexed jsonb containment check;
/// `include_remote` unions in the
/// `mm_media_remote` rows.
///
/// NOTE: the Python `group_collection` branches were `select 1` stubs or
/// broken (`union (select count(*) from xxxx ...)`) SQL; not ported. The
/// Python remote branch selected the non-existent `mmr_metadata_guid`;
/// ported as `mmr_media_metadata_guid`. The short name `mm_metadata_guid`
/// is ported as `mm_metadata_movie_guid`. The Python self-join
/// `mm_media_metadata_guid = mm_metadata_guid` was a tautology against a
/// non-existent column; ported as `= mm_metadata_movie_guid`.
///
/// NOTE: superseded by [`mk_lib_database_media_movie_filter_count`]; see the
/// note on [`mk_lib_database_media_movie_list`] — the legacy SQL references
/// columns that do not exist in the live schema.
pub async fn mk_lib_database_media_movie_list_count(
    sqlx_pool: &sqlx::PgPool,
    class_enum: i16,
    recent_addition: bool,
    list_genre: &str,
    include_remote: bool,
) -> Result<i64, sqlx::Error> {
    let date_added = (Utc::now() - Duration::days(7))
        .format("%Y-%m-%d")
        .to_string();
    let has_genre = list_genre != "all";
    let mut query = sqlx::QueryBuilder::<sqlx::Postgres>::new(String::new());
    query.push(
        "select count(*) from (select distinct mm_metadata_movie_guid \
         from mm_media, mm_metadata_movie \
         where mm_media_class_guid = ",
    );
    query.push_bind(class_enum);
    query.push(" and mm_media_metadata_guid = mm_metadata_movie_guid");
    if recent_addition {
        query.push(" and mm_media_json->>'DateAdded' >= ");
        query.push_bind(&date_added);
    }
    if has_genre {
        query.push(" and mm_metadata_movie_json->'genres' @> ");
        query.push_bind(movie_genre_filter_jsonb(list_genre));
    }
    if include_remote {
        query.push(
            " union (select distinct mmr_media_metadata_guid \
             from mm_media_remote, mm_metadata_movie \
             where mmr_media_class_guid = ",
        );
        query.push_bind(class_enum);
        query.push(" and mmr_media_metadata_guid = mm_metadata_movie_guid");
        if recent_addition {
            query.push(" and mmr_media_json->>'DateAdded' >= ");
            query.push_bind(&date_added);
        }
        if has_genre {
            query.push(" and mm_metadata_movie_json->'genres' @> ");
            query.push_bind(movie_genre_filter_jsonb(list_genre));
        }
        query.push(")");
    }
    query.push(") as temp");
    let row: (i64,) = query.build_query_as().fetch_one(sqlx_pool).await?;
    Ok(row.0)
}

/// The representative-media subquery + joins shared by the media movie
/// filter count and read: one representative media file per movie title
/// (`distinct on` ordered by path), joined to the movie metadata and the
/// requesting user's status row.
const MEDIA_MOVIE_FILTER_TEMP_SQL: &str =
    "(select distinct on (mm_metadata_movie_guid) mm_media_guid,
            mm_metadata_movie_guid,
            mm_media_path
            from mm_media, mm_metadata_movie
            where mm_media_class_enum = $1
            and mm_media_metadata_guid = mm_metadata_movie_guid
            order by mm_metadata_movie_guid, mm_media_path) as temp
            join mm_metadata_movie
            on mm_metadata_movie.mm_metadata_movie_guid = temp.mm_metadata_movie_guid
            left join mm_metadata_user_status
            on mm_metadata_user_status.mm_status_type_movie = temp.mm_metadata_movie_guid
            and mm_metadata_user_status.mm_status_user_id = $2";

/// The filter predicate shared by the media movie filter count and read.
/// `starts_with` ($3) is "", "#", or a single character prefix; empty
/// genre ($4), language ($5), and status ($6) values disable the
/// respective filter. `unwatched` is the special negation of the watched
/// flag; `in_progress` matches titles whose media carries a saved resume
/// position (a completed playback resets the position to 0, so watched
/// titles never match).
///
/// The language predicate compares the generated column directly (it is
/// already lower-cased at generation time), so
/// `mm_metadata_movie_primary_lang_gen_ndx` can serve it; wrapping the
/// column in `lower()` would have defeated the index.
const MEDIA_MOVIE_FILTER_WHERE_SQL: &str = "where (
                ($3 = '#' AND left(lower(mm_metadata_movie_name), 1) !~ '^[a-z0-9]$')
                OR ($3 <> '#' AND lower(mm_metadata_movie_name) LIKE lower($3) || '%')
            )
            AND (
                $4 = ''
                OR EXISTS (
                    SELECT 1
                    FROM jsonb_array_elements(mm_metadata_movie_json->'genres') AS genre
                    WHERE lower(genre->>'name') = lower($4)
                )
            )
            AND (
                $5 = ''
                OR mm_metadata_movie_primary_lang_gen = lower($5)
            )
            AND (
                $6 = ''
                OR (
                    $6 = 'unwatched'
                    AND NOT COALESCE((mm_status_user_json->>'watched')::boolean, false)
                )
                OR (
                    $6 = 'in_progress'
                    AND EXISTS (
                        SELECT 1
                        FROM mm_media m2
                        JOIN mm_media_user_status s
                          ON s.mm_media_guid = m2.mm_media_guid
                        WHERE m2.mm_media_metadata_guid = temp.mm_metadata_movie_guid
                        AND s.mm_media_user_id = $2
                        AND s.mm_media_timestamp > 0
                    )
                )
                OR (
                    $6 <> 'unwatched'
                    AND $6 <> 'in_progress'
                    AND COALESCE((mm_status_user_json->>$6)::boolean, false)
                )
            )";

/// Count movies that have local media of `class_enum` using the media
/// movie list filters.
#[allow(clippy::too_many_arguments)]
pub async fn mk_lib_database_media_movie_filter_count(
    sqlx_pool: &sqlx::PgPool,
    class_enum: i16,
    user_id: i64,
    starts_with: &str,
    genre_name: &str,
    primary_language: &str,
    status_filter: &str,
) -> Result<i64, sqlx::Error> {
    let sql = format!(
        "select count(*) from {temp} {where_sql}",
        temp = MEDIA_MOVIE_FILTER_TEMP_SQL,
        where_sql = MEDIA_MOVIE_FILTER_WHERE_SQL,
    );
    let row: (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(class_enum)
        .bind(user_id)
        .bind(starts_with)
        .bind(genre_name)
        .bind(primary_language)
        .bind(status_filter)
        .fetch_one(sqlx_pool)
        .await?;
    Ok(row.0)
}

/// One movie with local media (a representative media file per title),
/// joined with the movie metadata.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaMovieFilterRow {
    pub mm_media_guid: uuid::Uuid,
    pub mm_metadata_movie_guid: uuid::Uuid,
    /// The representative media file's path (the same file `mm_media_guid`
    /// names): the catalog hands it out so clients that play the file
    /// directly (theater_thin) can resolve it without a second query.
    pub mm_media_path: String,
    pub mm_metadata_movie_name: String,
    pub mm_date: String,
    pub mm_poster: String,
    pub mm_status_user_json: Option<serde_json::Value>,
    pub mm_genre: serde_json::Value,
    pub mm_metadata_tagline: Option<String>,
    pub mm_metadata_runtime: i32,
    pub mm_metadata_vote_average: Option<f64>,
    pub photo_updated: chrono::DateTime<chrono::Utc>,
}

/// Read movies that have local media of `class_enum` (one representative
/// media file per title) using the media movie list filters, name ordered,
/// paginated.
#[allow(clippy::too_many_arguments)]
pub async fn mk_lib_database_media_movie_filter_read(
    sqlx_pool: &sqlx::PgPool,
    class_enum: i16,
    user_id: i64,
    starts_with: &str,
    genre_name: &str,
    primary_language: &str,
    status_filter: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMediaMovieFilterRow>, sqlx::Error> {
    let sql = format!(
        r#"select temp.mm_media_guid,
            temp.mm_metadata_movie_guid,
            temp.mm_media_path,
            mm_metadata_movie_name,
            mm_metadata_movie_json->>'release_date' as mm_date,
            coalesce(mm_metadata_movie_localimage_json->>'Poster', '') as mm_poster,
            (mm_metadata_movie_json->'runtime')::int as mm_metadata_runtime,
            mm_metadata_movie_json->>'tagline' as mm_metadata_tagline,
            (mm_metadata_movie_json->'genres')::jsonb as mm_genre,
            mm_status_user_json,
            ROUND((mm_metadata_movie_json->'vote_average')::numeric, 1)::float as mm_metadata_vote_average,
            mm_metadata_movie.photo_updated
            from {temp}
            {where_sql}
            order by LOWER(mm_metadata_movie_name), mm_date
            offset $7 limit $8"#,
        temp = MEDIA_MOVIE_FILTER_TEMP_SQL,
        where_sql = MEDIA_MOVIE_FILTER_WHERE_SQL,
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(class_enum)
        .bind(user_id)
        .bind(starts_with)
        .bind(genre_name)
        .bind(primary_language)
        .bind(status_filter)
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
}

/// Distinct genre names of the movies that have local media of
/// `class_enum`, for the media movie filter dropdown. Reads the
/// `mm_media_movie_genres_mv` materialized view (version 96), which keeps
/// the `mm_media`/`mm_metadata_movie` join of the media movie filter count
/// and read — so every offered genre can actually match a row on the page
/// — with the class enum as a column instead of a per-request filter. The
/// view is rebuilt when its refresh stamp ages past
/// [`crate::database_metadata::mk_lib_database_metadata_movie::MV_REFRESH_TTL_SECS`];
/// pass a writable pool (the reader-side refresh writes the view and its
/// stamp, and the view read itself is tiny).
pub async fn mk_lib_database_media_movie_genres(
    sqlx_pool: &sqlx::PgPool,
    class_enum: i16,
) -> Result<Vec<String>, sqlx::Error> {
    crate::database_metadata::mk_lib_database_metadata_movie::refresh_mv_if_stale(
        sqlx_pool,
        "mm_media_movie_genres_mv",
    )
    .await?;
    let rows: Vec<(String,)> = sqlx::query_as(
        r#"select genre from mm_media_movie_genres_mv
           where class_enum = $1
           order by genre"#,
    )
    .bind(class_enum)
    .fetch_all(sqlx_pool)
    .await?;
    Ok(rows.into_iter().map(|(genre,)| genre).collect())
}

/// One language of the movies that have local media: the ISO 639-1 code
/// the language filter matches on, plus the display name for the dropdown
/// (the raw code when `mm_languages` lacks the language).
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaMoviePrimaryLanguage {
    pub primary_language: String,
    pub language_label: String,
}

/// Distinct languages of the movies that have local media of
/// `class_enum`, for the media movie filter dropdown. Reads the
/// `mm_media_movie_languages_mv` materialized view (version 98), which
/// keeps the `mm_media`/`mm_metadata_movie` join of the media movie
/// filter count and read — so every offered language can actually match
/// a row on the page — with the class enum as a column instead of a
/// per-request filter, exactly like the genre list. The view is rebuilt
/// when its refresh stamp ages past
/// [`crate::database_metadata::mk_lib_database_metadata_movie::MV_REFRESH_TTL_SECS`];
/// pass a writable pool (the reader-side refresh writes the view and its
/// stamp, and the view read itself is tiny).
pub async fn mk_lib_database_media_movie_languages(
    sqlx_pool: &sqlx::PgPool,
    class_enum: i16,
) -> Result<Vec<DBMediaMoviePrimaryLanguage>, sqlx::Error> {
    crate::database_metadata::mk_lib_database_metadata_movie::refresh_mv_if_stale(
        sqlx_pool,
        "mm_media_movie_languages_mv",
    )
    .await?;
    sqlx::query_as(
        r#"select v.language as primary_language,
                  coalesce(l.language, v.language) as language_label
           from mm_media_movie_languages_mv v
           left join mm_languages l on lower(l.code) = v.language
           where v.class_enum = $1
           order by v.language"#,
    )
    .bind(class_enum)
    .fetch_all(sqlx_pool)
    .await
}

/// The metadata guid a media guid belongs to (the movie detail route takes
/// a media guid and resolves the metadata from it).
pub async fn mk_lib_database_media_metadata_guid_by_media_guid(
    sqlx_pool: &sqlx::PgPool,
    media_guid: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    let guid: Option<Uuid> = sqlx::query_scalar(
        r#"select mm_media_metadata_guid
           from mm_media
           where mm_media_guid = $1
           limit 1"#,
    )
    .bind(media_guid)
    .fetch_optional(sqlx_pool)
    .await?;
    Ok(guid)
}

/// One media file (version) of a title.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaMovieFileRow {
    pub mm_media_guid: uuid::Uuid,
    pub mm_media_path: String,
    pub mm_media_ffprobe_json: Option<serde_json::Value>,
}

/// Every media file (version) of a metadata guid, path ordered.
pub async fn mk_lib_database_media_movie_file_rows(
    sqlx_pool: &sqlx::PgPool,
    metadata_guid: Uuid,
) -> Result<Vec<DBMediaMovieFileRow>, sqlx::Error> {
    sqlx::query_as(
        r#"select mm_media_guid,
           mm_media_path,
           mm_media_ffprobe_json
           from mm_media
           where mm_media_metadata_guid = $1
           order by mm_media_path"#,
    )
    .bind(metadata_guid)
    .fetch_all(sqlx_pool)
    .await
}
