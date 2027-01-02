use crate::mk_lib_database_cron;
use crate::mk_lib_database_option_status;
use serde_json::{Value, json};

pub async fn mk_lib_database_update_schema(
    sqlx_pool: &sqlx::PgPool,
    version_no: i32,
) -> Result<bool, sqlx::Error> {
    if version_no < 44 {
        // set mame version to 240
        let _option_json: Value =
            mk_lib_database_option_status::mk_lib_database_option_read(sqlx_pool).await?;
        // option_json["MAME"]["Version"] = 240;
        // mk_lib_database_option_status::mk_lib_database_option_update(&sqlx_pool, option_json).await?;
        mk_lib_database_version_update(sqlx_pool, 44).await?;
    }
    if version_no < 45 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"ALTER TABLE mm_metadata_game_software_info RENAME COLUMN gi_id TO gi_game_info_id;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"ALTER TABLE mm_metadata_game_software_info RENAME COLUMN gi_system_id TO gi_game_info_system_id;"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 45).await?;
    }
    if version_no < 46 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"ALTER TABLE mm_metadata_game_systems_info RENAME COLUMN gs_id TO gs_game_system_id;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"INSERT INTO mm_metadata_game_systems_info (gs_game_system_id, gs_game_system_name, gs_game_system_alias) VALUES ($1, 'Arcade', 'Arcade')"#,
        )
        .bind(uuid::Uuid::nil())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 46).await?;
    }
    if version_no < 47 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE TABLE mm_hardware_model (
                mm_hardware_model_guid uuid NOT NULL,
                mm_hardware_manufacturer text,
                mm_hardware_model_type text,
                mm_hardware_model_name text
            );"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 47).await?;
    }
    if version_no < 48 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"ALTER TABLE ONLY mm_hardware_model
            ADD CONSTRAINT mm_hardware_model_guid_pk PRIMARY KEY (mm_hardware_model_guid);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX mm_hardware_manufacturer_name ON mm_hardware_model USING btree (mm_hardware_manufacturer);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX mm_hardware_model_type_name ON mm_hardware_model USING btree (mm_hardware_model_type);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 48).await?;
    }
    if version_no < 49 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_network_shares (mm_network_share_guid uuid NOT NULL, mm_network_share_xml text);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 49).await?;
    }

    if version_no < 50 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_axum_users (id bigint Primary Key Generated Always as Identity, anonymous BOOLEAN NOT NULL, username VARCHAR(256) NOT NULL, password TEXT NOT NULL, email VARCHAR(256), last_signin timestamp, last_signoff timestamp);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"INSERT INTO mm_axum_users (anonymous, username, email, password) values (true, 'Guest', 'guest@fake.com', crypt('fakepass', gen_salt('bf', 10)));"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_axum_user_permissions (user_id INTEGER NOT NULL, token VARCHAR(256) NOT NULL);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX mm_axum_user_permissions_user_id ON mm_axum_user_permissions USING btree (user_id);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 50).await?;
    }

    if version_no < 51 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"ALTER TABLE mm_network_shares DROP COLUMN mm_network_share_xml;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_network_shares ADD COLUMN mm_network_share_ip INET;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_network_shares ADD COLUMN mm_network_share_path TEXT;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_network_shares ADD COLUMN mm_network_share_comment TEXT;"#)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 51).await?;
    }

    if version_no < 52 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_backup (mm_backup_guid uuid NOT NULL, mm_backup_description TEXT NOT NULL, mm_backup_location_type integer NOT NULL, mm_backup_location TEXT NOT NULL, mm_backup_created timestamp NOT NULL);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX mm_backup_created_ndx ON mm_backup USING btree (mm_backup_created);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 52).await?;
    }

    if version_no < 53 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"DROP TABLE IF EXISTS mm_user, mm_user_group, mm_user_profile;"#)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 53).await?;
    }

    if version_no < 54 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_metadata_game_systems_info_ndx_name;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_metadata_game_systems_info_ndx_name ON mm_metadata_game_systems_info USING btree (gs_game_system_name);"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_metadata_game_systems_info ADD CONSTRAINT system_name_unique UNIQUE (gs_game_system_name);"#)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 54).await?;
    }

    if version_no < 55 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"ALTER TABLE mm_library_dir ADD COLUMN mm_media_dir_share_guid uuid;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_media_dir_share_guid_ndx ON mm_library_dir USING btree (mm_media_dir_share_guid);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 55).await?;
    }

    if version_no < 56 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"ALTER TABLE mm_network_shares ADD COLUMN mm_network_share_user text;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_network_shares ADD COLUMN mm_network_share_password text;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            r#"ALTER TABLE mm_network_shares ADD COLUMN mm_network_share_version smallint;"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 56).await?;
    }

    if version_no < 57 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"ALTER TABLE mm_network_shares DROP COLUMN mm_network_share_user;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_network_shares DROP COLUMN mm_network_share_password;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_network_shares ADD COLUMN mm_network_share_user_guid uuid;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_share_auth (mm_share_auth_guid uuid NOT NULL, mm_share_auth_user TEXT NOT NULL, mm_share_auth_password TEXT NOT NULL);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_share_auth_user_ndx ON mm_share_auth USING btree (mm_share_auth_user);"#,
        )
        .execute(&mut *transaction)
        .await?;
        let new_guid = uuid::Uuid::now_v7();
        let share_auth_key =
            std::env::var("MK_SHARE_AUTH_KEY").unwrap_or_else(|_| "fake-strong-key".to_string());
        sqlx::query(r#"INSERT INTO mm_share_auth (mm_share_auth_guid, mm_share_auth_user, mm_share_auth_password)
        values ($1, 'guest', pgp_sym_encrypt('guest', $2));"#)
            .bind(new_guid)
            .bind(share_auth_key)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_network_shares ADD COLUMN mm_network_share_workgroup text;"#)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 57).await?;
    }

    if version_no < 58 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"ALTER TABLE mm_network_shares ADD PRIMARY KEY (mm_network_share_guid);"#)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 58).await?;
    }

    if version_no < 59 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"ALTER TABLE mm_library_dir DROP COLUMN mm_media_dir_username;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_library_dir DROP COLUMN mm_media_dir_password;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_library_dir ADD COLUMN mm_media_dir_auth_user uuid;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_media_dir_auth_user_ndx ON mm_library_dir USING btree (mm_media_dir_auth_user);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 59).await?;
    }

    if version_no < 60 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"ALTER TABLE mm_library_dir DROP COLUMN mm_media_dir_auth_user;"#)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 60).await?;
    }

    if version_no < 61 {
        // let mut transaction = sqlx_pool.begin().await?;
        // sqlx::query(r#"CREATE EXTENSION IF NOT EXISTS citus WITH SCHEMA pg_catalog;"#)
        //     .execute(&mut *transaction)
        //     .await?;
        // transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 61).await?;
    }

    if version_no < 62 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_openlib_author (mm_openlib_author_id TEXT NOT NULL, mm_openlib_author_json JSONB NOT NULL);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_openlib_author_id_ndx ON mm_openlib_author USING btree (mm_openlib_author_id);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_openlib_author_json_ndx ON mm_openlib_author USING gin (mm_openlib_author_json);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_openlib_edition (mm_openlib_edition_id TEXT NOT NULL, mm_openlib_edition_json JSONB NOT NULL);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_openlib_edition_id_ndx ON mm_openlib_edition USING btree (mm_openlib_edition_id);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_openlib_edition_json_ndx ON mm_openlib_edition USING gin (mm_openlib_edition_json);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_openlib_work (mm_openlib_work_id TEXT NOT NULL, mm_openlib_work_json JSONB NOT NULL);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_openlib_work_id_ndx ON mm_openlib_work USING btree (mm_openlib_work_id);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_openlib_work_json_ndx ON mm_openlib_work USING gin (mm_openlib_work_json);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 62).await?;
    }

    if version_no < 63 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_openlib_rating (mm_openlib_rating_id TEXT NOT NULL, mm_openlib_rating_json JSONB NOT NULL);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_openlib_rating_id_ndx ON mm_openlib_rating USING btree (mm_openlib_rating_id);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_openlib_rating_json_ndx ON mm_openlib_rating USING gin (mm_openlib_rating_json);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 63).await?;
    }

    if version_no < 64 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_openlib_author_id_ndx;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_openlib_edition_id_ndx;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_openlib_rating_id_ndx;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_openlib_work_id_ndx;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_openlib_author_id_ndx ON mm_openlib_author USING btree (mm_openlib_author_id);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_openlib_edition_id_ndx ON mm_openlib_edition USING btree (mm_openlib_edition_id);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_openlib_rating_id_ndx ON mm_openlib_rating USING btree (mm_openlib_rating_id);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_openlib_work_id_ndx ON mm_openlib_work USING btree (mm_openlib_work_id);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 64).await?;
    }

    if version_no < 65 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"DROP TABLE IF EXISTS mm_openlib_rating;"#)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 65).await?;
    }

    if version_no < 66 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"ALTER TABLE mm_axum_users ALTER COLUMN last_signin TYPE timestamp with time zone;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"ALTER TABLE mm_axum_users ALTER COLUMN last_signoff TYPE timestamp with time zone;"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 66).await?;
    }

    if version_no < 67 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_bar_codes (mm_bar_code_uuid UUID NOT NULL, mm_bar_code_code TEXT NOT NULL, mm_bar_code_type SMALLINT NOT NULL, mm_bar_code_json JSONB);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_bar_code_uuid_ndx ON mm_bar_codes USING btree (mm_bar_code_uuid);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_bar_code_code_ndx ON mm_bar_codes USING btree (mm_bar_code_code);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_bar_code_type_ndx ON mm_bar_codes USING btree (mm_bar_code_type);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_bar_code_own (mm_bar_code_own_uuid UUID NOT NULL, mm_bar_code_own_user INTEGER NOT NULL);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_bar_code_own_ndx ON mm_bar_code_own USING btree (mm_bar_code_own_user, mm_bar_code_own_uuid);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 67).await?;
    }

    if version_no < 68 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"ALTER TABLE mm_metadata_movie ADD COLUMN mm_metadata_movie_name_alt text;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            r#"ALTER TABLE mm_metadata_tvshow ADD COLUMN mm_metadata_tvshow_name_alt text;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(r#"alter table mm_metadata_movie add title_search tsvector generated always as	( setweight(to_tsvector('simple', coalesce(mm_metadata_movie_name, '')), 'A') || ' ' || setweight(to_tsvector('simple', coalesce(mm_metadata_movie_name_alt, '')), 'B') :: tsvector ) stored;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"alter table mm_metadata_tvshow add title_search tsvector generated always as	( setweight(to_tsvector('simple', coalesce(mm_metadata_tvshow_name, '')), 'A') || ' ' || setweight(to_tsvector('simple', coalesce(mm_metadata_tvshow_name_alt, '')), 'B') :: tsvector ) stored;"#)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 68).await?;
    }

    if version_no < 69 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_movie_fts_ndx ON mm_metadata_movie USING gin (title_search);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_tvshow_fts_ndx ON mm_metadata_tvshow USING gin (title_search);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 69).await?;
    }

    if version_no < 70 {
        // let mut transaction = sqlx_pool.begin().await?;
        // sqlx::query(r#"CREATE EXTENSION IF NOT EXISTS pgroonga"#)
        //     .execute(&mut *transaction)
        //     .await?;
        // sqlx::query(
        //     "CREATE INDEX IF NOT EXISTS pgroonga_mm_metadata_movie_name \
        //     ON mm_metadata_movie USING pgroonga (mm_metadata_movie_name);",
        // )
        // .execute(&mut *transaction)
        // .await?;
        // sqlx::query(
        //     "CREATE INDEX IF NOT EXISTS pgroonga_mm_metadata_movie_name_alt \
        //     ON mm_metadata_movie USING pgroonga (mm_metadata_movie_name_alt);",
        // )
        // .execute(&mut *transaction)
        // .await?;
        // sqlx::query(
        //     "CREATE INDEX IF NOT EXISTS pgroonga_mm_metadata_tvshow_name \
        //     ON mm_metadata_tvshow USING pgroonga (mm_metadata_tvshow_name);",
        // )
        // .execute(&mut *transaction)
        // .await?;
        // sqlx::query(
        //     "CREATE INDEX IF NOT EXISTS pgroonga_mm_metadata_tvshow_name_alt \
        //     ON mm_metadata_tvshow USING pgroonga (mm_metadata_tvshow_name_alt);",
        // )
        // .execute(&mut *transaction)
        // .await?;
        // sqlx::query(
        //     "CREATE INDEX IF NOT EXISTS pgroonga_mm_metadata_person_name \
        //     ON mm_metadata_person USING pgroonga (mm_metadata_person_name);",
        // )
        // .execute(&mut *transaction)
        // .await?;
        // sqlx::query(
        //     "CREATE INDEX IF NOT EXISTS pgroonga_mm_metadata_book_name \
        //     ON mm_metadata_book USING pgroonga (mm_metadata_book_name);",
        // )
        // .execute(&mut *transaction)
        // .await?;
        // sqlx::query(
        //     "CREATE INDEX IF NOT EXISTS pgroonga_mm_metadata_collection_name \
        //     ON mm_metadata_collection USING pgroonga (mm_metadata_collection_name);",
        // )
        // .execute(&mut *transaction)
        // .await?;
        // sqlx::query(
        //     "CREATE INDEX IF NOT EXISTS pgroonga_gs_game_system_name \
        //     ON mm_metadata_game_systems_info USING pgroonga (gs_game_system_name);",
        // )
        // .execute(&mut *transaction)
        // .await?;
        // sqlx::query(
        //     "CREATE INDEX IF NOT EXISTS pgroonga_gi_game_info_name \
        //     ON mm_metadata_game_software_info USING pgroonga (gi_game_info_name);",
        // )
        // .execute(&mut *transaction)
        // .await?;
        // sqlx::query(
        //     "CREATE INDEX IF NOT EXISTS pgroonga_mm_metadata_sports_name \
        //     ON mm_metadata_sports USING pgroonga (mm_metadata_sports_name);",
        // )
        // .execute(&mut *transaction)
        // .await?;
        // sqlx::query(
        //     "CREATE INDEX IF NOT EXISTS pgroonga_mm_metadata_music_video_song \
        //     ON mm_metadata_music_video USING pgroonga (mm_metadata_music_video_song);",
        // )
        // .execute(&mut *transaction)
        // .await?;
        // transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 70).await?;
    }

    // if version_no < 71 {
    //     // let mut transaction = sqlx_pool.begin().await?;
    //     sqlx::query(r#"CREATE EXTENSION IF NOT EXISTS pg_stat_statements WITH SCHEMA pg_catalog;"#)
    //         .execute(&mut *transaction)
    //         .await?;
    //     sqlx::query(r#"CREATE EXTENSION IF NOT EXISTS timescaledb WITH SCHEMA pg_catalog;"#)
    //         .execute(&mut *transaction)
    //         .await?;
    //     sqlx::query(r#"CREATE EXTENSION IF NOT EXISTS vector WITH SCHEMA pg_catalog;"#)
    //         .execute(&mut *transaction)
    //         .await?;
    //     sqlx::query(r#"CREATE EXTENSION IF NOT EXISTS vectorscale WITH SCHEMA pg_catalog;"#)
    //         .execute(&mut *transaction)
    //         .await?;
    //     transaction.commit().await?;
    //     mk_lib_database_version_update(&sqlx_pool, 71).await?;
    // }

    if version_no < 72 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"ALTER TABLE mm_notification RENAME COLUMN mm_notification_dismissable TO mm_notification_dismissible;"#)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 72).await?;
    }

    if version_no < 73 {
        let mut transaction = sqlx_pool.begin().await?;
        let json_data: serde_json::Value = json!({
          "Type": "Update Metadata",
          "route_key": "mktmdbnetfetchbulk",
        });
        sqlx::query(
            r#"update mm_cron_jobs set mm_cron_json = $1 where mm_cron_name = 'The Movie Database';"#,
        )
        .bind(json_data)
        .execute(&mut *transaction)
        .await?;
        let json_data: serde_json::Value = json!({
          "Type": "HDTrailers",
          "route_key": "mkdownload",
        });
        sqlx::query(r#"update mm_cron_jobs set mm_cron_json = $1 where mm_cron_name = 'Trailer';"#)
            .bind(json_data)
            .execute(&mut *transaction)
            .await?;
        let json_data: serde_json::Value = json!({
          "Type": "Update",
          "route_key": "mkschedulesdirectupdate",
        });
        sqlx::query(
            r#"update mm_cron_jobs set mm_cron_json = $1 where mm_cron_name = 'Schedules Direct';"#,
        )
        .bind(json_data)
        .execute(&mut *transaction)
        .await?;
        let json_data: serde_json::Value = json!({
          "Type": "Library Scan",
          "route_key": "mkmediascanner",
        });
        sqlx::query(
            r#"update mm_cron_jobs set mm_cron_json = $1 where mm_cron_name = 'Media Scan';"#,
        )
        .bind(json_data)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(r#"delete from mm_cron_jobs where mm_cron_name = 'Sync';"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"delete from mm_cron_jobs where mm_cron_name = 'DB Vacuum';"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"delete from mm_cron_jobs where mm_cron_name = 'Retro game data';"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"delete from mm_cron_jobs where mm_cron_name = 'Anime';"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"delete from mm_cron_jobs where mm_cron_name = 'Collections';"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"delete from mm_cron_jobs where mm_cron_name = 'Backup';"#)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 73).await?;
    }

    if version_no < 74 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"ALTER TABLE mm_bar_codes ADD COLUMN mm_bar_code_metadata_uuid uuid;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_bar_codes_metadata_uuid_ndx ON mm_bar_codes USING btree (mm_bar_code_metadata_uuid);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 74).await?;
    }

    if version_no < 75 {
        let mut transaction = sqlx_pool.begin().await?;
        // remove user jsons from metadata tables
        sqlx::query(r#"ALTER TABLE mm_metadata_book DROP COLUMN mm_metadata_book_user_json;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_metadata_movie DROP COLUMN mm_metadata_movie_user_json;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_metadata_music DROP COLUMN mm_metadata_music_user_json;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            r#"ALTER TABLE mm_metadata_music_video DROP COLUMN mm_metadata_music_video_user_json;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(r#"ALTER TABLE mm_metadata_sports DROP COLUMN mm_metadata_sports_user_json;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_metadata_tvshow DROP COLUMN mm_metadata_tvshow_user_json;"#)
            .execute(&mut *transaction)
            .await?;
        // create metadata status table
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_metadata_user_status ( mm_status_guid uuid NOT NULL, mm_status_user_id bigint NOT NULL, mm_status_user_json jsonb NOT NULL, mm_status_type_book uuid, mm_status_type_movie uuid, mm_status_type_music uuid, mm_status_type_music_video uuid, mm_status_type_sports uuid, mm_status_type_tvshow uuid, CONSTRAINT mm_metadata_user_status_pkey PRIMARY KEY (mm_status_guid));"#,
        )
        .execute(&mut *transaction)
        .await?;
        // create indexes
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_user_status_user_id_ndx ON mm_metadata_user_status USING btree (mm_status_user_id);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_status_type_book_uuid_ndx ON mm_metadata_user_status USING btree (mm_status_type_book);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_status_type_movie_uuid_ndx ON mm_metadata_user_status USING btree (mm_status_type_movie);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mmm_status_type_music_uuid_ndx ON mm_metadata_user_status USING btree (mm_status_type_music);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_status_type_music_video_uuid_ndx ON mm_metadata_user_status USING btree (mm_status_type_music_video);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_status_type_sports_uuid_ndx ON mm_metadata_user_status USING btree (mm_status_type_sports);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_status_type_tvshow_uuid_ndx ON mm_metadata_user_status USING btree (mm_status_type_tvshow);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 75).await?;
    }

    if version_no < 76 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_user_book_status_unique
                ON mm_metadata_user_status (mm_status_user_id, mm_status_type_book);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_user_movie_status_unique
                ON mm_metadata_user_status (mm_status_user_id, mm_status_type_movie);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_user_music_status_unique
                ON mm_metadata_user_status (mm_status_user_id, mm_status_type_music);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_user_music_video_status_unique
                ON mm_metadata_user_status (mm_status_user_id, mm_status_type_music_video);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_user_sports_status_unique
                ON mm_metadata_user_status (mm_status_user_id, mm_status_type_sports);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_user_tvshow_status_unique
                ON mm_metadata_user_status (mm_status_user_id, mm_status_type_tvshow);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 76).await?;
    }

    if version_no < 77 {
        let mut transaction = sqlx_pool.begin().await?;
        let tables = vec![
            "mm_metadata_book",
            "mm_metadata_movie",
            "mm_metadata_music",
            "mm_metadata_music_video",
            "mm_metadata_person",
            "mm_metadata_sports",
            "mm_metadata_tvshow",
        ];
        for table in tables {
            let mut query_builder = sqlx::QueryBuilder::<sqlx::Postgres>::new("ALTER TABLE ");
            query_builder.push(table);
            query_builder
                .push(" ADD COLUMN IF NOT EXISTS photo_updated timestamptz DEFAULT now();");
            query_builder.build().execute(&mut *transaction).await?;
        }
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 77).await?;
    }

    if version_no < 78 {
        let mut transaction = sqlx_pool.begin().await?;
        // create function
        sqlx::query(
            r#"
            CREATE OR REPLACE FUNCTION touch_photo_updated()
            RETURNS trigger AS $$
            BEGIN
                NEW.photo_updated := CURRENT_TIMESTAMP;
                RETURN NEW;
            END;
            $$ LANGUAGE plpgsql;
            "#,
        )
        .execute(&mut *transaction)
        .await?;
        // create triggers
        sqlx::query(
            r#"
            CREATE TRIGGER trg_touch_movie_photo_updated_at
            BEFORE UPDATE OF mm_metadata_movie_localimage_json
            ON mm_metadata_movie
            FOR EACH ROW
            WHEN (OLD.mm_metadata_movie_localimage_json IS DISTINCT FROM 
                NEW.mm_metadata_movie_localimage_json)
            EXECUTE FUNCTION touch_photo_updated();
            "#,
        )
        .execute(&mut *transaction)
        .await?;
        // TODO create rest of triggers after verifying paths for rest of jsons
        // TODO update mkmetadata program to download/update new images from update json
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 78).await?;
    }

    if version_no < 79 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"ALTER TABLE ONLY mm_radio
                ADD CONSTRAINT mm_radio_address_uk UNIQUE (mm_radio_address);
            "#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 79).await?;
    }

    if version_no < 80 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_movie_original_language_lower_ndx
            ON mm_metadata_movie USING btree (lower((mm_metadata_movie_json->>'original_language')))
            WHERE coalesce(mm_metadata_movie_json->>'original_language', '') <> '';"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_movie_genre_idxgin_json ON mm_metadata_movie 
            USING gin (((mm_metadata_movie_json -> 'genres'::text)));"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE TABLE mm_languages (
            id          serial NOT NULL,
            code        varchar(2) NOT NULL,
            "language"  text,
            CONSTRAINT languages_pkey
                PRIMARY KEY (id)
            ) WITH (
                OIDS = FALSE
            );"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"INSERT INTO mm_languages (code, "language") VALUES
            ('aa', 'Afar'),
            ('ab', 'Abkhazian'),
            ('af', 'Afrikaans'),
            ('ak', 'Akan'),
            ('am', 'Amharic'),
            ('ar', 'Arabic'),
            ('an', 'Aragonese'),
            ('as', 'Assamese'),
            ('av', 'Avaric'),
            ('ae', 'Avestan'),
            ('ay', 'Aymara'),
            ('az', 'Azerbaijani'),
            ('ba', 'Bashkir'),
            ('bm', 'Bambara'),
            ('be', 'Belarusian'),
            ('bn', 'Bengali'),
            ('bi', 'Bislama'),
            ('bo', 'Tibetan'),
            ('bs', 'Bosnian'),
            ('br', 'Breton'),
            ('bg', 'Bulgarian'),
            ('ca', 'Catalan'),
            ('cs', 'Czech'),
            ('ch', 'Chamorro'),
            ('ce', 'Chechen'),
            ('cu', 'Church Slavic'),
            ('cv', 'Chuvash'),
            ('kw', 'Cornish'),
            ('co', 'Corsican'),
            ('cr', 'Cree'),
            ('cy', 'Welsh'),
            ('da', 'Danish'),
            ('de', 'German'),
            ('dv', 'Dhivehi'),
            ('dz', 'Dzongkha'),
            ('el', 'Modern Greek (1453-)'),
            ('en', 'English'),
            ('eo', 'Esperanto'),
            ('et', 'Estonian'),
            ('eu', 'Basque'),
            ('ee', 'Ewe'),
            ('fo', 'Faroese'),
            ('fa', 'Persian'),
            ('fj', 'Fijian'),
            ('fi', 'Finnish'),
            ('fr', 'French'),
            ('fy', 'Western Frisian'),
            ('ff', 'Fulah'),
            ('gd', 'Scottish Gaelic'),
            ('ga', 'Irish'),
            ('gl', 'Galician'),
            ('gv', 'Manx'),
            ('gn', 'Guarani'),
            ('gu', 'Gujarati'),
            ('ht', 'Haitian'),
            ('ha', 'Hausa'),
            ('sh', 'Serbo-CroatianCode element for 639-1 has been deprecated'),
            ('he', 'Hebrew'),
            ('hz', 'Herero'),
            ('hi', 'Hindi'),
            ('ho', 'Hiri Motu'),
            ('hr', 'Croatian'),
            ('hu', 'Hungarian'),
            ('hy', 'Armenian'),
            ('ig', 'Igbo'),
            ('io', 'Ido'),
            ('ii', 'Sichuan Yi'),
            ('iu', 'Inuktitut'),
            ('ie', 'Interlingue'),
            ('ia', 'Interlingua (International Auxiliary Language Association)'),
            ('id', 'Indonesian'),
            ('ik', 'Inupiaq'),
            ('is', 'Icelandic'),
            ('it', 'Italian'),
            ('jv', 'Javanese'),
            ('ja', 'Japanese'),
            ('kl', 'Kalaallisut'),
            ('kn', 'Kannada'),
            ('ks', 'Kashmiri'),
            ('ka', 'Georgian'),
            ('kr', 'Kanuri'),
            ('kk', 'Kazakh'),
            ('km', 'Central Khmer'),
            ('ki', 'Kikuyu'),
            ('rw', 'Kinyarwanda'),
            ('ky', 'Kirghiz'),
            ('kv', 'Komi'),
            ('kg', 'Kongo'),
            ('ko', 'Korean'),
            ('kj', 'Kuanyama'),
            ('ku', 'Kurdish'),
            ('lo', 'Lao'),
            ('la', 'Latin'),
            ('lv', 'Latvian'),
            ('li', 'Limburgan'),
            ('ln', 'Lingala'),
            ('lt', 'Lithuanian'),
            ('lb', 'Luxembourgish'),
            ('lu', 'Luba-Katanga'),
            ('lg', 'Ganda'),
            ('mh', 'Marshallese'),
            ('ml', 'Malayalam'),
            ('mr', 'Marathi'),
            ('mk', 'Macedonian'),
            ('mg', 'Malagasy'),
            ('mt', 'Maltese'),
            ('mn', 'Mongolian'),
            ('mi', 'Maori'),
            ('ms', 'Malay (macrolanguage)'),
            ('my', 'Burmese'),
            ('na', 'Nauru'),
            ('nv', 'Navajo'),
            ('nr', 'South Ndebele'),
            ('nd', 'North Ndebele'),
            ('ng', 'Ndonga'),
            ('ne', 'Nepali (macrolanguage)'),
            ('nl', 'Dutch'),
            ('nn', 'Norwegian Nynorsk'),
            ('nb', 'Norwegian Bokmål'),
            ('no', 'Norwegian'),
            ('ny', 'Nyanja'),
            ('oc', 'Occitan (post 1500)'),
            ('oj', 'Ojibwa'),
            ('or', 'Oriya (macrolanguage)'),
            ('om', 'Oromo'),
            ('os', 'Ossetian'),
            ('pa', 'Panjabi'),
            ('pi', 'Pali'),
            ('pl', 'Polish'),
            ('pt', 'Portuguese'),
            ('ps', 'Pushto'),
            ('qu', 'Quechua'),
            ('rm', 'Romansh'),
            ('ro', 'Romanian'),
            ('rn', 'Rundi'),
            ('ru', 'Russian'),
            ('sg', 'Sango'),
            ('sa', 'Sanskrit'),
            ('si', 'Sinhala'),
            ('sk', 'Slovak'),
            ('sl', 'Slovenian'),
            ('se', 'Northern Sami'),
            ('sm', 'Samoan'),
            ('sn', 'Shona'),
            ('sd', 'Sindhi'),
            ('so', 'Somali'),
            ('st', 'Southern Sotho'),
            ('es', 'Spanish'),
            ('sq', 'Albanian'),
            ('sc', 'Sardinian'),
            ('sr', 'Serbian'),
            ('ss', 'Swati'),
            ('su', 'Sundanese'),
            ('sw', 'Swahili (macrolanguage)'),
            ('sv', 'Swedish'),
            ('ty', 'Tahitian'),
            ('ta', 'Tamil'),
            ('tt', 'Tatar'),
            ('te', 'Telugu'),
            ('tg', 'Tajik'),
            ('tl', 'Tagalog'),
            ('th', 'Thai'),
            ('ti', 'Tigrinya'),
            ('to', 'Tonga (Tonga Islands)'),
            ('tn', 'Tswana'),
            ('ts', 'Tsonga'),
            ('tk', 'Turkmen'),
            ('tr', 'Turkish'),
            ('tw', 'Twi'),
            ('ug', 'Uighur'),
            ('uk', 'Ukrainian'),
            ('ur', 'Urdu'),
            ('uz', 'Uzbek'),
            ('ve', 'Venda'),
            ('vi', 'Vietnamese'),
            ('vo', 'Volapük'),
            ('wa', 'Walloon'),
            ('wo', 'Wolof'),
            ('xh', 'Xhosa'),
            ('yi', 'Yiddish'),
            ('yo', 'Yoruba'),
            ('za', 'Zhuang'),
            ('zh', 'Chinese'),
            ('zu', 'Zulu');"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 80).await?;
    }

    if version_no < 81 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"ALTER TABLE mm_radio ADD COLUMN IF NOT EXISTS mm_radio_stationuuid text;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_radio ADD COLUMN IF NOT EXISTS mm_radio_country text;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_radio ADD COLUMN IF NOT EXISTS mm_radio_language text;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_radio ADD COLUMN IF NOT EXISTS mm_radio_tags text;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_radio ADD COLUMN IF NOT EXISTS mm_radio_url_resolved text;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            r#"ALTER TABLE mm_metadata_movie 
            ADD COLUMN mm_metadata_movie_primary_lang_gen TEXT 
            GENERATED ALWAYS AS (
                lower(
                    coalesce(
                        mm_metadata_movie_json->>'primary_language',
                        mm_metadata_movie_json->>'original_language',
                        ''
                    )
                )
            ) STORED;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_movie_primary_lang_gen_ndx ON mm_metadata_movie 
            USING btree (mm_metadata_movie_primary_lang_gen);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 81).await?;
    }

    if version_no < 82 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"CREATE EXTENSION IF NOT EXISTS unaccent;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_metadata_movie_fts_ndx;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_metadata_tvshow_fts_ndx;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            r#"CREATE TEXT SEARCH CONFIGURATION public.english_unaccent (COPY = english);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"ALTER TEXT SEARCH CONFIGURATION public.english_unaccent 
            ALTER MAPPING FOR hword, hword_part, word WITH unaccent, english_stem;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_movie_fts_ndx ON mm_metadata_movie 
            USING gin (( setweight(to_tsvector('public.english_unaccent', coalesce(mm_metadata_movie_name, '')), 'A') || ' ' || setweight(to_tsvector('public.english_unaccent', coalesce(mm_metadata_movie_name_alt, '')), 'B') :: tsvector ));"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_tvshow_fts_ndx ON mm_metadata_tvshow 
            USING gin (( setweight(to_tsvector('public.english_unaccent', coalesce(mm_metadata_tvshow_name, '')), 'A') || ' ' || setweight(to_tsvector('public.english_unaccent', coalesce(mm_metadata_tvshow_name_alt, '')), 'B') :: tsvector ));"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS public.mm_downloaded
            (
                mm_download_guid uuid NOT NULL,
                mm_downloaded_url text COLLATE pg_catalog."default" NOT NULL,
                CONSTRAINT mm_downloaded_pkey PRIMARY KEY (mm_download_guid)
            )"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_download_url_ndx ON mm_downloaded 
            USING btree (mm_downloaded_url);"#,
        )
        .execute(&mut *transaction)
        .await?;
        mk_lib_database_cron::mk_lib_database_cron_insert(
            sqlx_pool,
            "iRadio".into(),
            "Populate iRadio".into(),
            true,
            "monthly".into(),
            serde_json::json!({}),
            1,
        )
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 82).await?;
    }

    if version_no < 83 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"UPDATE mm_cron_jobs
            SET mm_cron_json = '{"Type": "radiobrowser", "route_key": "mkiradio"}'::jsonb
            WHERE mm_cron_name = 'iRadio';
            "#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 83).await?;
    }

    if version_no < 84 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"ALTER TABLE mm_media ADD COLUMN IF NOT EXISTS mm_media_share_guid UUID NOT NULL;"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 84).await?;
    }

    if version_no < 85 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS public.mm_media_user_status
            (
                mm_media_user_status_guid uuid NOT NULL,
                mm_media_guid uuid NOT NULL,
                mm_media_timestamp bigint NOT NULL,
                CONSTRAINT mm_media_user_status_guid_pkey PRIMARY KEY (mm_media_user_status_guid)
            )"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(r#"ALTER TABLE mm_media ADD COLUMN IF NOT EXISTS mm_media_blake3 text;"#)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 85).await?;
    }

    if version_no < 86 {
        // The login query filters on `username` before evaluating
        // `crypt(password, ...)`, so without this index every login
        // seq-scans the whole table.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_axum_users_username ON mm_axum_users USING btree (username);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 86).await?;
    }

    if version_no < 87 {
        // The person A-Z / digit filter compares the first character of the
        // name; index that exact expression so the letter/digit buckets use
        // an index scan instead of a seq scan. The `lower()` index cannot
        // serve it: the query must reference the indexed expression exactly,
        // and equality on it is exact under any database collation.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_person_idx_name_first ON mm_metadata_person USING btree (left(lower(coalesce(mm_metadata_person_name, '')), 1));"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 87).await?;
    }

    if version_no < 88 {
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"ALTER TABLE public.mm_metadata_user_status ADD COLUMN mm_status_type_game uuid;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX mm_user_game_status_unique                                                                                                              
         ON public.mm_metadata_user_status (mm_status_user_id, mm_status_type_game);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX mm_user_game_status_game                                                                                                                       
         ON public.mm_metadata_user_status (mm_status_type_game);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 88).await?;
    }

    if version_no < 89 {
        // Performance and cleanup migration (2026-12):
        //
        // Recreate mm_user_profile: migration 53 dropped it together with
        // the legacy user model (mm_user, mm_user_group), but the axum
        // profile code still reads and writes it (profile image URL,
        // pagination count, number-format language — ~35 handlers in
        // mkwebaxum). Until now every settings save failed
        // ("save-failed") and every load silently fell back to defaults.
        //
        // New indexes for the hot query paths found by auditing
        // mk_lib_database's SQL against the live schema dump:
        //   - mm_media class + metadata filter (movie/sports/images list
        //     pages filter mm_media by class on every request)
        //   - mm_media_json->>'Added' (the scanner writes "Added"; the
        //     "recently added" pages and the report list filter/sort on it)
        //   - mm_tv_stations.mm_tv_station_id (the live TV schedule joins
        //     mm_tv_schedule.station_id to it; only the UUID PK existed)
        //   - mm_user_activity.mm_activity_datecreated (retention delete
        //     `datecreated < now() - interval` seq-scanned the table)
        //   - trigram indexes replacing the removed pgroonga `&@` operator
        //     (pg_trgm `%` on movie_name_alt, game system name, person name)
        //
        // Dropped redundant indexes (exact duplicates of constraints or of
        // each other):
        //   - mm_metadata_tvshow_idxgin_localimage_json duplicated
        //     mm_metadata_tvshow_idxgin_json (same mm_metadata_tvshow_json
        //     column despite the name)
        //   - mm_hardware_manu_idx_name / mm_hardware_type_idx_name
        //     duplicated the UNIQUE constraints on the same columns
        //   - mm_metadata_game_systems_info_ndx_name was a second unique
        //     index on gs_game_system_name (system_name_unique exists)
        //
        // Dropped unused objects (verified: no query in the codebase can
        // use them):
        //   - title_search generated columns (simple-config tsvector left
        //     behind when migration 82 replaced the FTS indexes with
        //     english_unaccent expression indexes); search is trigram-based
        //   - the english_unaccent FTS expression indexes (nothing queries
        //     with @@ / tsquery)
        //   - mm_metadata_movie_original_language_lower_ndx (language
        //     filtering uses mm_metadata_movie_primary_lang_gen)
        //   - mm_media_idxgin_ffprobe (ffprobe json is only read/written by
        //     primary key; no @>/? predicate exists)
        //   - whole-column GIN indexes on the media-id jsonb columns of
        //     music/sports: the lookups use `col->'provider' ? $id`, which
        //     a whole-column GIN cannot serve (sports already has
        //     per-provider expression GINs; if the music provider lookup
        //     becomes hot, add per-provider expression GINs then)
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_user_profile (
            mm_user_profile_guid uuid NOT NULL,
            mm_user_profile_name text,
            mm_user_profile_json jsonb
        );"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_user_profile_name_ndx ON mm_user_profile (mm_user_profile_name);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_media_class_metadata_ndx ON mm_media (mm_media_class_enum, mm_media_metadata_guid);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_media_json_added_ndx ON mm_media ((mm_media_json->>'Added'));"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_tv_stations_station_id_ndx ON mm_tv_stations (mm_tv_station_id);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_user_activity_datecreated_ndx ON mm_user_activity (mm_activity_datecreated);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_movie_name_alt_trigram_idx ON mm_metadata_movie USING gist (mm_metadata_movie_name_alt public.gist_trgm_ops);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_game_systems_name_trigram_idx ON mm_metadata_game_systems_info USING gist (gs_game_system_name public.gist_trgm_ops);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_person_name_trigram_idx ON mm_metadata_person USING gist (mm_metadata_person_name public.gist_trgm_ops);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_metadata_tvshow_idxgin_localimage_json;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_hardware_manu_idx_name;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_hardware_type_idx_name;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_metadata_game_systems_info_ndx_name;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_metadata_movie_original_language_lower_ndx;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_metadata_movie_fts_ndx;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_metadata_tvshow_fts_ndx;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_metadata_movie DROP COLUMN IF EXISTS title_search;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"ALTER TABLE mm_metadata_tvshow DROP COLUMN IF EXISTS title_search;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_media_idxgin_ffprobe;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_metadata_music_idxgin_media_id;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(r#"DROP INDEX IF EXISTS mm_metadata_sports_idxgin_media_id;"#)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 89).await?;
    }

    if version_no < 90 {
        // Backfill: users created before mk_lib_database_user_insert granted
        // permissions have no mm_axum_user_permissions row at all, so every
        // rights-protected page 401'd for them. Grant User::View to every
        // existing non-anonymous user missing it (idempotent; the guest row
        // is anonymous and untouched).
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"insert into mm_axum_user_permissions (user_id, token)
               select u.id, 'User::View'
               from mm_axum_users u
               where u.anonymous = false
                 and not exists (
                     select 1 from mm_axum_user_permissions p
                     where p.user_id = u.id and p.token = 'User::View'
                 );"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 90).await?;
    }

    if version_no < 91 {
        // OpenLibrary browse: order works alphabetically by unaccented,
        // lowercased title with a deterministic `key` tiebreaker. The
        // composite btree index keeps deep offset pagination fast; the
        // per-request count(*) is dropped by the caller (fetch limit+1
        // instead). `immutable_unaccent` — the standard IMMUTABLE wrapper
        // around the unaccent extension's C entry point — is a LANGUAGE c
        // function, which only postgres-level rights can create or replace;
        // mk_lib_database_version_schema_admin_setup creates it on the admin
        // pool before this block runs, so the block itself stays runnable as
        // the application role. Index build is one-time and read-only
        // w.r.t. rows.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(r#"CREATE EXTENSION IF NOT EXISTS unaccent;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_openlib_work_title_sort_idx
               ON public.mm_openlib_work (
                   lower(public.immutable_unaccent('unaccent'::regdictionary, data->>'title')),
                   key
               );"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 91).await?;
    }

    if version_no < 92 {
        // User media requests: per-user rows marking media a user has
        // requested, keyed by media type enum + metadata guid. The guid is
        // a UUIDv7 with PG18's native `uuidv7()` column default, so even an
        // insert that omits the guid gets a time-ordered key (app-side
        // `uuid::Uuid::now_v7()` inserts keep working — an explicit value
        // simply overrides the default). `mm_media_requests_user` matches
        // `mm_axum_users.id` (bigint). The timestamp backs the admin
        // "requested when" view. Indexes: the per-user lookup; the unique
        // (user, type, metadata) index — which also makes
        // `insert ... on conflict do nothing` the once-per-title
        // guarantee; and the compound (type, metadata) index for the
        // admin aggregation over one metadata row.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS public.mm_media_user_requests
            (
                mm_media_requests_guid uuid NOT NULL DEFAULT uuidv7(),
                mm_media_requests_user bigint NOT NULL,
                mm_media_type_enum int NOT NULL,
                mm_media_type_metadata uuid NOT NULL,
                mm_media_requests_timestamp timestamptz NOT NULL DEFAULT now(),
                CONSTRAINT mm_media_requests_guid_pkey PRIMARY KEY (mm_media_requests_guid)
            );"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_media_requests_user_ndx
               ON public.mm_media_user_requests (mm_media_requests_user);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_media_user_requests_unique
               ON public.mm_media_user_requests
               (mm_media_requests_user, mm_media_type_enum, mm_media_type_metadata);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_media_type_enum_metadata_ndx
               ON public.mm_media_user_requests (mm_media_type_enum, mm_media_type_metadata);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 92).await?;
    }

    if version_no < 93 {
        // Metadata movie genre filter: the filter used to expand
        // mm_metadata_movie_json->'genres' with jsonb_array_elements per
        // row (no index can serve that shape), so every list read and
        // count seq-scanned the table and expanded every genre array.
        // The stored generated column materializes the genre names with
        // their `name` member lower-cased, and the GIN jsonb_path_ops
        // index serves the `@>` containment the rewritten filter uses
        // (path ops is the @>-only opclass: smaller and faster than the
        // default jsonb_ops for containment). The lower() is COLLATE "C"
        // because generated columns cannot call the collation-dependent
        // lower(); the query side lower-cases the same way (ascii_lower
        // in mk_lib_database_metadata_movie), and TMDB genre names are
        // ASCII, so the case-insensitive semantics are unchanged.
        // immutable_jsonb_lower_names is LANGUAGE sql (unlike the
        // LANGUAGE c immutable_unaccent the application role can create
        // it itself). ADD COLUMN ... GENERATED ... STORED rewrites the
        // table once; the index build locks writes briefly, matching
        // the other version blocks.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE OR REPLACE FUNCTION public.immutable_jsonb_lower_names(j jsonb)
               RETURNS jsonb
               LANGUAGE sql
               IMMUTABLE
               PARALLEL SAFE
               RETURNS NULL ON NULL INPUT
               AS $mkfn$
                   select case
                              when jsonb_typeof(j) <> 'array' then '[]'::jsonb
                              else (
                                  select coalesce(
                                         jsonb_agg(jsonb_set(g, '{name}',
                                                             to_jsonb(lower(g ->> 'name' collate "C")))),
                                         '[]'::jsonb)
                                  from jsonb_array_elements(j) g
                              )
                          end;
               $mkfn$;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"ALTER TABLE mm_metadata_movie
                   ADD COLUMN IF NOT EXISTS mm_metadata_movie_genres_lower_gen jsonb
                   GENERATED ALWAYS AS (
                       public.immutable_jsonb_lower_names(mm_metadata_movie_json -> 'genres')
                   ) STORED;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_movie_genres_lower_gen_ndx
                   ON mm_metadata_movie USING gin (mm_metadata_movie_genres_lower_gen jsonb_path_ops);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 93).await?;
    }

    if version_no < 94 {
        // TV show names were stored with the JSON quotes of their value:
        // mk_lib_database_metadata_tv_insert bound
        // serde_json::Value::to_string() of the TMDB `name`, which
        // serializes a string to `"Name"` (literal double quotes included)
        // into the text column. The insert now binds the plain string (as
        // the movie insert always did); strip the quotes from the rows
        // saved before that fix. title_search is a stored generated column
        // and regenerates automatically on update.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"update mm_metadata_tvshow
               set mm_metadata_tvshow_name = btrim(mm_metadata_tvshow_name, '"')
               where mm_metadata_tvshow_name like '"%'"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 94).await?;
    }

    if version_no < 95 {
        // Resume playback: mm_media_user_status (created unused at version
        // 85) gains the per-user key the resume position needs and the
        // unique (user, media) index the upsert conflicts on. The table
        // has no readers or writers in the codebase yet, so the dedupe
        // below only trims whatever stray rows an experiment left behind:
        // the newest position per (user, media) survives.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"ALTER TABLE mm_media_user_status
                   ADD COLUMN IF NOT EXISTS mm_media_user_id bigint NOT NULL DEFAULT 0;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"DELETE FROM mm_media_user_status
                WHERE mm_media_user_status_guid NOT IN (
                    SELECT DISTINCT ON (mm_media_user_id, mm_media_guid)
                           mm_media_user_status_guid
                      FROM mm_media_user_status
                     ORDER BY mm_media_user_id, mm_media_guid,
                              mm_media_timestamp DESC
                );"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_media_user_status_user_media_unique
                   ON mm_media_user_status (mm_media_user_id, mm_media_guid);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 95).await?;
    }

    if version_no < 96 {
        // Genre filter dropdowns: both genre lists (the metadata movie and
        // the media movie pages) expanded every movie's jsonb with
        // jsonb_array_elements per request — a full table pass that scaled
        // with the library and ran on every list page load. The distinct
        // genre names now live in materialized views; the reader functions
        // (mk_lib_database_metadata_movie_genres,
        // mk_lib_database_media_movie_genres) rebuild them when their
        // refresh stamp ages past the TTL — stale-on-read, and
        // REFRESH ... CONCURRENTLY so readers never block. The stamp table
        // is keyed by view name so future materialized views can reuse it.
        // The unique indexes are what a CONCURRENTLY refresh requires. The
        // media view carries the class enum as a column so the media-side
        // query keeps its per-class scoping (and its "only titles with
        // local media" join) exactly as before. CREATE MATERIALIZED VIEW
        // populates once here; later rebuilds happen reader-side.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mm_mv_refresh_stamps (
                   mm_mv_name text NOT NULL PRIMARY KEY,
                   mm_mv_refreshed_at timestamptz NOT NULL DEFAULT now()
               );"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE MATERIALIZED VIEW IF NOT EXISTS mm_metadata_movie_genres_mv AS
               SELECT DISTINCT genre->>'name' AS genre
               FROM mm_metadata_movie,
                    jsonb_array_elements(mm_metadata_movie_json->'genres') AS genre
               WHERE COALESCE(genre->>'name', '') <> '';"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_metadata_movie_genres_mv_genre_unique
               ON mm_metadata_movie_genres_mv (genre);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE MATERIALIZED VIEW IF NOT EXISTS mm_media_movie_genres_mv AS
               SELECT DISTINCT mm_media.mm_media_class_enum AS class_enum,
                       genre->>'name' AS genre
               FROM mm_media,
                    mm_metadata_movie,
                    jsonb_array_elements(mm_metadata_movie.mm_metadata_movie_json->'genres') AS genre
               WHERE mm_media.mm_media_metadata_guid = mm_metadata_movie.mm_metadata_movie_guid
               AND COALESCE(genre->>'name', '') <> '';"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_media_movie_genres_mv_class_genre_unique
               ON mm_media_movie_genres_mv (class_enum, genre);"#,
        )
        .execute(&mut *transaction)
        .await?;
        // The views are populated by the CREATE above; stamp them so the
        // first reader-side rebuild waits out a full TTL.
        sqlx::query(
            r#"INSERT INTO mm_mv_refresh_stamps (mm_mv_name, mm_mv_refreshed_at)
               VALUES ('mm_metadata_movie_genres_mv', now()),
                      ('mm_media_movie_genres_mv', now())
               ON CONFLICT (mm_mv_name) DO NOTHING;"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 96).await?;
    }

    if version_no < 97 {
        // The openlibrary schema must be owned by the application role
        // (POSTGRES_USER), not a hard-coded username. DDL cannot bind
        // parameters, so interpolate the (trusted, server-side) role name.
        let db_user = std::env::var("POSTGRES_USER").map_err(|e| {
            sqlx::Error::Configuration(format!("POSTGRES_USER not set: {e}").into())
        })?;
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"CREATE SCHEMA IF NOT EXISTS openlibrary AUTHORIZATION "{}";"#,
            db_user
        )))
        .execute(&mut *transaction)
        .await?;
        // Move mm_openlib* tables into the openlibrary schema and rename
        // them (drop the mm_ prefix) first, so the general mm_* move below
        // does not sweep them into mediakraken.
        sqlx::query(
            r#"DO $$
               DECLARE
                   r record;
               BEGIN
                   FOR r IN
                       SELECT c.relname
                       FROM pg_class c
                       JOIN pg_namespace n ON n.oid = c.relnamespace
                       WHERE n.nspname = 'public'
                         AND c.relkind IN ('r', 'p')
                         AND c.relname LIKE 'mm\_openlib%'
                   LOOP
                       EXECUTE format('ALTER TABLE public.%I SET SCHEMA openlibrary', r.relname);
                       EXECUTE format(
                           'ALTER TABLE openlibrary.%I RENAME TO %I',
                           r.relname,
                           substring(r.relname from 4)
                       );
                   END LOOP;
               END
               $$;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(r#"CREATE SCHEMA IF NOT EXISTS mediakraken;"#)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            r#"ALTER DATABASE mkdatabase SET search_path TO mediakraken, musicbrainz, cover_art_archive, openlibrary, public;"#,
        )
        .execute(&mut *transaction)
        .await?;
        // Move every mm_* table and materialized view out of public into
        // the mediakraken schema. Indexes and sequences owned by a table
        // move with it; views and foreign keys reference relations by OID,
        // so they keep resolving.
        sqlx::query(
            r#"DO $$
               DECLARE
                   r record;
               BEGIN
                   FOR r IN
                       SELECT c.relname, c.relkind
                       FROM pg_class c
                       JOIN pg_namespace n ON n.oid = c.relnamespace
                       WHERE n.nspname = 'public'
                         AND c.relkind IN ('r', 'p', 'm')
                         AND c.relname LIKE 'mm\_%'
                   LOOP
                       IF r.relkind = 'm' THEN
                           EXECUTE format(
                               'ALTER MATERIALIZED VIEW public.%I SET SCHEMA mediakraken',
                               r.relname
                           );
                       ELSE
                           EXECUTE format(
                               'ALTER TABLE public.%I SET SCHEMA mediakraken',
                               r.relname
                           );
                       END IF;
                   END LOOP;
               END
               $$;"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 97).await?;
    }

    if version_no < 98 {
        // Language filter dropdowns: same shape as the genre views
        // (version 96). The distinct language codes of the movie data
        // (the generated column the language filter matches on) now live
        // in materialized views; the reader functions
        // (mk_lib_database_metadata_movie_languages,
        // mk_lib_database_media_movie_languages) rebuild them when their
        // refresh stamp ages past the TTL — stale-on-read, and
        // REFRESH ... CONCURRENTLY so readers never block. The version 96
        // stamp table is reused (keyed by view name, as intended); the
        // display-name mapping against mm_languages stays a read-time
        // join, so the views hold codes only. The unique indexes are what
        // a CONCURRENTLY refresh requires. The media view carries the
        // class enum as a column so the media-side query keeps its
        // per-class scoping (and its "only titles with local media"
        // join) exactly like the genre view. Everything is qualified
        // with the mediakraken schema: version 97 moved every mm_*
        // relation there and repointed the database search_path, but
        // this migration's connection can still be on the pre-move
        // search_path, so qualification keeps the upgrade path
        // deterministic. CREATE MATERIALIZED VIEW populates once here;
        // later rebuilds happen reader-side.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE MATERIALIZED VIEW IF NOT EXISTS mediakraken.mm_metadata_movie_languages_mv AS
               SELECT DISTINCT mm_metadata_movie_primary_lang_gen AS language
               FROM mediakraken.mm_metadata_movie
               WHERE mm_metadata_movie_primary_lang_gen <> '';"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_metadata_movie_languages_mv_language_unique
               ON mediakraken.mm_metadata_movie_languages_mv (language);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE MATERIALIZED VIEW IF NOT EXISTS mediakraken.mm_media_movie_languages_mv AS
               SELECT DISTINCT mm_media.mm_media_class_enum AS class_enum,
                       mm_metadata_movie.mm_metadata_movie_primary_lang_gen AS language
               FROM mediakraken.mm_media,
                    mediakraken.mm_metadata_movie
               WHERE mm_media.mm_media_metadata_guid = mm_metadata_movie.mm_metadata_movie_guid
               AND mm_metadata_movie.mm_metadata_movie_primary_lang_gen <> '';"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_media_movie_languages_mv_class_language_unique
               ON mediakraken.mm_media_movie_languages_mv (class_enum, language);"#,
        )
        .execute(&mut *transaction)
        .await?;
        // The views are populated by the CREATE above; stamp them so the
        // first reader-side rebuild waits out a full TTL.
        sqlx::query(
            r#"INSERT INTO mediakraken.mm_mv_refresh_stamps (mm_mv_name, mm_mv_refreshed_at)
               VALUES ('mm_metadata_movie_languages_mv', now()),
                       ('mm_media_movie_languages_mv', now())
               ON CONFLICT (mm_mv_name) DO NOTHING;"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 98).await?;
    }

    if version_no < 99 {
        // Local metadata lookup normalization: the mkmetadata movie
        // name/year match compared LOWER(title) for exact equality, so
        // "The Matrix" never matched "Matrix" and any single punctuation
        // difference — curly vs straight apostrophe, hyphen, accent,
        // "&" vs "and" — broke the match and sent the file off to a
        // remote search. mm_title_normalize folds all of that away:
        // lowercase, strip accents (through the immutable_unaccent
        // wrapper mk_lib_database_version_schema_admin_setup installs),
        // turn "&" into "and", drop quote and dash characters (joining
        // the words around them), collapse any other punctuation to a
        // single space, and drop a leading "the " when something remains
        // after it. The two lookup columns (name, json original_title)
        // become STORED generated columns over it with btree indexes, so
        // the lookup stays an index scan (the column add rewrites the
        // table once, same as the version 93 genre column). LANGUAGE sql
        // so the application role can create the function itself.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE OR REPLACE FUNCTION mediakraken.mm_title_normalize(title_in text)
               RETURNS text
               LANGUAGE sql
               IMMUTABLE
               STRICT
               PARALLEL SAFE
               AS $mkfn$
                   select case
                              when cleaned = '' then lower(btrim(title_in))
                              when cleaned like 'the %' then substring(cleaned from 5)
                              else cleaned
                          end
                   from (select btrim(regexp_replace(
                                   regexp_replace(
                                       regexp_replace(
                                           regexp_replace(
                                               lower(public.immutable_unaccent('unaccent'::regdictionary, title_in)),
                                               '&', ' and ', 'g'),
                                           $re$['‘’‛′´`ʼ']$re$, '', 'g'),
                                       $re$[-‐‑‒–—―−]$re$, '', 'g'),
                                   $re$[^a-z0-9]+$re$, ' ', 'g')) as cleaned
                         ) normalized;
               $mkfn$;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"ALTER TABLE mediakraken.mm_metadata_movie
                   ADD COLUMN IF NOT EXISTS mm_metadata_movie_name_normalized_gen text
                   GENERATED ALWAYS AS (
                       mediakraken.mm_title_normalize(mm_metadata_movie_name)
                   ) STORED;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"ALTER TABLE mediakraken.mm_metadata_movie
                   ADD COLUMN IF NOT EXISTS mm_metadata_movie_original_title_normalized_gen text
                   GENERATED ALWAYS AS (
                       mediakraken.mm_title_normalize(mm_metadata_movie_json ->> 'original_title')
                   ) STORED;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_movie_name_normalized_gen_ndx
                   ON mediakraken.mm_metadata_movie (mm_metadata_movie_name_normalized_gen);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_movie_original_title_normalized_gen_ndx
                   ON mediakraken.mm_metadata_movie (mm_metadata_movie_original_title_normalized_gen);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 99).await?;
    }

    if version_no < 100 {
        // Trigram indexes over the version 99 title-normalization
        // columns: the admin unmatched-media report ranks candidates with
        // pg_trgm's % similarity operator, and it now compares the
        // normalized titles (so "The Matrix" ranks the stored "Matrix"
        // at 100% and apostrophe/accent/punctuation noise disappears).
        // The % operator only stays an index scan when the indexed side
        // has a trigram opclass index of its own — the version 99 btree
        // indexes serve exact normalized equality (the metadata lookup),
        // not similarity — so each normalized column gets a GiST
        // trigram index, mirroring the raw-name index the table already
        // carried.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_movie_name_normalized_gen_trgm
                   ON mediakraken.mm_metadata_movie USING gist (mm_metadata_movie_name_normalized_gen public.gist_trgm_ops);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_movie_original_title_normalized_gen_trgm
                   ON mediakraken.mm_metadata_movie USING gist (mm_metadata_movie_original_title_normalized_gen public.gist_trgm_ops);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 100).await?;
    }

    if version_no < 101 {
        // Genre filter for the metadata TV show list, mirroring the movie
        // genre machinery: a STORED generated column of lower-cased genre
        // names (version 93's immutable_jsonb_lower_names over the TMDB
        // `genres` array) with a GIN containment index, plus a materialized
        // view of the distinct genre names for the filter dropdown (version
        // 96's stale-on-read pattern, keyed in mm_mv_refresh_stamps). The
        // column add rewrites the table once, same as version 93.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"ALTER TABLE mediakraken.mm_metadata_tvshow
                   ADD COLUMN IF NOT EXISTS mm_metadata_tvshow_genres_lower_gen jsonb
                   GENERATED ALWAYS AS (
                       public.immutable_jsonb_lower_names(mm_metadata_tvshow_json -> 'genres')
                   ) STORED;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_tvshow_genres_lower_gen_ndx
                   ON mediakraken.mm_metadata_tvshow USING gin (mm_metadata_tvshow_genres_lower_gen jsonb_path_ops);"#,
        )
        .execute(&mut *transaction)
        .await?;
        // The jsonb_typeof guard keeps a stray non-array `genres` value
        // (the generated column tolerates it; jsonb_array_elements does
        // not) from failing the view build.
        sqlx::query(
            r#"CREATE MATERIALIZED VIEW IF NOT EXISTS mediakraken.mm_metadata_tvshow_genres_mv AS
               SELECT DISTINCT genre->>'name' AS genre
               FROM mediakraken.mm_metadata_tvshow,
                    jsonb_array_elements(CASE
                        WHEN jsonb_typeof(mediakraken.mm_metadata_tvshow.mm_metadata_tvshow_json->'genres') = 'array'
                        THEN mediakraken.mm_metadata_tvshow.mm_metadata_tvshow_json->'genres'
                        ELSE '[]'::jsonb
                    END) AS genre
               WHERE COALESCE(genre->>'name', '') <> '';"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_metadata_tvshow_genres_mv_genre_unique
                   ON mediakraken.mm_metadata_tvshow_genres_mv (genre);"#,
        )
        .execute(&mut *transaction)
        .await?;
        // The view is populated by the CREATE above; stamp it so the first
        // reader-side rebuild waits out a full TTL.
        sqlx::query(
            r#"INSERT INTO mm_mv_refresh_stamps (mm_mv_name, mm_mv_refreshed_at)
               VALUES ('mm_metadata_tvshow_genres_mv', now())
               ON CONFLICT (mm_mv_name) DO NOTHING;"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 101).await?;
    }

    if version_no < 102 {
        // TV show local lookup normalization, mirroring version 99 for
        // movies: the mkmetadata TV name/year match folds "The Matrix"-
        // style differences away the same way via
        // mediakraken.mm_title_normalize, on STORED generated columns
        // with btree indexes so the lookup stays an index scan. The alt
        // column covers foreign shows filed under their original name
        // (the TV counterpart of the movie original_title column). The
        // column adds rewrite the table once each, same as version 99.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"ALTER TABLE mediakraken.mm_metadata_tvshow
                   ADD COLUMN IF NOT EXISTS mm_metadata_tvshow_name_normalized_gen text
                   GENERATED ALWAYS AS (
                       mediakraken.mm_title_normalize(mm_metadata_tvshow_name)
                   ) STORED;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"ALTER TABLE mediakraken.mm_metadata_tvshow
                   ADD COLUMN IF NOT EXISTS mm_metadata_tvshow_name_alt_normalized_gen text
                   GENERATED ALWAYS AS (
                       mediakraken.mm_title_normalize(mm_metadata_tvshow_name_alt)
                   ) STORED;"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_tvshow_name_normalized_gen_ndx
                   ON mediakraken.mm_metadata_tvshow (mm_metadata_tvshow_name_normalized_gen);"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS mm_metadata_tvshow_name_alt_normalized_gen_ndx
                   ON mediakraken.mm_metadata_tvshow (mm_metadata_tvshow_name_alt_normalized_gen);"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 102).await?;
    }

    if version_no < 103 {
        // Infrared remote control codes imported by mkircodes from the irdb
        // master branch (https://github.com/probonopd/irdb): one row per
        // function entry in the repo's
        // codes/<manufacturer>/<devicetype>/<device>,<subdevice>.csv files.
        // The unique index is the table's grain: crowd-sourced files repeat
        // rows and reuse one function number for several function names
        // (e.g. the Bose files), so only the full tuple is unique. mkircodes
        // replaces the whole table on every import, so the index never sees
        // an upsert conflict; it just keeps duplicates out.
        let mut transaction = sqlx_pool.begin().await?;
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS mediakraken.mm_ir_codes (
                mk_ir_code_guid uuid NOT NULL,
                mk_ir_code_manufacturer text NOT NULL,
                mk_ir_code_devicetype text NOT NULL,
                mk_ir_code_protocol text NOT NULL,
                mk_ir_code_device integer NOT NULL,
                mk_ir_code_subdevice integer NOT NULL,
                mk_ir_code_function_name text NOT NULL,
                mk_ir_code_function integer NOT NULL
            );"#,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS mm_ir_codes_key_ndx ON mediakraken.mm_ir_codes (
                mk_ir_code_manufacturer,
                mk_ir_code_devicetype,
                mk_ir_code_protocol,
                mk_ir_code_device,
                mk_ir_code_subdevice,
                mk_ir_code_function_name,
                mk_ir_code_function
            );"#,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        mk_lib_database_version_update(sqlx_pool, 103).await?;
    }

    if version_no < 104 {
        // Last sign-in IP per user: recorded on every successful login so
        // the admin pages can show where a user last connected from even
        // after their session row is gone.
        sqlx::query(
            r#"ALTER TABLE mediakraken.mm_axum_users ADD COLUMN IF NOT EXISTS last_ip character varying(64);"#,
        )
        .execute(sqlx_pool)
        .await?;
        mk_lib_database_version_update(sqlx_pool, 104).await?;
    }

    if version_no < 105 {
        // Raw IR signal timings (pulse/gap text) for a code entry, next to
        // the function columns imported from irdb. Nullable: entries
        // without timings, and rows written before this version, stay NULL.
        sqlx::query(
            r#"ALTER TABLE mediakraken.mm_ir_codes ADD COLUMN IF NOT EXISTS mk_ir_code_raw_timings text;"#,
        )
        .execute(sqlx_pool)
        .await?;
        mk_lib_database_version_update(sqlx_pool, 105).await?;
    }

    // TODO, movie alt name, tv alt name and person alt name cleanup

    Ok(true)
}

