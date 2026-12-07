//! The parsing pipeline: ordered property passes over the filename with a
//! consumed-span tracker.
//!
//! Two span classes:
//! - **hard** spans (container, part, cd, release groups, episode markers)
//!   block every later pass from matching inside them — this is how
//!   `...x264-aac` keeps `aac` as the release group instead of an audio
//!   codec, and `...x264-VHS` keeps `VHS` as the group instead of a source.
//! - **soft** spans (everything else) only delimit the title and allow
//!   co-matching, so one token can feed several properties (e.g. `AVC` is
//!   both the H.264 codec alias and the "Advanced Video Codec High
//!   Definition" profile).
//!
//! guessit's Python rules rely on lookaround and context tags the Rust
//! regex crate cannot express; equivalent checks (separator boundaries,
//! digit guards, rip glue, context requirements) are hand-rolled per pass.

use std::sync::OnceLock;

use regex::Regex;

use crate::tables;
use crate::title::clean_title;
use crate::{Episode, Guess, MediaType, Multi};

/// guessit's separator set (`rules/common/__init__.py` `seps`).
const SEPS: [char; 21] = [
    ' ', '[', ']', '(', ')', '{', '}', '+', '*', '|', '=', '-', '_', '~', '#', '/', '\\', '.', ',',
    ';', ':',
];

/// Separator characters trimmed off title candidates (guessit trims its
/// title matches with the separator set plus brackets/quotes).
pub(crate) const TITLE_TRIM: &[char] = &[
    ' ', '\t', '.', ',', ';', ':', '_', '*', '=', '~', '#', '/', '\\', '+', '|', '-', '(', ')',
    '[', ']', '{', '}', '<', '>', '"', '\'', '!', '?',
];

/// A separator is required on both sides of a token match (guessit's
/// `seps_surround` validator), or the token touches the string boundary.
fn sep_bounded(name: &str, start: usize, end: usize) -> bool {
    let before_ok = name[..start]
        .chars()
        .next_back()
        .is_none_or(|c| SEPS.contains(&c));
    let after_ok = name[end..].chars().next().is_none_or(|c| SEPS.contains(&c));
    before_ok && after_ok
}

fn parse_i64(text: &str) -> Option<i64> {
    text.parse::<i64>()
        .ok()
        .filter(|value| !value.is_negative())
}

struct Ctx {
    /// Hard-consumed spans: later passes must not match inside these.
    hard: Vec<(usize, usize)>,
    /// Every matched span (hard and soft): title boundary + bracket-group
    /// detection.
    all: Vec<(usize, usize)>,
    guess: Guess,
    other_collected: Vec<(usize, &'static [&'static str])>,
    edition_collected: Vec<(usize, &'static [&'static str])>,
    audio_collected: Vec<(usize, usize, String)>,
    leading_group_end: Option<usize>,
    episode_end: Option<usize>,
}

impl Ctx {
    fn new() -> Self {
        Ctx {
            hard: Vec::new(),
            all: Vec::new(),
            guess: Guess::default(),
            other_collected: Vec::new(),
            edition_collected: Vec::new(),
            audio_collected: Vec::new(),
            leading_group_end: None,
            episode_end: None,
        }
    }

    fn blocked(&self, start: usize, end: usize) -> bool {
        self.hard.iter().any(|(hs, he)| start < *he && *hs < end)
    }

    fn matched_anywhere(&self, start: usize, end: usize) -> bool {
        self.all.iter().any(|(ms, me)| start < *me && *ms < end)
    }

    fn mark(&mut self, start: usize, end: usize, hard: bool) {
        self.all.push((start, end));
        if hard {
            self.hard.push((start, end));
        }
    }
}

fn group_shape() -> &'static Regex {
    static SHAPE: OnceLock<Regex> = OnceLock::new();
    SHAPE.get_or_init(|| {
        Regex::new(r"^[A-Za-z][A-Za-z0-9_]*(\[[A-Za-z0-9_ +.'\-]*\])?$").expect("valid regex")
    })
}

fn part_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(?:pt|part)[\s._-]*(\d{1,2})").expect("valid regex"))
}

fn cd_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\bcd-?(\d{1,2})(?:-?of-?(\d{1,2}))?").expect("valid regex"))
}

fn season_episode_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)s(\d{1,2})e(\d{1,3}(?:e\d{1,3})*)").expect("valid regex"))
}

fn season_only_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)s(\d{1,2})").expect("valid regex"))
}

fn season_x_episode_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(\d{1,3})[x\u00d7](\d{1,3})").expect("valid regex"))
}

