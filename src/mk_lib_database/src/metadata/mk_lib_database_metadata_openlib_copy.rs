//! Bulk COPY importer for the OpenLibrary mirror tables.
//!
//! NOTE: this module is non-functional as written — it has no callers (its
//! former consumer, the pre-cleanup `main_old.rs`, was removed), and the
//! current bulk fetcher (`mkopenlibrarynetfetchbulk`) uses its own
//! `tmp_mm_openlib_*` COPY path in its `main.rs`.
//!
//! Two structural caveats keep it from working even if wired up:
//!   - [`mk_lib_database_copy`] creates `mktemp_import` with `ON COMMIT
//!     DROP` on a pooled connection in autocommit mode, so the temp table
//!     is dropped as soon as the CREATE statement's implicit transaction
//!     commits — before the COPY ever runs.
//!   - the `*_upsert` functions below begin their own transactions from the
//!     pool; a session temp table is only visible on the connection that
//!     created it, and the pool may hand out a different one. The whole
//!     import (CREATE, COPY, upserts) has to run on a single pinned
//!     connection for these to work at all.
//!
//! The mirror tables carry the legacy dump columns
//! (`type`, `key`, `revision`, `last_modified`, `data`) with no unique
//! constraint on `key`, so the upserts below update matching rows and then
//! insert the ones that did not match (the plain `*_key_idx` btree helps).

/*
CREATE TEMPORARY TABLE mktemp_import (
    temp_type, temp_key, temp_revision, temp_last_modified, temp_json
);
COPY mktemp_import FROM STDIN With CSV;

INSERT INTO mm_openlib_author(type, key, revision, last_modified, data)
SELECT temp_type, temp_key, temp_revision::int, temp_last_modified, temp_json
FROM mktemp_import ...;

DROP TABLE mktemp_import;
*/

pub async fn mk_lib_database_copy(
    sqlx_pool: &sqlx::PgPool,
    copy_file: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut conn = sqlx_pool.acquire().await?;
    sqlx::query(
        r#"CREATE TEMPORARY TABLE mktemp_import (
            temp_type TEXT, 
            temp_key TEXT, 
            temp_revision TEXT, 
            temp_last_modified TIMESTAMP, 
            temp_json JSONB
        ) ON COMMIT DROP;"#,
    )
    .execute(&mut *conn)
    .await?;
    let mut pg_copy_in = conn
        .copy_in_raw("COPY mktemp_import (temp_type, temp_key, temp_revision, temp_last_modified, temp_json) FROM STDIN WITH DELIMITER E'\t' ESCAPE '\\' QUOTE E'\x08' CSV")
        .await?;
    let file = tokio::fs::File::open(copy_file).await?;
    pg_copy_in.read_from(file).await?;
    let rows_inserted = pg_copy_in.finish().await?;
    println!("Successfully streamed {rows_inserted} rows into mktemp_import for {copy_file}");
    Ok(())
}

/// Merge `mktemp_import` rows into `mm_openlib_author`.
///
/// No unique constraint on `key`, so: UPDATE the rows that exist (only when
/// something actually differs), then INSERT the keys that did not match.
pub async fn mk_lib_database_copy_author_upsert(
    sqlx_pool: &sqlx::PgPool,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"WITH upd AS (
            UPDATE mm_openlib_author t
            SET type = m.temp_type,
                revision = NULLIF(m.temp_revision, '')::int,
                last_modified = m.temp_last_modified,
                data = m.temp_json
            FROM mktemp_import m
            WHERE t.key = m.temp_key
              AND (t.type, t.revision, t.last_modified, t.data) IS DISTINCT FROM
                  (m.temp_type, NULLIF(m.temp_revision, '')::int, m.temp_last_modified, m.temp_json)
            RETURNING 1
        )
        INSERT INTO mm_openlib_author (type, key, revision, last_modified, data)
        SELECT m.temp_type, m.temp_key, NULLIF(m.temp_revision, '')::int, m.temp_last_modified, m.temp_json
        FROM mktemp_import m
        WHERE NOT EXISTS (
            SELECT 1 FROM mm_openlib_author t WHERE t.key = m.temp_key
        );"#,
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query(r#"truncate mktemp_import;"#)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

/// Merge `mktemp_import` rows into `mm_openlib_edition`.
/// See [`mk_lib_database_copy_author_upsert`] for the pattern.
pub async fn mk_lib_database_copy_edition_upsert(
    sqlx_pool: &sqlx::PgPool,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"WITH upd AS (
            UPDATE mm_openlib_edition t
            SET type = m.temp_type,
                revision = NULLIF(m.temp_revision, '')::int,
                last_modified = m.temp_last_modified,
                data = m.temp_json
            FROM mktemp_import m
            WHERE t.key = m.temp_key
              AND (t.type, t.revision, t.last_modified, t.data) IS DISTINCT FROM
                  (m.temp_type, NULLIF(m.temp_revision, '')::int, m.temp_last_modified, m.temp_json)
            RETURNING 1
        )
        INSERT INTO mm_openlib_edition (type, key, revision, last_modified, data)
        SELECT m.temp_type, m.temp_key, NULLIF(m.temp_revision, '')::int, m.temp_last_modified, m.temp_json
        FROM mktemp_import m
        WHERE NOT EXISTS (
            SELECT 1 FROM mm_openlib_edition t WHERE t.key = m.temp_key
        );"#,
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query(r#"truncate mktemp_import;"#)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

/// Merge `mktemp_import` rows into `mm_openlib_work`.
/// See [`mk_lib_database_copy_author_upsert`] for the pattern.
pub async fn mk_lib_database_copy_work_upsert(sqlx_pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"WITH upd AS (
            UPDATE mm_openlib_work t
            SET type = m.temp_type,
                revision = NULLIF(m.temp_revision, '')::int,
                last_modified = m.temp_last_modified,
                data = m.temp_json
            FROM mktemp_import m
            WHERE t.key = m.temp_key
              AND (t.type, t.revision, t.last_modified, t.data) IS DISTINCT FROM
                  (m.temp_type, NULLIF(m.temp_revision, '')::int, m.temp_last_modified, m.temp_json)
            RETURNING 1
        )
        INSERT INTO mm_openlib_work (type, key, revision, last_modified, data)
        SELECT m.temp_type, m.temp_key, NULLIF(m.temp_revision, '')::int, m.temp_last_modified, m.temp_json
        FROM mktemp_import m
        WHERE NOT EXISTS (
            SELECT 1 FROM mm_openlib_work t WHERE t.key = m.temp_key
        );"#,
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query(r#"truncate mktemp_import;"#)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}
