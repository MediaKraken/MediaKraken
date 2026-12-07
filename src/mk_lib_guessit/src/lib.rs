//! # mk_lib_guessit
//!
//! A pragmatic Rust port of the [guessit](https://github.com/guessit-io/guessit)
//! media-filename parser core, replacing the optional `mkguessitrest` Python
//! service (see `TODO.md`: "rewrite into rust lib, src/mk_lib_guessit").
//!
//! [`guess`] takes a filename (or path / release name) and returns a
//! [`Guess`] that serializes to the same guessit match-object shape:
//! snake_case keys, canonical values ("Blu-ray", "H.264", "Dolby Digital
//! Plus", ISO language codes, ...), single values as scalars and multi
//! values as arrays.
//!
//! ```
//! let g = mk_lib_guessit::guess("The.Matrix.1999.1080p.BluRay.x264-GRP.mkv");
//! assert_eq!(g.title.as_deref(), Some("The Matrix"));
//! assert_eq!(g.year, Some(1999));
//! assert_eq!(g.screen_size.as_deref(), Some("1080p"));
//! assert_eq!(g.source.as_deref(), Some("Blu-ray"));
//! assert_eq!(g.video_codec.as_deref(), Some("H.264"));
//! assert_eq!(g.release_group.as_deref(), Some("GRP"));
//! assert_eq!(g.container.as_deref(), Some("mkv"));
//! ```
//!
//! ## Fidelity
//!
//! Canonical values and rule tables are ported from guessit 4.5.5 (its
//! `config/options.json` advanced_config plus the `rules/properties`
//! modules). The integration test in `tests/parity.rs` verifies every
//! implemented key against real guessit 4.5.5 output for the committed
//! corpus in `tests/data/guessit_corpus.json`.
//!
//! ## Scope / documented deviations
//!
//! Implemented keys: title, type, year, season, episode, episode_title,
//! part, cd, version, screen_size, source, video_codec, video_profile,
//! audio_codec, audio_channels, audio_profile, color_depth, other,
//! edition, release_group, streaming_service, language, container.
//!
//! Not implemented (guessit has them, this port does not): mimetype,
//! date, genre, country, imdb_id, aspect_ratio, frame_rate, size, crc32,
//! website, volume, bit_rate, bonus, art, proper_count, expected_title,
//! episode ranges (`S01E01-E10` expansion), episode words beyond the
//! English/Germanic set, and the pycountry-driven full language list (a
//! common subset is ported). Some guessit context tags (`has-neighbor`,
//! weak matches) are approximated by separator-bounded word matching, so
//! a few ambiguous bare tokens guessit would reject (e.g. "Real" alone,
//! "Scr", "Ultra", "CC", "SE", "OU", "TB", "LR", "WS") are deliberately
//! not matched. AV1 is matched as a video codec (guessit 4.5.5 does not).
//!
//! This library is framework-agnostic and side-effect free, per the
//! repository's shared-library rules.

mod extract;
mod tables;
mod title;

use serde::{Deserialize, Serialize};

/// The kind of media a filename describes (guessit's `type` key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaType {
    /// A movie (or anything without season/episode information).
    #[default]
    Movie,
    /// A TV episode / season release.
    Episode,
}

/// guessit's `episode`: a single episode number, or several for
/// multi-episode releases (`S01E01E02` -> `[1, 2]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Episode {
    /// One episode number.
    Single(i64),
    /// Several episode numbers (multi-episode releases).
    Multiple(Vec<i64>),
}

impl Episode {
    /// The episode numbers as a slice (one element for [`Episode::Single`]).
    pub fn as_slice(&self) -> &[i64] {
        match self {
            Episode::Single(one) => std::slice::from_ref(one),
            Episode::Multiple(many) => many,
        }
    }
}

/// A multi-valued guessit key (`audio_codec`, `other`, `edition`):
/// serializes as a bare scalar for one value and as a JSON array for
/// several, matching guessit's output shape.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Multi(pub Vec<String>);

impl Multi {
    /// Append a value, ignoring duplicates (guessit never repeats a key
    /// value; e.g. "Real-Proper" + "Proper" both mean one "Proper").
    pub fn push(&mut self, value: impl Into<String>) {
        let value = value.into();
        if !self.0.contains(&value) {
            self.0.push(value);
        }
    }
}