fn year_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(18|19|20)\d{2}").expect("valid regex"))
}

fn screen_pi_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(360|368|480|540|576|720|900|1080|1440|2160|4320)([pi])")
            .expect("valid regex")
    })
}

fn screen_wxh_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(\d{3,4})[x*\u00d7](\d{3,4})").expect("valid regex"))
}

fn screen_height_x_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(360|368|480|540|576|720|900|1080|1440|2160|4320)x").expect("valid regex")
    })
}

fn screen_bare_height_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(360|368|480|540|576|720|900|1080|1440|2160|4320)\b")
            .expect("valid regex")
    })
}

fn channel_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d)[\W_](\d)(?:ch)?").expect("valid regex"))
}

fn bare_anime_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // The digit continuation guard ("2005" is not episode "200") lives
        // in the tail check of pass_bare_anime: Rust regex has no
        // lookahead.
        Regex::new(r"(?i)[\s]-[\s]*(\d{1,3})(?:v(\d{1,2}))?").expect("valid regex")
    })
}

fn episode_title_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s+[-\u2013\u2014]\s+(.+?)\s*$").expect("valid regex"))
}

/// Parse a filename / path / release name (see [`crate::guess`]).
pub(crate) fn parse(filename: &str) -> Guess {
    let name = basename(filename);
    let mut ctx = Ctx::new();
    ctx.pass_container(name);
    ctx.pass_part_cd(name);
    ctx.pass_trailing_group(name);
    ctx.pass_episodes(name);
    ctx.pass_year(name);
    ctx.pass_screen(name);
    ctx.pass_source(name);
    ctx.promote_ultra_hd_blu_ray();
    ctx.pass_video(name);
    ctx.pass_audio(name);
    ctx.pass_streaming(name);
    ctx.pass_language(name);
    ctx.pass_other(name);
    ctx.pass_edition(name);
    ctx.pass_bracket_group(name);
    ctx.pass_bare_anime(name);
    ctx.pass_episode_title(name);
    ctx.build_title(name);
    ctx.guess.guess_type = if ctx.guess.season.is_some() || ctx.guess.episode.is_some() {
        MediaType::Episode
    } else {
        MediaType::Movie
    };
    ctx.guess
}

/// guessit accepts file paths; only the last component is parsed.
fn basename(filename: &str) -> &str {
    filename.rsplit(['/', '\\']).next().unwrap_or(filename)
}

impl Ctx {
    /// Strip known container extensions from the end (repeatedly, so
    /// `file.mkv.mkv` loses both). The extension stays in the string but
    /// is hard-consumed; the last one seen becomes `container`.
    fn pass_container(&mut self, name: &str) {
        let mut end = name.len();
        while let Some(dot) = name[..end].rfind('.') {
            let ext = &name[dot + 1..end];
            let known = !ext.is_empty()
                && tables::containers()
                    .iter()
                    .any(|container| container.eq_ignore_ascii_case(ext));
            if !known {
                break;
            }
            if self.guess.container.is_none() {
                self.guess.container = Some(ext.to_string());
            }
            self.mark(dot, end, true);
            end = dot;
        }
    }

