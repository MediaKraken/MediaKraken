//! MusicBrainz (fullexport) lookups backing the mkwebaxum metadata music
//! pages (bands -> albums -> tracks).
//!
//! The imported dump lives in the `musicbrainz` schema (populated by the
//! `mkmusicbrainz` service). The MediaKraken-specific objects the pages
//! rely on are created by that service's `create_mkstack_objects` stage:
//!   - the `mkstack_bands` materialized view (artist credits that have at
//!     least one release, with their release count) plus its indexes
//!   - `mkstack_medium_release_idx` / `mkstack_track_medium_idx` (FK
//!     indexes the upstream dump schema does not create)
//!
//! The dump schema is a reduced "replicate" schema: releases carry no date
//! columns and there is no `tracklist` table (track order is
//! `medium.position`, then `track.position`).

use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use sqlx::types::Uuid;

/// One band list row. A band is an `artist_credit` that has at least one
/// release; `mb_band_release_count` is how many releases are credited to it.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaMusicBrainzBand {
    pub mb_band_id: i32,
    pub mb_band_name: String,
    pub mb_band_release_count: i64,
}

/// Count bands matching the list filter (`starts_with` is "", "#", or a
/// single letter).
pub async fn mk_lib_database_metadata_musicbrainz_band_count(
    sqlx_pool: &sqlx::PgPool,
    starts_with: &str,
) -> Result<i64, sqlx::Error> {
    if starts_with.is_empty() {
        let row: (i64,) = sqlx::query_as("select count(*) from musicbrainz.mkstack_bands")
            .fetch_one(sqlx_pool)
            .await?;
        Ok(row.0)
    } else if starts_with == "#" {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*)
               from musicbrainz.mkstack_bands
               where left(lower(name), 1) !~ '^[a-z0-9]$'"#,
        )
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    } else {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*)
               from musicbrainz.mkstack_bands
               where lower(name) like lower($1) || '%'"#,
        )
        .bind(starts_with)
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    }
}

/// Read bands matching the list filter, paginated. Without a filter the
/// most prolific bands come first; with a filter they are name ordered.
pub async fn mk_lib_database_metadata_musicbrainz_band_read(
    sqlx_pool: &sqlx::PgPool,
    starts_with: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetaMusicBrainzBand>, sqlx::Error> {
    if starts_with.is_empty() {
        sqlx::query_as(
            r#"select id as mb_band_id, name as mb_band_name, release_count as mb_band_release_count
               from musicbrainz.mkstack_bands
               order by release_count desc, name
               offset $1 limit $2"#,
        )
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    } else if starts_with == "#" {
        sqlx::query_as(
            r#"select id as mb_band_id, name as mb_band_name, release_count as mb_band_release_count
               from musicbrainz.mkstack_bands
               where left(lower(name), 1) !~ '^[a-z0-9]$'
               order by lower(name), id
               offset $1 limit $2"#,
        )
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    } else {
        sqlx::query_as(
            r#"select id as mb_band_id, name as mb_band_name, release_count as mb_band_release_count
               from musicbrainz.mkstack_bands
               where lower(name) like lower($1) || '%'
               order by lower(name), id
               offset $2 limit $3"#,
        )
        .bind(starts_with)
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    }
}

/// Fetch one band (artist credit) by id, or None when it has no releases
/// (or does not exist at all).
pub async fn mk_lib_database_metadata_musicbrainz_band(
    sqlx_pool: &sqlx::PgPool,
    band_id: i32,
) -> Result<Option<DBMetaMusicBrainzBand>, sqlx::Error> {
    sqlx::query_as(
        r#"select id as mb_band_id, name as mb_band_name, release_count as mb_band_release_count
           from musicbrainz.mkstack_bands
           where id = $1"#,
    )
    .bind(band_id)
    .fetch_optional(sqlx_pool)
    .await
}

/// One album (release) row on a band's album list.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaMusicBrainzAlbum {
    pub mb_album_id: i32,
    pub mb_album_name: String,
    pub mb_album_release_group_name: String,
    pub mb_album_release_group_type: String,
    pub mb_album_release_status: String,
    pub mb_album_language: String,
    pub mb_album_comment: String,
}