pub async fn mk_lib_database_version_update(
    sqlx_pool: &sqlx::PgPool,
    version_number: i32,
) -> Result<(), sqlx::Error> {
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(r#"update mm_version set mm_version_number = $1"#)
        .bind(version_number)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

/// Postgres-level prerequisites of the version schema: the statements in
/// [`mk_lib_database_update_schema`] that the application role (the
/// POSTGRES_USER, e.g. metaman) cannot execute itself — installing the
/// unaccent extension and the LANGUAGE c `immutable_unaccent` wrapper
/// around its C entry point (creating or replacing a C function requires
/// postgres-level rights).
///
/// mkinit runs this on its admin pool (POSTGRES_USER_ADMIN) before the
/// version schema itself, so every version block can then run as the
/// application role and the objects it creates end up owned by it.
pub async fn mk_lib_database_version_schema_admin_setup(
    sqlx_pool: &sqlx::PgPool,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"CREATE EXTENSION IF NOT EXISTS unaccent;"#)
        .execute(sqlx_pool)
        .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION public.immutable_unaccent(regdictionary, text)
           RETURNS text
           LANGUAGE c IMMUTABLE STRICT PARALLEL SAFE
           AS '$libdir/unaccent', 'unaccent_dict';"#,
    )
    .execute(sqlx_pool)
    .await?;
    // pg_stat_statements backs the admin performance page's slowest-query
    // table. The CNPG cluster preloads it (shared_preload_libraries); this
    // installs the extension so every deployment has the stats view.
    sqlx::query(r#"CREATE EXTENSION IF NOT EXISTS pg_stat_statements WITH SCHEMA pg_catalog;"#)
        .execute(sqlx_pool)
        .await?;
    // The extension is relocatable (the control file says so): one created
    // by an older setup or by hand stays in whatever schema its CREATE
    // EXTENSION ran in, and IF NOT EXISTS does not move it. Move it to
    // pg_catalog so the schema is stable across deployments (a no-op when
    // it is already there); the performance page resolves the schema from
    // pg_extension either way.
    sqlx::query(r#"ALTER EXTENSION pg_stat_statements SET SCHEMA pg_catalog;"#)
        .execute(sqlx_pool)
        .await?;
    // The mediakraken schema can pre-date the migrations (it was created by
    // hand under the postgres superuser); the application role then lacks
    // CREATE on it and the version schema cannot ALTER TABLE ... SET SCHEMA
    // into it. Re-own it to the application role so the version blocks can
    // run entirely as that role. No-op when the schema does not exist yet
    // (a fresh database creates it inside the migration) or is already
    // owned by the application role.
    let db_user = std::env::var("POSTGRES_USER")
        .map_err(|e| sqlx::Error::Configuration(format!("POSTGRES_USER not set: {e}").into()))?;
    let quoted_user = format!("'{}'", db_user.replace('\'', "''"));
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"DO $$
           BEGIN
               IF EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = 'mediakraken') THEN
                   EXECUTE format('ALTER SCHEMA mediakraken OWNER TO %I', {quoted_user});
               END IF;
           END
           $$;"#
    )))
    .execute(sqlx_pool)
    .await?;
    Ok(())
}