    /// `part1` / `pt. 2` and `cd1` / `cd2-of-3` markers.
    fn pass_part_cd(&mut self, name: &str) {
        if self.guess.part.is_none() {
            for caps in part_re().captures_iter(name) {
                let Some(m) = caps.get(0) else { continue };
                if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                    continue;
                }
                if let Some(number) = caps.get(1).and_then(|n| parse_i64(n.as_str())) {
                    self.guess.part = Some(number);
                    self.mark(m.start(), m.end(), true);
                    break;
                }
            }
        }
        if self.guess.cd.is_none() {
            for caps in cd_re().captures_iter(name) {
                let Some(m) = caps.get(0) else { continue };
                if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                    continue;
                }
                // guessit: (?<!\d)(?<![^\W\d_]) — no digit or letter may
                // precede the token ("ACD3" is not a cd marker).
                let before_letter_or_digit = name[..m.start()]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_');
                if before_letter_or_digit {
                    continue;
                }
                let Some(number) = caps.get(1).and_then(|n| parse_i64(n.as_str())) else {
                    continue;
                };
                if !(1..100).contains(&number) {
                    continue;
                }
                self.guess.cd = Some(number);
                self.mark(m.start(), m.end(), true);
                break;
            }
        }
    }

    /// Trailing `-GROUP` (guessed before the property passes so codec/source
    /// tokens in group position stay groups, matching guessit: `...x264-aac`
    /// -> group `aac`, `...x264-VHS` -> group `VHS`). Hard-consumed spans
    /// already inside the candidate (part/cd/container) are removed first,
    /// so `...-GRP.part1.rar` yields group `GRP`.
    fn pass_trailing_group(&mut self, name: &str) {
        let Some(dash) = name.rfind('-') else {
            return;
        };
        if self.blocked(dash, dash + 1) {
            return;
        }
        let region_start = dash + 1;
        let region_end = name.len();
        // Rebuild the candidate without hard-consumed sub-spans (sorted by
        // position; the guard keeps degenerate overlaps from inverting the
        // slice).
        let mut spans = self.hard.clone();
        spans.sort_unstable();
        let mut candidate = String::new();
        let mut pos = region_start;
        for (hs, he) in spans {
            if he <= region_start || hs >= region_end {
                continue;
            }
            let seg_end = hs.clamp(region_start, region_end).max(pos);
            candidate.push_str(&name[pos..seg_end]);
            pos = pos.max(he.clamp(region_start, region_end));
        }
        candidate.push_str(&name[pos..]);
        let trimmed =
            candidate.trim_matches(|c: char| TITLE_TRIM.contains(&c) && !matches!(c, '[' | ']'));
        if trimmed.is_empty() || !group_shape().is_match(trimmed) {
            return;
        }
        if tables::group_excluded()
            .iter()
            .any(|word| word.eq_ignore_ascii_case(trimmed))
        {
            return;
        }
        self.guess.release_group = Some(trimmed.to_string());
        self.mark(dash, region_end, true);
    }

    /// SxxExx (with multi-episode `S01E01E02`), NxBx, bare `Sxx`, and
    /// season/episode words. First strong match wins.
    fn pass_episodes(&mut self, name: &str) {
        // SxxExx / SxxExxEyy...
        for caps in season_episode_re().captures_iter(name) {
            let Some(m) = caps.get(0) else { continue };
            if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                continue;
            }
            let Some(season) = caps.get(1).and_then(|n| parse_i64(n.as_str())) else {
                continue;
            };
            if season > tables::SEASON_MAX {
                continue;
            }
            let episodes: Vec<i64> = caps
                .get(2)
                .map(|tokens| {
                    tokens
                        .as_str()
                        .to_lowercase()
                        .split('e')
                        .filter(|token| !token.is_empty())
                        .filter_map(parse_i64)
                        .collect()
                })
                .unwrap_or_default();
            if episodes.is_empty() {
                continue;
            }
            self.guess.season = Some(season);
            self.guess.episode = Some(if episodes.len() == 1 {
                Episode::Single(episodes[0])
            } else {
                Episode::Multiple(episodes)
            });
            self.episode_end = Some(m.end());
            self.mark(m.start(), m.end(), true);
            return;
        }
        // NxBx (05x02) — season capped at SEASON_MAX, which also keeps
        // resolutions like 1080x264 out.
        for caps in season_x_episode_re().captures_iter(name) {
            let Some(m) = caps.get(0) else { continue };
            if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                continue;
            }
            let (Some(season), Some(episode)) = (
                caps.get(1).and_then(|n| parse_i64(n.as_str())),
                caps.get(2).and_then(|n| parse_i64(n.as_str())),
            ) else {
                continue;
            };
            if season > tables::SEASON_MAX {
                continue;
            }
            self.guess.season = Some(season);
            self.guess.episode = Some(Episode::Single(episode));
            self.episode_end = Some(m.end());
            self.mark(m.start(), m.end(), true);
            return;
        }
        // Bare Sxx season markers ("Show.S01.COMPLETE"). The separator
        // boundary keeps S01E02 from matching S01 here.
        if self.guess.season.is_none() && self.guess.episode.is_none() {
            for caps in season_only_re().captures_iter(name) {
                let Some(m) = caps.get(0) else { continue };
                if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                    continue;
                }
                let Some(season) = caps.get(1).and_then(|n| parse_i64(n.as_str())) else {
                    continue;
                };
                if season > tables::SEASON_MAX {
                    continue;
                }
                self.guess.season = Some(season);
                self.mark(m.start(), m.end(), true);
                break;
            }
        }
        // Season / episode words.
        self.pass_episode_words(name);
    }

    fn pass_episode_words(&mut self, name: &str) {
        let season_pattern = tables::season_words().join("|");
        let episode_pattern = tables::episode_words().join("|");
        let re = Regex::new(&format!(
            r"(?i)(?:({season_pattern})[\s._-]*(\d{{1,2}})|(\d{{1,2}})[\s._-]*(?:{season_pattern})|(?:{episode_pattern})[\s._-]*(\d{{1,3}})|(\d{{1,3}})[\s._-]*(?:{episode_pattern}))"
        ))
        .expect("valid word regex");
        for caps in re.captures_iter(name) {
            let Some(m) = caps.get(0) else { continue };
            if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                continue;
            }
            if let Some(number) = caps.get(2).and_then(|n| parse_i64(n.as_str()))
                && number <= tables::SEASON_MAX
                && self.guess.season.is_none()
            {
                self.guess.season = Some(number);
                self.mark(m.start(), m.end(), true);
                continue;
            }
            if let Some(number) = caps.get(4).and_then(|n| parse_i64(n.as_str()))
                && self.guess.episode.is_none()
            {
                self.guess.episode = Some(Episode::Single(number));
                self.episode_end = Some(m.end());
                self.mark(m.start(), m.end(), true);
                continue;
            }
            // numfirst variants (3 temporada / 5 episode)
            if let Some(number) = caps.get(3).and_then(|n| parse_i64(n.as_str()))
                && number <= tables::SEASON_MAX
                && self.guess.season.is_none()
            {
                self.guess.season = Some(number);
                self.mark(m.start(), m.end(), true);
                continue;
            }
            if let Some(number) = caps.get(5).and_then(|n| parse_i64(n.as_str()))
                && self.guess.episode.is_none()
            {
                self.guess.episode = Some(Episode::Single(number));
                self.episode_end = Some(m.end());
                self.mark(m.start(), m.end(), true);
                continue;
            }
        }
    }

    /// Four-digit year, separator-bounded, first match wins.
    fn pass_year(&mut self, name: &str) {
        for caps in year_re().captures_iter(name) {
            let m = caps.get(0).expect("year match");
            if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                continue;
            }
            if let Some(year) = parse_i64(m.as_str()) {
                self.guess.year = Some(year);
                self.mark(m.start(), m.end(), false);
            }
            return;
        }
    }

    /// Resolutions, in guessit's rule order: `HEIGHTp/i`, `WxH` (normalized
    /// when the aspect ratio is sane), standard-height-before-`x` (the
    /// `1080x264` / `1080.x264` codec-neighbor case), then a bare standard
    /// height (`1080.x264` -> `1080p`).
    fn pass_screen(&mut self, name: &str) {
        if self.guess.screen_size.is_some() {
            return;
        }
        for caps in screen_pi_re().captures_iter(name) {
            let Some(m) = caps.get(0) else { continue };
            if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                continue;
            }
            let scan = caps
                .get(2)
                .map_or_else(String::new, |g| g.as_str().to_lowercase());
            let value = format!("{}{}", caps.get(1).map_or("", |g| g.as_str()), scan);
            self.guess.screen_size = Some(value);
            self.mark(m.start(), m.end(), false);
            return;
        }
        for caps in screen_wxh_re().captures_iter(name) {
            let Some(m) = caps.get(0) else { continue };
            if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                continue;
            }
            let (Some(width), Some(height)) = (
                caps.get(1).and_then(|g| parse_i64(g.as_str())),
                caps.get(2).and_then(|g| parse_i64(g.as_str())),
            ) else {
                continue;
            };
            if width == 0 {
                continue;
            }
            let standard = tables::standard_heights()
                .iter()
                .any(|h| *h == height.to_string());
            let width_standard = tables::standard_heights()
                .iter()
                .any(|h| *h == width.to_string());
            if standard {
                let ar = width as f64 / height as f64;
                if ar > tables::MIN_AR && ar < tables::MAX_AR {
                    self.guess.screen_size = Some(format!("{height}p"));
                    self.mark(m.start(), m.end(), false);
                    return;
                }
            }
            if width_standard {
                // 1080x264-style: the height slot holds codec digits (or an
                // unusual AR); leave it to the height-before-x / bare-height
                // rules.
                continue;
            }
            self.guess.screen_size = Some(format!("{width}x{height}"));
            self.mark(m.start(), m.end(), false);
            return;
        }
        for caps in screen_height_x_re().captures_iter(name) {
            let Some(m) = caps.get(0) else { continue };
            let span = (m.start(), m.end() - 1);
            // The trailing `x` is the separator here, so only the left
            // boundary is checked.
            let before_ok = name[..span.0]
                .chars()
                .next_back()
                .is_none_or(|c| SEPS.contains(&c));
            if self.blocked(span.0, span.1) || !before_ok {
                continue;
            }
            self.guess.screen_size = Some(format!("{}p", caps.get(1).map_or("", |g| g.as_str())));
            self.mark(span.0, span.1, false);
            return;
        }
        for caps in screen_bare_height_re().captures_iter(name) {
            let Some(m) = caps.get(0) else { continue };
            if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                continue;
            }
            self.guess.screen_size = Some(format!("{}p", caps.get(1).map_or("", |g| g.as_str())));
            self.mark(m.start(), m.end(), false);
            return;
        }
    }

    /// Source with rip prefix/suffix glue. guessit glues the optional `Rip`
    /// into the source pattern (`WEB-?Rip`, `Rip-DVD`, ...); a glued rip
    /// adds other "Rip" and extends the consumed span.
    fn pass_source(&mut self, name: &str) {
        for rule in tables::sources() {
            for caps in rule.re.captures_iter(name) {
                let Some(core) = caps.get(0) else { continue };
                let (start, end, rip) = self.extend_with_rip(name, core.start(), core.end());
                if self.blocked(start, end) || !sep_bounded(name, start, end) {
                    continue;
                }
                if rule.rip_required && rip.is_none() {
                    continue;
                }
                self.guess.source = Some(rule.value.to_string());
                if let Some((rip_start, _)) = rip {
                    // Collected for the position-ordered `other` list built
                    // by pass_other (e.g. ["Proper", "Rip"]).
                    self.other_collected.push((rip_start, &["Rip"][..]));
                }
                self.mark(start, end, false);
                return;
            }
        }
    }

    /// Returns (start, end, rip span) with a glued/dashed `Rip` suffix or
    /// prefix included when present. guessit's rip glue allows no separator
    /// between token and `Rip` except an optional `-` (`WEBRip`, `WEB-Rip`,
    /// but not `WEB.Rip`).
    fn extend_with_rip(
        &self,
        name: &str,
        start: usize,
        end: usize,
    ) -> (usize, usize, Option<(usize, usize)>) {
        // Suffix: token + optional "-" + "rip".
        let mut rip = None;
        let mut new_end = end;
        let after = &name[end..];
        let (offset, text) = if let Some(rest) = after.strip_prefix('-') {
            (1, rest)
        } else {
            (0, after)
        };
        if text.len() >= 3 && text[..3].eq_ignore_ascii_case("rip") {
            new_end = end + offset + 3;
            rip = Some((end + offset, new_end));
        }
        // Prefix: optional "-" + "rip" + token.
        let mut new_start = start;
        let before_full = &name[..start];
        let before = before_full.strip_suffix('-').unwrap_or(before_full);
        if before.len() >= 3 && before[before.len() - 3..].eq_ignore_ascii_case("rip") {
            let rip_start = before.len() - 3;
            // The rip token must itself be boundary-delimited ("Scrip-DVD"
            // is not "Rip-DVD").
            let sep_ok = rip_start == 0
                || name[..rip_start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| SEPS.contains(&c));
            if sep_ok {
                new_start = rip_start;
                rip = Some((rip_start, rip_start + 3));
            }
        }
        (new_start, new_end, rip)
    }

    /// guessit promotes `Blu-ray` to `Ultra HD Blu-ray` when a 2160p screen
    /// size is present in the same file part.
    fn promote_ultra_hd_blu_ray(&mut self) {
        if self.guess.source.as_deref() == Some("Blu-ray")
            && self.guess.screen_size.as_deref() == Some("2160p")
        {
            self.guess.source = Some("Ultra HD Blu-ray".to_string());
        }
    }

    /// Video codec, profile, and color depth. One token may feed several
    /// properties (soft spans), e.g. `AVC` -> H.264 + profile, `HEVC` ->
    /// H.265 + profile.
    fn pass_video(&mut self, name: &str) {
        if self.guess.video_codec.is_none() {
            for rule in tables::video_codecs() {
                for caps in rule.re.captures_iter(name) {
                    let Some(m) = caps.get(0) else { continue };
                    if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                        continue;
                    }
                    self.guess.video_codec = Some(rule.value.to_string());
                    self.mark(m.start(), m.end(), false);
                    break;
                }
                if self.guess.video_codec.is_some() {
                    break;
                }
            }
        }
        if self.guess.video_profile.is_none() {
            for rule in tables::video_profiles() {
                for caps in rule.re.captures_iter(name) {
                    let Some(m) = caps.get(0) else { continue };
                    if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                        continue;
                    }
                    self.guess.video_profile = Some(rule.value.to_string());
                    self.mark(m.start(), m.end(), false);
                    break;
                }
                if self.guess.video_profile.is_some() {
                    break;
                }
            }
        }
        if self.guess.color_depth.is_none() {
            for rule in tables::color_depths() {
                for caps in rule.re.captures_iter(name) {
                    let Some(m) = caps.get(0) else { continue };
                    if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                        continue;
                    }
                    if let Some(value) = rule.values.first() {
                        self.guess.color_depth = Some(value.to_string());
                    }
                    self.mark(m.start(), m.end(), false);
                    break;
                }
                if self.guess.color_depth.is_some() {
                    break;
                }
            }
        }
    }

    /// Audio codecs (list semantics, position-ordered), channels, and
    /// context-checked profiles.
    fn pass_audio(&mut self, name: &str) {
        for rule in tables::audio_codecs() {
            for caps in rule.re.captures_iter(name) {
                let Some(m) = caps.get(0) else { continue };
                if self.blocked(m.start(), m.end()) {
                    continue;
                }
                // A codec token inside an already-collected audio span is
                // part of that span, not a second codec ("DTS" inside
                // "DTS-HD").
                if self
                    .audio_collected
                    .iter()
                    .any(|(as_, ae, _)| m.start() < *ae && *as_ < m.end())
                {
                    continue;
                }
                // Audio codecs may glue trailing digits ("DD5.1", "DTS5.1"),
                // so the right boundary is separator/end/digit; the left
                // boundary stays strict.
                let before_ok = name[..m.start()]
                    .chars()
                    .next_back()
                    .is_none_or(|c| SEPS.contains(&c));
                let after_ok = name[m.end()..]
                    .chars()
                    .next()
                    .is_none_or(|c| SEPS.contains(&c) || c.is_ascii_digit());
                if !before_ok || !after_ok {
                    continue;
                }
                let mut value = rule.value.to_string();
                // DTS:X must not glue to codec digits ("DTS.x264" is DTS
                // plus the x264 codec, not DTS:X).
                if value == "DTS:X"
                    && name[m.end()..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_digit())
                {
                    continue;
                }
                // guessit: `DTS` directly followed by an `MA` marker means
                // DTS-HD ("DTS.MA.5.1").
                if value == "DTS" {
                    let tail: String = name[m.end()..]
                        .chars()
                        .take_while(|c| SEPS.contains(c) || c.is_whitespace())
                        .collect();
                    let tail_len = tail.len();
                    let after_seps = &name[m.end() + tail_len..];
                    if after_seps.len() >= 2 && after_seps[..2].eq_ignore_ascii_case("ma") {
                        let after_ma = after_seps.get(2..3).map(|s| s.as_bytes()[0]);
                        if after_ma.is_none_or(|b| !b.is_ascii_alphanumeric()) {
                            value = "DTS-HD".to_string();
                        }
                    }
                }
                self.audio_collected.push((m.start(), m.end(), value));
                self.mark(m.start(), m.end(), false);
                break;
            }
        }
        self.audio_collected.sort_by_key(|(start, _, _)| *start);
        let mut codecs = Multi::default();
        for (_, _, value) in self.audio_collected.iter() {
            codecs.push(value.clone());
        }
        if !codecs.0.is_empty() {
            self.guess.audio_codec = Some(codecs);
        }
        // Channels.
        if self.guess.audio_channels.is_none() {
            for (alias, value) in tables::channel_aliases() {
                if let Some(start) = find_whole_word(name, alias) {
                    let end = start + alias.len();
                    if !self.blocked(start, end) {
                        self.guess.audio_channels = Some(value.to_string());
                        self.mark(start, end, false);
                        break;
                    }
                }
            }
        }
        if self.guess.audio_channels.is_none() {
            for caps in channel_re().captures_iter(name) {
                let Some(m) = caps.get(0) else { continue };
                if self.blocked(m.start(), m.end()) {
                    continue;
                }
                // guessit: (?<!digit) before, (?=[^\d]|$) after.
                let before_digit = name[..m.start()]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_digit());
                if before_digit {
                    continue;
                }
                let after_digit = name[m.end()..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit());
                if after_digit {
                    continue;
                }
                let pair = (
                    caps.get(1).and_then(|g| parse_i64(g.as_str())),
                    caps.get(2).and_then(|g| parse_i64(g.as_str())),
                );
                let value = match pair {
                    (Some(1), Some(0)) => "1.0",
                    (Some(2), Some(0)) => "2.0",
                    (Some(5), Some(0)) | (Some(5), Some(1)) | (Some(6), Some(0)) => "5.1",
                    (Some(7), Some(0)) | (Some(7), Some(1)) => "7.1",
                    _ => continue,
                };
                self.guess.audio_channels = Some(value.to_string());
                self.mark(m.start(), m.end(), false);
                break;
            }
        }
        // Profiles (context-checked against the collected codecs).
        if self.guess.audio_profile.is_none() && !self.audio_collected.is_empty() {
            let codecs: Vec<String> = self
                .audio_collected
                .iter()
                .map(|(_, _, value)| value.clone())
                .collect();
            for (re, value, context) in tables::audio_profiles() {
                if !codecs.iter().any(|codec| codec == context) {
                    continue;
                }
                for caps in re.captures_iter(name) {
                    let Some(m) = caps.get(0) else { continue };
                    if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                        continue;
                    }
                    self.guess.audio_profile = Some(value.to_string());
                    self.mark(m.start(), m.end(), false);
                    break;
                }
                if self.guess.audio_profile.is_some() {
                    break;
                }
            }
        }
    }

    fn pass_streaming(&mut self, name: &str) {
        for rule in tables::streaming_services() {
            for caps in rule.re.captures_iter(name) {
                let Some(m) = caps.get(0) else { continue };
                if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                    continue;
                }
                self.guess.streaming_service = Some(rule.value.to_string());
                self.mark(m.start(), m.end(), false);
                return;
            }
        }
    }

    fn pass_language(&mut self, name: &str) {
        for rule in tables::languages() {
            for caps in rule.re.captures_iter(name) {
                let Some(m) = caps.get(0) else { continue };
                if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                    continue;
                }
                self.guess.language = Some(rule.value.to_string());
                self.mark(m.start(), m.end(), false);
                return;
            }
        }
    }

    /// Other markers, collected position-ordered (guessit emits `other` as
    /// a list in filename order, e.g. `["Dolby Vision", "HDR10"]`).
    fn pass_other(&mut self, name: &str) {
        for rule in tables::others() {
            for caps in rule.re.captures_iter(name) {
                let Some(m) = caps.get(0) else { continue };
                if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                    continue;
                }
                // A marker inside an earlier property span is part of that
                // token, not a standalone marker ("HD" inside "DTS-HD",
                // "SBS" inside "H-SBS").
                if self.matched_anywhere(m.start(), m.end()) {
                    continue;
                }
                self.other_collected.push((m.start(), rule.values));
                self.mark(m.start(), m.end(), false);
            }
        }
        self.other_collected.sort_by_key(|(start, _)| *start);
        let mut other = Multi::default();
        for (_, values) in self.other_collected.iter() {
            for value in values.iter() {
                other.push(value.to_string());
            }
        }
        if !other.0.is_empty() {
            self.guess.other = Some(other);
        }
    }

    /// Editions, collected position-ordered like `other`.
    fn pass_edition(&mut self, name: &str) {
        for rule in tables::editions() {
            for caps in rule.re.captures_iter(name) {
                let Some(m) = caps.get(0) else { continue };
                if self.blocked(m.start(), m.end()) || !sep_bounded(name, m.start(), m.end()) {
                    continue;
                }
                self.edition_collected.push((m.start(), rule.values));
                self.mark(m.start(), m.end(), false);
            }
        }
        self.edition_collected.sort_by_key(|(start, _)| *start);
        let mut edition = Multi::default();
        for (_, values) in self.edition_collected.iter() {
            for value in values.iter() {
                edition.push(value.to_string());
            }
        }
        if !edition.0.is_empty() {
            self.guess.edition = Some(edition);
        }
    }

    /// Bracketed groups (`[SubGroup]`, `[Group]`): a bracket whose content
    /// matches no property span and looks group-like. The trailing-group
    /// pass wins when it already set a group.
    fn pass_bracket_group(&mut self, name: &str) {
        if self.guess.release_group.is_some() {
            return;
        }
        let mut start = 0;
        while let Some(open) = name[start..].find('[') {
            let open = start + open;
            let Some(rel_close) = name[open..].find(']') else {
                break;
            };
            let close = open + rel_close;
            start = close + 1;
            let content = &name[open + 1..close];
            if content.is_empty() || self.matched_anywhere(open, close + 1) {
                continue;
            }
            if !group_shape().is_match(content) {
                continue;
            }
            if tables::group_excluded()
                .iter()
                .any(|word| word.eq_ignore_ascii_case(content))
            {
                continue;
            }
            self.guess.release_group = Some(content.to_string());
            self.mark(open, close + 1, true);
            if open == 0 || name[..open].trim().is_empty() {
                self.leading_group_end = Some(close + 1);
            }
            return;
        }
    }

    /// Anime-style bare episode (`Title - 05`, `Title - 05v2`): only when
    /// no season/episode was found, and only when the number is followed by
    /// a bracket group or the end of the name.
    fn pass_bare_anime(&mut self, name: &str) {
        if self.guess.season.is_some() || self.guess.episode.is_some() {
            return;
        }
        for caps in bare_anime_re().captures_iter(name) {
            let Some(number_match) = caps.get(1) else {
                continue;
            };
            // Boundaries and the tail check run against the whole match
            // (number + glued version suffix): "05v2" is one token. No
            // separator-boundary check here: the match itself starts with
            // the " - " structure (regex-enforced), and the tail check
            // enforces the right side.
            let Some(full_match) = caps.get(0) else {
                continue;
            };
            if self.blocked(full_match.start(), full_match.end()) {
                continue;
            }
            // Tail check: separators, then a bracket group or end of string.
            // Brackets terminate the separator scan (they are the signal,
            // not something to skip over).
            let after = &name[full_match.end()..];
            let tail: String = after
                .chars()
                .take_while(|c| {
                    (SEPS.contains(c) && !matches!(c, '[' | ']' | '(' | ')')) || c.is_whitespace()
                })
                .collect();
            let tail_rest = &after[tail.len()..];
            let ok = tail_rest.is_empty() || tail_rest.starts_with(['[', '(']);
            if !ok {
                continue;
            }
            let Some(number) = parse_i64(number_match.as_str()) else {
                continue;
            };
            self.guess.episode = Some(Episode::Single(number));
            self.episode_end = Some(full_match.end());
            self.mark(full_match.start(), full_match.end(), true);
            if let Some(version_match) = caps.get(2)
                && let Some(version) = parse_i64(version_match.as_str())
            {
                self.guess.version = Some(version);
            }
            return;
        }
    }

    /// `05x02 - Episode Name` -> episode_title "Episode Name".
    fn pass_episode_title(&mut self, name: &str) {
        let Some(ep_end) = self.episode_end else {
            return;
        };
        // The tail stops at the first hard span after the episode (the
        // container extension, which is still part of `name`).
        let tail_limit = self
            .hard
            .iter()
            .map(|(start, _)| *start)
            .filter(|start| *start > ep_end)
            .min()
            .unwrap_or(name.len());
        let tail = &name[ep_end..tail_limit];
        let Some(caps) = episode_title_re().captures(tail) else {
            return;
        };
        let Some(text_match) = caps.get(1) else {
            return;
        };
        let start = ep_end + text_match.start();
        let end = ep_end + text_match.end();
        // Property matches inside the candidate mean it is not a title.
        if self.matched_anywhere(start, end) {
            return;
        }
        let Some(cleaned) = clean_title(text_match.as_str()) else {
            return;
        };
        self.guess.episode_title = Some(cleaned);
        self.mark(start, end, false);
    }

    /// The title is the text between the leading group bracket (if any) and
    /// the first matched property span, cleaned.
    fn build_title(&mut self, name: &str) {
        let title_start = self.leading_group_end.unwrap_or(0);
        let title_end = self
            .all
            .iter()
            .map(|(start, _)| *start)
            .filter(|start| *start >= title_start)
            .min()
            .unwrap_or(name.len());
        if title_end <= title_start {
            return;
        }
        self.guess.title = clean_title(&name[title_start..title_end]);
    }
}

/// Whole-word search (case-insensitive) for channel aliases.
fn find_whole_word(name: &str, word: &str) -> Option<usize> {
    let lower = name.to_lowercase();
    let word = word.to_lowercase();
    let bytes = lower.as_bytes();
    let target = word.as_bytes();
    if target.is_empty() || bytes.len() < target.len() {
        return None;
    }
    let mut start = 0;
    while let Some(pos) = lower[start..].find(&word) {
        let absolute = start + pos;
        let before_ok = absolute == 0
            || (!bytes[absolute - 1].is_ascii_alphanumeric() && bytes[absolute - 1] != b'_');
        let after_pos = absolute + target.len();
        let after_ok = after_pos >= bytes.len()
            || (!bytes[after_pos].is_ascii_alphanumeric() && bytes[after_pos] != b'_');
        if before_ok && after_ok {
            return Some(absolute);
        }
        start = absolute + 1;
    }
    None
}
