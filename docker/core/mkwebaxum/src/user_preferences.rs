use num_format::Locale;
use serde_json::Value;
use sqlx::postgres::PgPool;

pub const DEFAULT_PAGINATION_COUNT: i64 = 30;
pub const MIN_PAGINATION_COUNT: i64 = 5;
pub const MAX_PAGINATION_COUNT: i64 = 200;
pub const DEFAULT_NUMBER_FORMAT_LANGUAGE: &str = "en";

pub fn normalize_pagination_count(value: i64) -> i64 {
    value.clamp(MIN_PAGINATION_COUNT, MAX_PAGINATION_COUNT)
}

pub fn normalize_number_format_language(value: &str) -> String {
    if value.trim().is_empty() {
        DEFAULT_NUMBER_FORMAT_LANGUAGE.to_string()
    } else {
        value.trim().to_lowercase()
    }
}

#[allow(dead_code)]
pub fn number_format_locale_for_language(language: &str) -> Locale {
    let normalized = normalize_number_format_language(language);
    Locale::from_name(&normalized).unwrap_or(Locale::en)
}

pub async fn load_user_pagination_count(
    sqlx_pool: &PgPool,
    user_id: i64,
) -> Result<i64, sqlx::Error> {
    let profile_name = profile_name_for_user(user_id);
    let row = mk_lib_database::mk_lib_database_user_profile::mk_lib_database_user_profile_json_key(
        sqlx_pool,
        &profile_name,
        "pagination_count",
    )
    .await?;

    let pagination_count = row
        .and_then(|value| value.parse::<i64>().ok())
        .map(normalize_pagination_count)
        .unwrap_or(DEFAULT_PAGINATION_COUNT);

    Ok(pagination_count)
}

pub async fn upsert_user_pagination_count(
    sqlx_pool: &PgPool,
    user_id: i64,
    pagination_count: i64,
) -> Result<(), sqlx::Error> {
    let profile_name = profile_name_for_user(user_id);
    let normalized = normalize_pagination_count(pagination_count);
    mk_lib_database::mk_lib_database_user_profile::mk_lib_database_user_profile_upsert_json_key(
        sqlx_pool,
        &profile_name,
        "pagination_count",
        Value::Number(normalized.into()),
    )
    .await
}

pub async fn load_user_number_format_language(
    sqlx_pool: &PgPool,
    user_id: i64,
) -> Result<String, sqlx::Error> {
    let profile_name = profile_name_for_user(user_id);
    let row = mk_lib_database::mk_lib_database_user_profile::mk_lib_database_user_profile_json_key(
        sqlx_pool,
        &profile_name,
        "default_number_format_language",
    )
    .await?;

    let language = row
        .map(|value| normalize_number_format_language(&value))
        .unwrap_or_else(|| DEFAULT_NUMBER_FORMAT_LANGUAGE.to_string());

    Ok(language)
}

pub async fn upsert_user_number_format_language(
    sqlx_pool: &PgPool,
    user_id: i64,
    default_language: &str,
) -> Result<(), sqlx::Error> {
    let profile_name = profile_name_for_user(user_id);
    let normalized_language = normalize_number_format_language(default_language);
    mk_lib_database::mk_lib_database_user_profile::mk_lib_database_user_profile_upsert_json_key(
        sqlx_pool,
        &profile_name,
        "default_number_format_language",
        Value::String(normalized_language),
    )
    .await
}

/// Build the pagination bar with the user's configured number-format
/// language applied to the page numbers and the "Showing X - Y of Z"
/// range (the shared builder falls back to the server locale when the
/// profile setting is unreadable). Every paginated list page renders
/// through this so the numbers follow the same i18n setting as the rest
/// of the user's formatted values.
pub async fn paginate_for_user(
    sqlx_pool: &PgPool,
    user_id: i64,
    total_items: i64,
    page: i64,
    base_url: String,
    starts_with: Option<&str>,
    pagination_count: i64,
) -> Result<String, Box<dyn std::error::Error>> {
    let language = load_user_number_format_language(sqlx_pool, user_id)
        .await
        .unwrap_or_else(|_| DEFAULT_NUMBER_FORMAT_LANGUAGE.to_string());
    mk_lib_common::mk_lib_common_pagination::mk_lib_common_paginate_with_locale(
        total_items,
        page,
        base_url,
        starts_with,
        pagination_count,
        Some(&language),
    )
    .await
}

/// Format a pagination number (page index, item range) with the user's
/// number-format language — the list pages that build their pagination
/// bar locally (movie/TV/game metadata, movie media) route their display
/// numbers through here so they match the shared builder's output.
pub fn format_pagination_number(value: i64, locale_name: &str) -> String {
    mk_lib_common::mk_lib_common_internationalization::mk_lib_common_internationalization_number_format_locale(
        value,
        Some(locale_name),
    )
}

fn profile_name_for_user(user_id: i64) -> String {
    format!("axum_user_{}", user_id)
}