impl Serialize for Multi {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0.as_slice() {
            [one] => serializer.serialize_str(one),
            many => many.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Multi {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Helper {
            One(String),
            Many(Vec<String>),
        }
        Ok(match Helper::deserialize(deserializer)? {
            Helper::One(one) => Multi(vec![one]),
            Helper::Many(many) => Multi(many),
        })
    }
}

/// One parsed filename: the guessit match object.
///
/// Every field is optional except `guess_type` (guessit always reports a
/// type, defaulting to `movie`). Fields serialize under their guessit key
/// names; `None` values are omitted, exactly like guessit's JSON output.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Guess {
    /// The cleaned title (separators turned into spaces, junk removed).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// `movie` or `episode`.
    #[serde(rename = "type")]
    pub guess_type: MediaType,
    /// Four-digit release year.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i64>,
    /// Season number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<i64>,
    /// Episode number(s).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<Episode>,
    /// Title of the episode (e.g. after `05x02 - `).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode_title: Option<String>,
    /// Part number (`part1`, `pt. 2`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<i64>,
    /// CD number (`cd1`, `cd2-of-3`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cd: Option<i64>,
    /// Version (`05v2` -> 2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    /// Resolution in canonical form: `480p`..`4320p`, `1080i`, or
    /// `WxH` for non-standard sizes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen_size: Option<String>,
    /// Source in canonical form: `Blu-ray`, `Ultra HD Blu-ray`, `Web`,
    /// `HDTV`, `DVD`, ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Video codec in canonical form: `H.264`, `H.265`, `Xvid`, ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<String>,
    /// Video profile: `Advanced Video Codec High Definition`, `High`, ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_profile: Option<String>,
    /// Audio codec(s): `Dolby Digital Plus`, `DTS-HD`, `FLAC`, ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_codec: Option<Multi>,
    /// Audio channels: `1.0`, `2.0`, `5.1`, `7.1`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_channels: Option<String>,
    /// Audio profile: `Master Audio`, `Extended Surround`, ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_profile: Option<String>,
    /// Color depth: `8-bit`, `10-bit`, `12-bit`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_depth: Option<String>,
    /// Misc release markers: `Proper`, `Rip`, `Remux`, `HDR10`,
    /// `Dolby Vision`, `Dual Audio`, ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other: Option<Multi>,
    /// Edition: `Extended`, `Remastered`, `Director's Cut`, ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<Multi>,
    /// Release group (`-GRP`, `[SubGroup]`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_group: Option<String>,
    /// Streaming service: `Amazon Prime`, `Netflix`, ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streaming_service: Option<String>,
    /// Language as an ISO 639 code (`en`, `de`, `fr`, `mul`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// File container from the extension (`mkv`, `avi`, `rar`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
}

/// Parse a filename, file path, or release name the way guessit would.
///
/// Paths are reduced to their last component (`/` or `\` separated)
/// before parsing, matching guessit's filepath support.
pub fn guess(filename: &str) -> Guess {
    extract::parse(filename)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_guess_basic_movie() {
        let g = guess("The.Matrix.1999.1080p.BluRay.x264-GRP.mkv");
        assert_eq!(g.title.as_deref(), Some("The Matrix"));
        assert_eq!(g.year, Some(1999));
        assert_eq!(g.screen_size.as_deref(), Some("1080p"));
        assert_eq!(g.source.as_deref(), Some("Blu-ray"));
        assert_eq!(g.video_codec.as_deref(), Some("H.264"));
        assert_eq!(g.release_group.as_deref(), Some("GRP"));
        assert_eq!(g.container.as_deref(), Some("mkv"));
        assert_eq!(g.guess_type, MediaType::Movie);
    }

    #[test]
    fn test_guess_episode() {
        let g = guess("Show.S01E02.720p.WEB-DL.x264-GROUP.mkv");
        assert_eq!(g.title.as_deref(), Some("Show"));
        assert_eq!(g.season, Some(1));
        assert_eq!(g.episode, Some(Episode::Single(2)));
        assert_eq!(g.guess_type, MediaType::Episode);
    }

    #[test]
    fn test_guess_multi_episode() {
        let g = guess("Show.S01E01E02.1080p.AMZN.WEBRip.DDP5.1.x264-NTb.mkv");
        assert_eq!(g.episode, Some(Episode::Multiple(vec![1, 2])));
        assert_eq!(g.streaming_service.as_deref(), Some("Amazon Prime"));
        assert_eq!(g.source.as_deref(), Some("Web"));
    }

    #[test]
    fn test_guess_empty() {
        let g = guess("");
        assert_eq!(g.title, None);
        assert_eq!(g.guess_type, MediaType::Movie);
    }

    #[test]
    fn test_guess_path_basename() {
        let g = guess("Movies/The.Matrix.1999.1080p.BluRay.x264-GRP.mkv");
        assert_eq!(g.title.as_deref(), Some("The Matrix"));
        assert_eq!(g.year, Some(1999));
    }

    #[test]
    fn test_multi_serializes_scalar_for_single() {
        let g = guess("Movie.Name.2020.PROPER.720p.WEBRip.x264-GROUP.mkv");
        let value = serde_json::to_value(&g).unwrap();
        // "Proper" and "Rip" -> array; single-value keys stay scalars.
        assert_eq!(value["other"], serde_json::json!(["Proper", "Rip"]));
        assert_eq!(value["source"], serde_json::json!("Web"));
    }

    #[test]
    fn test_multi_serializes_array_for_multiple() {
        let g = guess("The.Matrix.1999.2160p.BluRay.x265.10bit.HDR.TrueHD.7.1.Atmos-GROUP.mkv");
        assert_eq!(
            g.audio_codec,
            Some(Multi(vec![
                "Dolby TrueHD".to_string(),
                "Dolby Atmos".to_string()
            ]))
        );
    }
}
