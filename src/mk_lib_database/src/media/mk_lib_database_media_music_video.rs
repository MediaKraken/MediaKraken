use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, FromRow, Deserialize, Serialize)]
pub struct DBMediaMusicVideoList {
    pub mm_metadata_music_video_guid: uuid::Uuid,
}

/// Music video titles for the media music video list: only titles that have
/// at least one media file are listed (the original joined `mm_media`);
/// EXISTS keeps one row per title. Ordered by band then song; the search
/// branch uses the pg_trgm `%` operator (served by
/// `mm_media_music_video_song_trigram_idx`; case-insensitive in a default
/// build). The count branch mirrors the read's row set so pagination stays
/// consistent.
pub async fn mk_lib_database_media_music_video_read(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
    offset: i64,
    limit: i64,
) -> Result<Vec<DBMediaMusicVideoList>, sqlx::Error> {
    if !search_value.is_empty() {
        sqlx::query_as(
            r#"select mv.mm_metadata_music_video_guid
            from mm_metadata_music_video mv
            where exists (
                select 1 from mm_media m
                where m.mm_media_metadata_guid = mv.mm_metadata_music_video_guid
            )
            and mv.mm_metadata_music_video_song % $1
            order by LOWER(mv.mm_metadata_music_video_band),
                     LOWER(mv.mm_metadata_music_video_song)
            offset $2 limit $3"#,
        )
        .bind(search_value)
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    } else {
        sqlx::query_as(
            r#"select mv.mm_metadata_music_video_guid
            from mm_metadata_music_video mv
            where exists (
                select 1 from mm_media m
                where m.mm_media_metadata_guid = mv.mm_metadata_music_video_guid
            )
            order by LOWER(mv.mm_metadata_music_video_band),
                     LOWER(mv.mm_metadata_music_video_song)
            offset $1 limit $2"#,
        )
        .bind(offset)
        .bind(limit)
        .fetch_all(sqlx_pool)
        .await
    }
}

pub async fn mk_lib_database_media_music_video_count(
    sqlx_pool: &sqlx::PgPool,
    search_value: String,
) -> Result<i64, sqlx::Error> {
    if !search_value.is_empty() {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*)
            from mm_metadata_music_video mv
            where exists (
                select 1 from mm_media m
                where m.mm_media_metadata_guid = mv.mm_metadata_music_video_guid
            )
            and mv.mm_metadata_music_video_song % $1"#,
        )
        .bind(search_value)
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    } else {
        let row: (i64,) = sqlx::query_as(
            r#"select count(*)
            from mm_metadata_music_video mv
            where exists (
                select 1 from mm_media m
                where m.mm_media_metadata_guid = mv.mm_metadata_music_video_guid
            )"#,
        )
        .fetch_one(sqlx_pool)
        .await?;
        Ok(row.0)
    }
}