/// Count a band's releases (its "albums").
pub async fn mk_lib_database_metadata_musicbrainz_album_count(
    sqlx_pool: &sqlx::PgPool,
    band_id: i32,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) =
        sqlx::query_as("select count(*) from musicbrainz.release where artist_credit = $1")
            .bind(band_id)
            .fetch_one(sqlx_pool)
            .await?;
    Ok(row.0)
}

/// Read one band's releases, ordered by release group name then edition
/// name, paginated.
pub async fn mk_lib_database_metadata_musicbrainz_album_read(
    sqlx_pool: &sqlx::PgPool,
    band_id: i32,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMetaMusicBrainzAlbum>, sqlx::Error> {
    sqlx::query_as(
        r#"select r.id as mb_album_id,
                  r.name as mb_album_name,
                  coalesce(rg.name, '') as mb_album_release_group_name,
                  coalesce(rgt.name, '') as mb_album_release_group_type,
                  coalesce(rs.name, '') as mb_album_release_status,
                  coalesce(lang.name, '') as mb_album_language,
                  r.comment as mb_album_comment
           from musicbrainz.release r
           left join musicbrainz.release_group rg on rg.id = r.release_group
           left join musicbrainz.release_group_primary_type rgt on rgt.id = rg.type
           left join musicbrainz.release_status rs on rs.id = r.status
           left join musicbrainz.language lang on lang.id = r.language
           where r.artist_credit = $1
           order by lower(coalesce(rg.name, r.name)), lower(r.name), r.id
           offset $2 limit $3"#,
    )
    .bind(band_id)
    .bind(offset)
    .bind(limit)
    .fetch_all(sqlx_pool)
    .await
}

/// Header data for one album (release) detail page.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaMusicBrainzAlbumDetail {
    pub mb_album_id: i32,
    pub mb_album_name: String,
    pub mb_album_band_id: i32,
    pub mb_album_band_name: String,
    pub mb_album_release_group_name: String,
    pub mb_album_release_group_type: String,
    pub mb_album_release_status: String,
    pub mb_album_language: String,
    pub mb_album_comment: String,
    pub mb_album_barcode: String,
}

/// Fetch one album (release) with its artist credit, or None when the id
/// does not exist.
pub async fn mk_lib_database_metadata_musicbrainz_album(
    sqlx_pool: &sqlx::PgPool,
    album_id: i32,
) -> Result<Option<DBMetaMusicBrainzAlbumDetail>, sqlx::Error> {
    sqlx::query_as(
        r#"select r.id as mb_album_id,
                  r.name as mb_album_name,
                  ac.id as mb_album_band_id,
                  ac.name as mb_album_band_name,
                  coalesce(rg.name, '') as mb_album_release_group_name,
                  coalesce(rgt.name, '') as mb_album_release_group_type,
                  coalesce(rs.name, '') as mb_album_release_status,
                  coalesce(lang.name, '') as mb_album_language,
                  r.comment as mb_album_comment,
                  coalesce(r.barcode, '') as mb_album_barcode
           from musicbrainz.release r
           join musicbrainz.artist_credit ac on ac.id = r.artist_credit
           left join musicbrainz.release_group rg on rg.id = r.release_group
           left join musicbrainz.release_group_primary_type rgt on rgt.id = rg.type
           left join musicbrainz.release_status rs on rs.id = r.status
           left join musicbrainz.language lang on lang.id = r.language
           where r.id = $1"#,
    )
    .bind(album_id)
    .fetch_optional(sqlx_pool)
    .await
}

/// One track row of an album's tracklist.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaMusicBrainzTrack {
    pub mb_medium_position: i32,
    pub mb_medium_name: String,
    pub mb_medium_format: String,
    pub mb_track_number: String,
    pub mb_track_name: String,
    pub mb_track_length_ms: Option<i32>,
    pub mb_track_artist: String,
}

