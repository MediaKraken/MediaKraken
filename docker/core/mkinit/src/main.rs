use std::env;
use std::error::Error;
use std::process::{Command, Stdio};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    // connect to db and do a version check and upgrade if needed. The
    // migrations run on the application role's rw pool, so every object they
    // create ends up owned by the application role; the ro pool is only used
    // for the db-exists check below.
    let (sqlx_pool_rw, sqlx_pool_ro) =
        mk_lib_database::mk_lib_database::mk_lib_database_open_pool(4, 120)
            .await
            .map_err(|e| format!("failed to open database pool: {e}"))?;
    // A few schema statements need postgres-level rights the application
    // role does not have (CREATE EXTENSION and LANGUAGE c functions), so run
    // just those on the admin pool with the admin credentials, mirroring the
    // POSTGRES_USER_ADMIN/POSTGRES_PASSWORD_ADMIN pattern used by
    // mkmusicbrainz. Everything else in the version schema runs as the
    // application role below.
    let admin_user =
        env::var("POSTGRES_USER_ADMIN").map_err(|e| format!("POSTGRES_USER_ADMIN not set: {e}"))?;
    let admin_pass = env::var("POSTGRES_PASSWORD_ADMIN")
        .map_err(|e| format!("POSTGRES_PASSWORD_ADMIN not set: {e}"))?;
    let (admin_pool_rw, _admin_pool_ro) =
        mk_lib_database::mk_lib_database::mk_lib_database_open_pool_as(
            4,
            120,
            &admin_user,
            &admin_pass,
        )
        .await
        .map_err(|e| format!("failed to open admin database pool: {e}"))?;
    // see if db exists
    let db_exists = mk_lib_database::mk_lib_database_postgresql::mk_lib_database_table_exists(
        &sqlx_pool_ro,
        "mm_version",
    )
    .await?;
    if !db_exists {
        let db_pass = env::var("POSTGRES_PASSWORD")?;
        let postgres_user =
            env::var("POSTGRES_USER").map_err(|e| format!("POSTGRES_USER not set: {e}"))?;
        let output = Command::new("psql")
            .env("PGPASSWORD", &db_pass)
            .args([
                "-h",
                "pgcluster-with-metrics-rw.cnpg-system",
                "-U",
                postgres_user.as_str(),
                "-d",
                "mkdatabase",
                "-f",
                "/scripts/create_schema.sql",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()?;
        let stdout: String = String::from_utf8(output.stdout)?;
        if !stdout.is_empty() {
            println!("create_schema.sql stdout:\n{stdout}");
        }
        let stderr: String = String::from_utf8(output.stderr)?;

        // Surface a failed schema creation directly instead of relying on the version check below to catch it.
        if !output.status.success() {
            let message = format!(
                "create_schema.sql exited with status {}:\n{}",
                output.status,
                stderr.trim()
            );
            eprintln!("{message}");
            return Err(std::io::Error::other("database initialization script failed").into());
        }

        if !stderr.is_empty() {
            println!("create_schema.sql stderr:\n{stderr}");
        }
    }
    // postgres-level schema prerequisites (CREATE EXTENSION, LANGUAGE c
    // functions) on the admin pool first, then the version schema itself as
    // the application role.
    mk_lib_database::mk_lib_database_version_schema::mk_lib_database_version_schema_admin_setup(
        &admin_pool_rw,
    )
    .await?;
    mk_lib_database::mk_lib_database_version::mk_lib_database_version_check(&sqlx_pool_rw, true)
        .await?;
    // Schema is up to date. Stay running instead of exiting so the
    // Deployment pod stays Ready and k8s does not keep recreating it.
    // A new image is picked up on the next `kubectl rollout restart`,
    // which re-runs the version check above.
    println!("database schema up to date; idling until pod is replaced");
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    }
}
