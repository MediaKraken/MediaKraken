use mk_lib_database::database_metadata::mk_lib_database_metadata_download_queue::DBDownloadQueueByProviderList;
use mk_lib_guessit::{Guess, guess};
use serde_json::json;
use std::error::Error;
use std::path::Path;

use crate::base::metadata_debug_log;

pub async fn metadata_guessit(
    sqlx_pool: &sqlx::PgPool,
    download_data: &DBDownloadQueueByProviderList,
    mut metadata_last_title: String,
    mut metadata_last_year: i32,
    mut metadata_last_uuid: uuid::Uuid,
) -> Result<Guess, Box<dyn Error>> {
    let mut metadata_uuid: uuid::Uuid = uuid::Uuid::nil();
    // check for dupes by name/year
    let download_path = download_data
        .mm_download_path
        .as_ref()
        .ok_or("mm_download_path missing from download queue record")?;
    let file_name = Path::new(download_path)
        .file_name()
        .ok_or("download path has no file component")?
        .to_str()
        .ok_or("download path is not valid UTF-8")?
        .to_string();
    // guess() never fails; a name with no parseable title yields no title,
    // which is handled by the else branch below like the old
    // torrent_name_parser error path did.
    let guessit_data: Guess = guess(&file_name);
    let title: &str = guessit_data.title.as_deref().unwrap_or("");
    if !title.is_empty() {
        let year = parsed_year(&guessit_data);
        metadata_debug_log(json!({
            "Type": "Guessit",
            "Module": std::module_path!(),
            "DL Guid": download_data.mm_download_guid,
            "FileName": file_name,
            "Title": title,
            "Year": year,
        }))
        .await;
        let title_lower = title.to_lowercase();
        if year.is_some() {
            if title_lower == metadata_last_title && year == Some(metadata_last_year) {
                // matches last media scanned, so set with that metadata id
                metadata_uuid = metadata_last_uuid;
            }
        } else if title_lower == metadata_last_title {
            // matches last media scanned, so set with that metadata id
            metadata_uuid = metadata_last_uuid;
        }
        // allow none to be set so unmatched stuff can work for skipping
        metadata_last_uuid = metadata_uuid;
        metadata_last_title = title_lower;
        metadata_last_year = year.unwrap_or(0);
    } else {
        metadata_debug_log(json!({
            "Type": "GuessitEmpty",
            "Module": std::module_path!(),
            "DL Guid": download_data.mm_download_guid,
            "FileName": file_name,
            "Note": "no parseable title; row dead-lettered to ZZ",
        }))
        .await;
        mk_lib_database::database_metadata::mk_lib_database_metadata_download_queue::mk_lib_database_metadata_download_queue_update_provider(
            sqlx_pool,
            "ZZ".to_string(),
            download_data.mm_download_guid,
        )
        .await?;
    }
    //Ok((metadata_uuid, guessit_data))
    Ok(guessit_data)
}

/// The single year of a parsed title, if any.
///
/// `Guess::year` is already a plain integer (guessit reports year ranges
/// as a separate property), so this only narrows i64 -> i32 for the
/// callers, mirroring the old `torrent_name_parser` `year() -> Option<i32>`
/// behavior.
pub(crate) fn parsed_year(parsed: &Guess) -> Option<i32> {
    parsed.year.and_then(|year| i32::try_from(year).ok())
}

// Cross-platform by construction: treats both '/' and '\\' as separators and
// reports no filename for directory paths (trailing separator) or empty input.
fn extract_filename(path: &str) -> Option<String> {
    if path.is_empty() || path.ends_with('/') || path.ends_with('\\') {
        return None;
    }
    path.rsplit(['/', '\\']).next().map(str::to_string)
}

fn compare_titles_and_years(
    title1: &str,
    year1: Option<i32>,
    title2: &str,
    year2: Option<i32>,
) -> bool {
    let title_match = title1.to_lowercase() == title2.to_lowercase();
    match (year1, year2) {
        (Some(y1), Some(y2)) => title_match && y1 == y2,
        _ => title_match,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_filename_from_full_path() {
        assert_eq!(
            extract_filename("/path/to/file.mp4"),
            Some("file.mp4".to_string())
        );
    }

    #[test]
    fn test_extract_filename_from_bare_name() {
        assert_eq!(extract_filename("file.mp4"), Some("file.mp4".to_string()));
    }

    #[test]
    fn test_extract_filename_from_path_with_trailing_slash() {
        assert_eq!(extract_filename("/path/to/"), None);
    }

    #[test]
    fn test_extract_filename_from_empty_path() {
        assert_eq!(extract_filename(""), None);
    }

    #[test]
    fn test_extract_filename_from_unix_path() {
        assert_eq!(
            extract_filename("Movies/Matrix, The (1999)/matrix.mp4"),
            Some("matrix.mp4".to_string())
        );
    }

    #[test]
    fn test_extract_filename_from_windows_path() {
        assert_eq!(
            extract_filename(r"C:\Movies\Matrix\matrix.mp4"),
            Some("matrix.mp4".to_string())
        );
    }

    #[test]
    fn test_compare_titles_match_same_case() {
        assert!(compare_titles_and_years(
            "The Matrix",
            None,
            "The Matrix",
            None
        ));
    }

    #[test]
    fn test_compare_titles_match_different_case() {
        assert!(compare_titles_and_years(
            "the matrix",
            None,
            "THE MATRIX",
            None
        ));
    }

    #[test]
    fn test_compare_titles_match_with_year() {
        assert!(compare_titles_and_years(
            "The Matrix",
            Some(1999),
            "the matrix",
            Some(1999)
        ));
    }

    #[test]
    fn test_compare_titles_mismatch_year() {
        assert!(!compare_titles_and_years(
            "The Matrix",
            Some(1999),
            "the matrix",
            Some(1998)
        ));
    }

    #[test]
    fn test_compare_titles_mismatch_title() {
        assert!(!compare_titles_and_years(
            "The Matrix",
            None,
            "Star Wars",
            None
        ));
    }

    #[test]
    fn test_compare_titles_one_year_some_other_none() {
        assert!(compare_titles_and_years(
            "The Matrix",
            Some(1999),
            "the matrix",
            None
        ));
    }

    #[test]
    fn test_compare_titles_both_year_none() {
        assert!(compare_titles_and_years(
            "The Matrix",
            None,
            "the matrix",
            None
        ));
    }

    #[test]
    fn test_guess_basic() {
        let metadata = guess("The.Matrix.1999.1080pBluRay.x264");
        assert_eq!(metadata.title.as_deref(), Some("The Matrix"));
    }

    #[test]
    fn test_guess_with_year() {
        let metadata = guess("Movie.Name.2020.720p.Webrip");
        assert_eq!(metadata.title.as_deref(), Some("Movie Name"));
        assert_eq!(parsed_year(&metadata), Some(2020));
    }

    #[test]
    fn test_guess_spongebob() {
        let metadata = guess("SpongeBob.SquarePants.S01E01");
        assert_eq!(metadata.title.as_deref(), Some("SpongeBob SquarePants"));
    }

    #[test]
    fn test_guess_invalid() {
        // guess() never fails; an unparseable name yields no title
        let metadata = guess("");
        assert!(metadata.title.is_none());
    }
}
