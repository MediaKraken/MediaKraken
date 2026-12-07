//! Per-user profile settings (profile image URL, pagination count,
//! number-format language, ...), keyed by profile name (`axum_user_{id}`).
//!
//! NOTE: migration 53 dropped `mm_user_profile` together with the legacy
//! user model, which silently broke every save (mkwebaxum profile handlers
//! redirect to `?error=save-failed`) and made every load fall back to
//! defaults. Migration 89 recreates the table; these functions target it
//! again as-is.

pub async fn mk_lib_database_user_profile_insert(
    sqlx_pool: &sqlx::PgPool,
    profile_name: String,
    profile_json: serde_json::Value,
) -> Result<uuid::Uuid, sqlx::Error> {
    let new_guid = uuid::Uuid::now_v7();
    let mut transaction = sqlx_pool.begin().await?;
    sqlx::query(
        r#"insert into mm_user_profile(mm_user_profile_guid, mm_user_profile_name, mm_user_profile_json) values($1, $2, $3)"#,
    )
    .bind(new_guid)
    .bind(profile_name)
    .bind(profile_json)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(new_guid)
}

/// The string value of one key of the first profile row (ordered by guid)
/// of the given profile name; `None` when the profile or the key does not
/// exist.
pub async fn mk_lib_database_user_profile_json_key(
    sqlx_pool: &sqlx::PgPool,
    profile_name: &str,
    json_key: &str,
) -> Result<Option<String>, sqlx::Error> {
    let value: Option<Option<String>> = sqlx::query_scalar(
        r#"select mm_user_profile_json ->> $2
           from mm_user_profile
           where mm_user_profile_name = $1
           order by mm_user_profile_guid
           limit 1"#,
    )
    .bind(profile_name)
    .bind(json_key)
    .fetch_optional(sqlx_pool)
    .await?;
    Ok(value.flatten())
}

/// Upsert one key of a user profile: the profile is matched by name
/// (first row ordered by guid); the key is merged into the profile object
/// (a non-object profile is reset first) in a short transaction, or a new
/// profile row with a guid v7 is inserted.
pub async fn mk_lib_database_user_profile_upsert_json_key(
    sqlx_pool: &sqlx::PgPool,
    profile_name: &str,
    json_key: &str,
    json_value: serde_json::Value,
) -> Result<(), sqlx::Error> {
    #[derive(sqlx::FromRow)]
    struct ProfileRow {
        mm_user_profile_guid: uuid::Uuid,
        mm_user_profile_json: Option<serde_json::Value>,
    }

    let existing_profile: Option<ProfileRow> = sqlx::query_as(
        r#"select mm_user_profile_guid, mm_user_profile_json
           from mm_user_profile
           where mm_user_profile_name = $1
           order by mm_user_profile_guid
           limit 1"#,
    )
    .bind(profile_name)
    .fetch_optional(sqlx_pool)
    .await?;

    let mut transaction = sqlx_pool.begin().await?;

    if let Some(existing_profile) = existing_profile {
        let mut profile_json = existing_profile
            .mm_user_profile_json
            .unwrap_or_else(|| serde_json::json!({}));

        if !profile_json.is_object() {
            profile_json = serde_json::json!({});
        }

        if let Some(profile_object) = profile_json.as_object_mut() {
            profile_object.insert(json_key.to_string(), json_value);
        }

        sqlx::query(
            r#"update mm_user_profile
               set mm_user_profile_json = $2
               where mm_user_profile_guid = $1"#,
        )
        .bind(existing_profile.mm_user_profile_guid)
        .bind(profile_json)
        .execute(&mut *transaction)
        .await?;
    } else {
        let mut profile_object = serde_json::Map::new();
        profile_object.insert(json_key.to_string(), json_value);
        sqlx::query(
            r#"insert into mm_user_profile (
                mm_user_profile_guid,
                mm_user_profile_name,
                mm_user_profile_json
            )
            values ($1, $2, $3)"#,
        )
        .bind(uuid::Uuid::now_v7())
        .bind(profile_name)
        .bind(serde_json::Value::Object(profile_object))
        .execute(&mut *transaction)
        .await?;
    }

    transaction.commit().await?;
    Ok(())
}