/// Read a release's full tracklist (data tracks excluded), in medium
/// order.
pub async fn mk_lib_database_metadata_musicbrainz_album_tracks(
    sqlx_pool: &sqlx::PgPool,
    album_id: i32,
) -> Result<Vec<DBMetaMusicBrainzTrack>, sqlx::Error> {
    sqlx::query_as(
        r#"select m.position as mb_medium_position,
                  m.name as mb_medium_name,
                  coalesce(mf.name, '') as mb_medium_format,
                  t.number as mb_track_number,
                  t.name as mb_track_name,
                  t.length as mb_track_length_ms,
                  coalesce(tac.name, '') as mb_track_artist
           from musicbrainz.medium m
           join musicbrainz.track t on t.medium = m.id
           left join musicbrainz.medium_format mf on mf.id = m.format
           left join musicbrainz.artist_credit tac on tac.id = t.artist_credit
           where m.release = $1
             and not t.is_data_track
           order by m.position, t.position"#,
    )
    .bind(album_id)
    .fetch_all(sqlx_pool)
    .await
}

/// One track matched against the imported MusicBrainz schema by artist and
/// title tags. The match id stored in the download queue / metadata records
/// is the integer surrogate `mb_recording_id`; the MBID uuid is `gid` on
/// every entity (the replicate schema keeps PKs as integers).
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaMusicBrainzTrackMatch {
    pub mb_recording_id: i32,
    pub mb_recording_gid: Uuid,
    pub mb_recording_name: String,
    pub mb_recording_length_ms: Option<i32>,
    pub mb_release_id: i32,
    pub mb_release_gid: Uuid,
    pub mb_release_name: String,
    pub mb_artist_credit_id: i32,
    pub mb_artist_credit_gid: Uuid,
    pub mb_artist_credit_name: String,
    pub mb_track_id: i32,
    pub mb_medium_position: i32,
    pub mb_track_position: i32,
    pub mb_track_number: String,
    pub mb_track_length_ms: Option<i32>,
}

/// Match a song against the imported MusicBrainz schema: artist_credit by
/// name, then recordings whose name matches the title under those credits,
/// then the tracks (with release/medium context) pointing at them. Name
/// comparisons use the `musicbrainz.musicbrainz` icu collation (the same
/// one the dump's btree expression indexes are built on), so case and
/// diacritics differences between the file tags and the dump still match.
///
/// Candidates are ordered best-first: releases whose name matches the album
/// tag, then the closest track length to the file's length (a soft
/// preference — lengths are only ordered, never required to match), then
/// track id. The caller takes the first row.
pub async fn mk_lib_database_metadata_musicbrainz_track_match(
    sqlx_pool: &sqlx::PgPool,
    artist: &str,
    title: &str,
    album: Option<&str>,
    file_length_ms: Option<i32>,
) -> Result<Vec<DBMetaMusicBrainzTrackMatch>, sqlx::Error> {
    // Artist credits first so the recording lookup stays inside the
    // artist_credit btree index; duplicate credits for one name are rare
    // (MB merges them) but ordered by reference count just in case.
    let artist_credit_rows: Vec<(i32,)> = sqlx::query_as(
        r#"select id
           from musicbrainz.artist_credit
           where name collate musicbrainz.musicbrainz = $1
           order by ref_count desc, id
           limit 5"#,
    )
    .bind(artist)
    .fetch_all(sqlx_pool)
    .await?;
    let artist_credit_ids: Vec<i32> = artist_credit_rows.into_iter().map(|(id,)| id).collect();
    if artist_credit_ids.is_empty() {
        return Ok(Vec::new());
    }

    sqlx::query_as(
        r#"select rec.id as mb_recording_id,
                  rec.gid as mb_recording_gid,
                  rec.name as mb_recording_name,
                  rec.length as mb_recording_length_ms,
                  r.id as mb_release_id,
                  r.gid as mb_release_gid,
                  r.name as mb_release_name,
                  ac.id as mb_artist_credit_id,
                  ac.gid as mb_artist_credit_gid,
                  ac.name as mb_artist_credit_name,
                  t.id as mb_track_id,
                  m.position as mb_medium_position,
                  t.position as mb_track_position,
                  t.number as mb_track_number,
                  t.length as mb_track_length_ms
           from musicbrainz.track t
           join musicbrainz.medium m on m.id = t.medium
           join musicbrainz.release r on r.id = m.release
           join musicbrainz.recording rec on rec.id = t.recording
           join musicbrainz.artist_credit ac on ac.id = rec.artist_credit
           where rec.artist_credit = any($1)
             and rec.name collate musicbrainz.musicbrainz = $2
             and not t.is_data_track
           order by (case
                        when $3::text is null
                          or r.name collate musicbrainz.musicbrainz = $3::text
                        then 0
                        else 1
                    end),
                    abs(
                        coalesce(t.length, rec.length, 0)
                        - coalesce($4::integer, coalesce(t.length, rec.length, 0))
                    ),
                    t.id
           limit 25"#,
    )
    .bind(&artist_credit_ids)
    .bind(title)
    .bind(album)
    .bind(file_length_ms)
    .fetch_all(sqlx_pool)
    .await
}

/// One album (release) matched against the imported MusicBrainz schema by
/// artist and album tags. The match id is the integer surrogate
/// `mb_release_id`; `mb_release_track_count` is reported so album-level
/// matches can be sanity-checked even though nothing consumes it yet.
#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMetaMusicBrainzAlbumMatch {
    pub mb_release_id: i32,
    pub mb_release_gid: Uuid,
    pub mb_release_name: String,
    pub mb_artist_credit_id: i32,
    pub mb_artist_credit_gid: Uuid,
    pub mb_artist_credit_name: String,
    pub mb_release_track_count: i64,
}

/// Match an album against the imported MusicBrainz schema: releases under
/// artist credits matching the artist tag whose name matches the album tag
/// (same icu collation as [`mk_lib_database_metadata_musicbrainz_track_match`]).
///
/// Candidates are ordered best-first: releases whose tracklist contains a
/// track matching the optional title tag (helps pick the right edition when
/// an artist has several releases with the same name), then the largest
/// tracklist, then release id. The caller takes the first row.
pub async fn mk_lib_database_metadata_musicbrainz_album_match(
    sqlx_pool: &sqlx::PgPool,
    artist: &str,
    album: &str,
    title: Option<&str>,
) -> Result<Vec<DBMetaMusicBrainzAlbumMatch>, sqlx::Error> {
    sqlx::query_as(
        r#"with candidates as (
              select r.id, r.gid, r.name, ac.id as ac_id, ac.gid as ac_gid, ac.name as ac_name
              from musicbrainz.release r
              join musicbrainz.artist_credit ac on ac.id = r.artist_credit
              where ac.name collate musicbrainz.musicbrainz = $1
                and r.name collate musicbrainz.musicbrainz = $2
           )
           select c.id as mb_release_id,
                  c.gid as mb_release_gid,
                  c.name as mb_release_name,
                  c.ac_id as mb_artist_credit_id,
                  c.ac_gid as mb_artist_credit_gid,
                  c.ac_name as mb_artist_credit_name,
                  count(t.id) filter (where not t.is_data_track) as mb_release_track_count
           from candidates c
           left join musicbrainz.medium m on m.release = c.id
           left join musicbrainz.track t on t.medium = m.id
           group by c.id, c.gid, c.name, c.ac_id, c.ac_gid, c.ac_name
           order by count(t.id) filter (
                        where not t.is_data_track
                          and ($3::text is null
                               or t.name collate musicbrainz.musicbrainz = $3::text)
                    ) desc,
                    count(t.id) filter (where not t.is_data_track) desc,
                    c.id
           limit 10"#,
    )
    .bind(artist)
    .bind(album)
    .bind(title)
    .fetch_all(sqlx_pool)
    .await
}
