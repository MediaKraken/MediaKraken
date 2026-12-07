//! Canonical rule tables ported from guessit 4.5.5
//! (`config/options.json` `advanced_config` + `rules/properties/*.py`).
//!
//! Patterns are matched case-insensitively unless noted; every match is
//! additionally required to be separator-bounded (see `extract::sep_bounded`)
//! which replaces guessit's `seps_surround` validators. guessit's
//! `abbreviations=[dash]` (a `-` in a pattern may be any separator) is
//! approximated by explicit `[-_. ]` classes.

use std::sync::OnceLock;

use regex::Regex;

/// A regex rule with its canonical output value.
pub(crate) struct Rule {
    pub re: Regex,
    pub value: &'static str,
}

fn rules(pairs: &[(&'static str, &'static str)]) -> Vec<Rule> {
    pairs
        .iter()
        .map(|(pattern, value)| Rule {
            re: Regex::new(&format!("(?i){pattern}")).expect("valid table regex"),
            value,
        })
        .collect()
}

/// A rule whose match yields several guessit values at once (e.g. the
/// `HDRip` marker yields other `HD` + `Rip`).
pub(crate) struct MultiRule {
    pub re: Regex,
    pub values: &'static [&'static str],
}

fn multi_rules(pairs: &[(&'static str, &'static [&'static str])]) -> Vec<MultiRule> {
    pairs
        .iter()
        .map(|(pattern, values)| MultiRule {
            re: Regex::new(&format!("(?i){pattern}")).expect("valid table regex"),
            values,
        })
        .collect()
}

/// Container extensions (guessit `advanced_config.container`): videos,
/// archives, info, subtitles, torrent, nzb and images all count.
pub(crate) fn containers() -> &'static Vec<String> {
    static CONTAINERS: OnceLock<Vec<String>> = OnceLock::new();
    CONTAINERS.get_or_init(|| {
        let mut list: Vec<&'static str> = Vec::new();
        list.extend_from_slice(&[
            "3g2", "3gp", "3gp2", "asf", "avi", "divx", "flv", "iso", "m4v", "mk2", "mk3d", "mka",
            "mkv", "mov", "mp4", "mp4a", "mpeg", "mpg", "ogg", "ogm", "ogv", "qt", "ra", "ram",
            "rm", "ts", "m2ts", "vob", "wav", "webm", "wma", "wmv",
        ]);
        list.extend_from_slice(&[
            "rar", "zip", "7z", "tar", "gz", "bz2", "tgz", "ace", "arj", "cbr", "cbz", "cb7",
        ]);
        list.extend_from_slice(&["nfo", "strm"]);
        list.extend_from_slice(&["srt", "idx", "sub", "ssa", "ass", "vtt"]);
        list.extend_from_slice(&["torrent"]);
        list.extend_from_slice(&["nzb"]);
        list.extend_from_slice(&["jpg", "jpeg", "png", "gif", "bmp", "tbn", "webp"]);
        list.into_iter().map(str::to_string).collect()
    })
}

/// Screen sizes guessit normalizes to `{height}{scan}` (config
/// `screen_size.interlaced` + `.progressive`).
pub(crate) fn standard_heights() -> &'static [&'static str] {
    &[
        "360", "480", "540", "576", "900", "1080", "368", "720", "1440", "2160", "4320",
    ]
}

/// guessit `min_ar` / `max_ar` for widthxheight normalization.
pub(crate) const MIN_AR: f64 = 1.333;
pub(crate) const MAX_AR: f64 = 1.898;

/// A source rule: canonical source value plus guessit's rip semantics.
/// `rip_required` mirrors guessit's rules where a bare token is too
/// common to match on its own (bare `TV`, bare `LD`): the match only
/// counts when a `Rip` prefix/suffix is present.
pub(crate) struct SourceRule {
    pub re: Regex,
    pub value: &'static str,
    pub rip_required: bool,
}

fn source_rules(pairs: &[(&'static str, &'static str, bool)]) -> Vec<SourceRule> {
    pairs
        .iter()
        .map(|(pattern, value, rip_required)| SourceRule {
            re: Regex::new(&format!("(?i){pattern}")).expect("valid table regex"),
            value,
            rip_required: *rip_required,
        })
        .collect()
}

/// Source rules, most specific first (guessit `rules/properties/source.py`
/// and config `source.rip_prefix`/`rip_suffix`). A matched core may carry a
/// glued/dash-separated `Rip` suffix or prefix, which adds other "Rip".
pub(crate) fn sources() -> &'static Vec<SourceRule> {
    static SOURCES: OnceLock<Vec<SourceRule>> = OnceLock::new();
    SOURCES.get_or_init(|| {
        source_rules(&[
            (
                r"Ultra[-_. ]?Blu[-_. ]?ray|Blu[-_. ]?ray[-_. ]?Ultra",
                "Ultra HD Blu-ray",
                false,
            ),
            (r"Blu[-_. ]?ray|BD50|BD25|BD9|BD5|BD", "Blu-ray", false),
            (r"WEB[-_. ]?U?HD|DL[-_. ]?WEB|WEB[-_. ]?DL", "Web", false),
            (r"WEB[-_. ]?Cap", "Web", false),
            (r"WEB", "Web", false),
            (r"HDTV|HD[-_. ]?TV|TV[-_. ]?HD", "HDTV", false),
            (r"TV[-_. ]?Dub", "TV", false),
            (r"DVD|DVD[-_. ]?R", "DVD", false),
            (r"HD[-_. ]?DVD", "HD-DVD", false),
            (r"PD[-_. ]?TV|DVB", "Digital TV", false),
            (r"SD[-_. ]?TV", "TV", false),
            (r"TV", "TV", true),
            (r"VOD", "Video on Demand", false),
            (r"TELESYNC|TS", "Telesync", false),
            (r"HD[-_. ]?TELESYNC|HD[-_. ]?TS", "HD Telesync", false),
            (r"TELECINE|TC", "Telecine", false),
            (r"HD[-_. ]?TELECINE|HD[-_. ]?TC", "HD Telecine", false),
            (r"WORKPRINT|WP", "Workprint", false),
            (r"PPV", "Pay-per-view", false),
            (r"VHS", "VHS", false),
            (r"CAM", "Camera", false),
            (r"HD[-_. ]?CAM", "HD Camera", false),
            (r"AHDTV", "Analog HDTV", false),
            (r"UHD[-_. ]?TV", "Ultra HDTV", false),
            (r"LASERDISC", "Laserdisc", false),
            (r"LD", "Laserdisc", true),
            (r"DM", "Digital Master", false),
        ])
    })
}

/// Video codec rules, most specific first (guessit
/// `rules/properties/video_codec.py`; AV1 added — guessit 4.5.5 lacks it).
pub(crate) fn video_codecs() -> &'static Vec<Rule> {
    static CODECS: OnceLock<Vec<Rule>> = OnceLock::new();
    CODECS.get_or_init(|| {
        rules(&[
            (r"[hx][-_. ]?262|MPE?G[-_. ]?2", "MPEG-2"),
            (r"[hx][-_. ]?263", "H.263"),
            (r"[hx][-_. ]?264|MPEG-?4[-_. ]?AVC|AVCHD|AVC", "H.264"),
            (r"[hx][-_. ]?265|HEVC", "H.265"),
            (r"DVDivX|DivX", "DivX"),
            (r"XviD", "Xvid"),
            (r"VC[-_. ]?1", "VC-1"),
            (r"VP80|VP8", "VP8"),
            (r"VP9", "VP9"),
            (r"VP7", "VP7"),
            (r"AV1", "AV1"),
            (r"Rv\d{2}", "RealVideo"),
        ])
    })
}

/// Video profile tokens (guessit `video_codec.py` profile rules).
pub(crate) fn video_profiles() -> &'static Vec<Rule> {
    static PROFILES: OnceLock<Vec<Rule>> = OnceLock::new();
    PROFILES.get_or_init(|| {
        rules(&[
            (r"Hi444PP", "High 4:4:4 Predictive"),
            (r"Hi422P", "High 4:2:2"),
            (r"Hi10P", "High 10"),
            (r"AVCHD|AVC", "Advanced Video Codec High Definition"),
            (r"HEVC", "High Efficiency Video Coding"),
            (r"HiP", "High"),
            (r"BP", "Baseline"),
            (r"XP|EP", "Extended"),
            (r"MP", "Main"),
            (r"HP", "High"),
            (r"SVC|SC", "Scalable Video Coding"),
        ])
    })
}

/// Color depth tokens (guessit `video_codec.py`).
pub(crate) fn color_depths() -> &'static Vec<MultiRule> {
    static DEPTHS: OnceLock<Vec<MultiRule>> = OnceLock::new();
    DEPTHS.get_or_init(|| {
        multi_rules(&[
            (r"12[-_. ]?bits?", &["12-bit"][..]),
            (r"YUV420P10|Hi10P|10[-_. ]?bits?", &["10-bit"][..]),
            (r"8[-_. ]?bits?", &["8-bit"][..]),
        ])
    })
}

/// Audio codec rules, most specific first (guessit config
/// `audio_codec.audio_codec` + `rules/properties/audio_codec.py`).
/// Special handling lives in `extract`: `DTS` directly followed by an
/// `MA` marker means `DTS-HD`.
pub(crate) fn audio_codecs() -> &'static Vec<Rule> {
    static CODECS: OnceLock<Vec<Rule>> = OnceLock::new();
    CODECS.get_or_init(|| {
        rules(&[
            (r"DTS[-_. ]?HD", "DTS-HD"),
            (r"DTS[-_. ]?X|DTSX", "DTS:X"),
            (r"DTS", "DTS"),
            (r"True[-_. ]?HD", "Dolby TrueHD"),
            (r"Dolby[-_. ]?Atmos|Atmos", "Dolby Atmos"),
            (r"E[-_. ]?AC[-_. ]?3", "Dolby Digital Plus"),
            (r"DDP|DD\+", "Dolby Digital Plus"),
            (
                r"Dolby[-_. ]?Digital|DolbyDigital|DD|AC[-_. ]?3",
                "Dolby Digital",
            ),
            (r"AAC", "AAC"),
            (r"LAME\d*[-_. ]?\d*|MP3", "MP3"),
            (r"MP2", "MP2"),
            (r"FLAC", "Flac"),
            (r"Opus", "Opus"),
            (r"Vorbis", "Vorbis"),
            (r"LPCM", "LPCM"),
            (r"PCM", "PCM"),
        ])
    })
}

/// Audio profile tokens with the codec context guessit requires
/// (config `audio_codec.audio_profile` tags).
pub(crate) fn audio_profiles() -> &'static Vec<(Regex, &'static str, &'static str)> {
    static PROFILES: OnceLock<Vec<(Regex, &'static str, &'static str)>> = OnceLock::new();
    PROFILES.get_or_init(|| {
        [
            (r"MA", "Master Audio", "DTS-HD"),
            (r"HR|HRA", "High Resolution Audio", "DTS-HD"),
            (r"ES", "Extended Surround", "DTS"),
            (r"HE", "High Efficiency", "AAC"),
            (r"LC", "Low Complexity", "AAC"),
            (r"HQ", "High Quality", "Dolby Digital"),
            (r"EX", "EX", "Dolby Digital"),
        ]
        .iter()
        .map(|(pattern, value, context)| {
            (
                Regex::new(&format!("(?i){pattern}")).expect("valid table regex"),
                *value,
                *context,
            )
        })
        .collect()
    })
}

/// Audio channel aliases (config `audio_codec.audio_channels` strings).
pub(crate) fn channel_aliases() -> &'static [(&'static str, &'static str)] {
    &[
        ("1ch", "1.0"),
        ("mono", "1.0"),
        ("2ch", "2.0"),
        ("stereo", "2.0"),
        ("5ch", "5.1"),
        ("6ch", "5.1"),
        ("7ch", "7.1"),
        ("8ch", "7.1"),
    ]
}

/// Streaming service codes (config `streaming_service`; the ambiguous
/// case-sensitive entries Max/NowTV/RED/iT and short risky codes like
/// CR are skipped).
pub(crate) fn streaming_services() -> &'static Vec<Rule> {
    static SERVICES: OnceLock<Vec<Rule>> = OnceLock::new();
    SERVICES.get_or_init(|| {
        rules(&[
            (r"AMZN", "Amazon Prime"),
            (r"NF|Netflix", "Netflix"),
            (r"HMAX", "HBO Max"),
            (r"HBO", "HBO Go"),
            (r"DSNP", "Disney+"),
            (r"DSNY|Disney", "Disney"),
            (r"PMTP|PMNP|PMT\+", "Paramount+"),
            (r"PCOK|Peacock", "Peacock"),
            (r"ATVP|ATV\+|APTV", "AppleTV"),
            (r"HULU", "Hulu"),
            (r"ADN", "Anime Digital Network"),
            (r"HIST", "History"),
            (r"ID", "Investigation Discovery"),
            (r"IFC", "IFC"),
            (r"ITV", "ITV"),
            (r"CBS", "CBS"),
            (r"NBC", "NBC"),
            (r"FOX", "Fox"),
            (r"FOXP|Fox[-_. ]?Premium", "Fox Premium"),
            (r"TBS", "TBS"),
            (r"TLC", "TLC"),
            (r"AMC", "AMC"),
            (r"CW", "The CW"),
            (r"SYFY", "Syfy"),
            (r"USA N|USAN", "USA Network"),
            (r"ESPN", "ESPN"),
            (r"MTV", "MTV"),
            (r"COMEDY CENTRAL|ComedyCentral", "Comedy Central"),
            (r"CRUNCHYROLL|CrunchyRoll", "Crunchy Roll"),
            (r"FUNIMATION|Funimation", "Funimation"),
            (r"DISCOVERY|Discovery", "Discovery"),
            (r"NICKELDEON|Nickelodeon|NICK", "Nickelodeon"),
            (r"SHOWTIME", "Showtime"),
            (r"STARZ|STZ", "Starz"),
            (r"CANAL\+", "Canal+"),
            (r"ZDF", "ZDF"),
        ])
    })
}

/// Language table: common names/abbreviations to ISO 639 codes guessit
/// reports (a subset of guessit's pycountry-driven list).
pub(crate) fn languages() -> &'static Vec<Rule> {
    static LANGUAGES: OnceLock<Vec<Rule>> = OnceLock::new();
    LANGUAGES.get_or_init(|| {
        rules(&[
            (r"ENGLISH", "en"),
            (r"GERMAN|DEUTSCH", "de"),
            (r"FRENCH|FRANCAIS|FRANÇAIS|VF2?|VFF|VFI|VFQ|VOF", "fr"),
            (r"SPANISH|ESPANOL|ESPAÑOL|CASTELLANO", "es"),
            (r"ITALIAN|ITALIANO", "it"),
            (r"DUTCH", "nl"),
            (r"PORTUGUESE", "pt"),
            (r"RUSSIAN", "ru"),
            (r"JAPANESE", "ja"),
            (r"CHINESE", "zh"),
            (r"KOREAN", "ko"),
            (r"POLISH", "pl"),
            (r"SWEDISH", "sv"),
            (r"DANISH", "da"),
            (r"NORWEGIAN", "no"),
            (r"FINNISH", "fi"),
            (r"TURKISH", "tr"),
            (r"CZECH", "cs"),
            (r"HUNGARIAN", "hu"),
            (r"GREEK", "el"),
            (r"ARABIC", "ar"),
            (r"MULTI|MULTIPLE", "mul"),
        ])
    })
}

/// "other" marker rules, most specific first (config `other.other`;
/// bare ambiguous tokens guessit guards with context tags are skipped —
/// see the crate docs).
pub(crate) fn others() -> &'static Vec<MultiRule> {
    static OTHERS: OnceLock<Vec<MultiRule>> = OnceLock::new();
    OTHERS.get_or_init(|| {
        multi_rules(&[
            (r"Repack\d*|Rerip\d*", &["Proper"][..]),
            (
                r"Real[-_. ]?Proper|Real[-_. ]?Repack|Real[-_. ]?Rerip",
                &["Proper"][..],
            ),
            (r"Proper", &["Proper"][..]),
            (r"HDR[-_. ]?ip", &["HD", "Rip"][..]),
            (r"Full[-_. ]?HD|FHD", &["Full HD"][..]),
            (r"UHD", &["Ultra HD"][..]),
            (r"\bHD\b", &["HD"][..]),
            (r"Dolby[-_. ]?Vision|DoVi|DV", &["Dolby Vision"][..]),
            (r"HDR10\+|HDR10P|HDR10[-_. ]?Plus", &["HDR10+"][..]),
            (r"HDR(10)?", &["HDR10"][..]),
            (r"SDR", &["Standard Dynamic Range"][..]),
            (
                r"Half[-_. ]?SBS|H[-_. ]?SBS|HSBS",
                &["Half Side By Side"][..],
            ),
            (r"\bSBS\b", &["Side By Side"][..]),
            (r"Half[-_. ]?OU|H[-_. ]?OU|HOU", &["Half Over Under"][..]),
            (r"\b3D\b", &["3D"][..]),
            (r"Dual[-_. ]?Audio|Dual", &["Dual Audio"][..]),
            (r"Remux", &["Remux"][..]),
            (r"Complet(e)?", &["Complete"][..]),
            (r"Internal", &["Internal"][..]),
            (r"Screener", &["Screener"][..]),
            (r"Re[-_. ]?Encoded?", &["Reencoded"][..]),
            (r"Wide[-_. ]?Screen", &["Widescreen"][..]),
            (r"Open[-_. ]?Matte", &["Open Matte"][..]),
            (r"Hybrid", &["Hybrid"][..]),
            (r"SECAM", &["SECAM"][..]),
            (r"\bNTSC\b", &["NTSC"][..]),
            (r"\bPAL\b", &["PAL"][..]),
            (r"\bXXX\b", &["XXX"][..]),
            (r"\bMux\b", &["Mux"][..]),
        ])
    })
}

/// Edition rules, most specific first (config `edition.edition`; the
/// ambiguous `CC`/`SE` string rules are skipped — see the crate docs).
pub(crate) fn editions() -> &'static Vec<MultiRule> {
    static EDITIONS: OnceLock<Vec<MultiRule>> = OnceLock::new();
    EDITIONS.get_or_init(|| {
        multi_rules(&[
            (
                r"Ultimate[-_. ]?Collector'?s?[-_. ]?Edition",
                &["Ultimate", "Collector"][..],
            ),
            (
                r"Ultimate[-_. ]?Fan[-_. ]?Edit(ion)?|Ultimate[-_. ]?Fan[-_. ]?Collection",
                &["Ultimate", "Fan"][..],
            ),
            (
                r"Director'?s?[-_. ]?Definitive[-_. ]?Cut|\bDDC\b",
                &["Director's Definitive Cut"][..],
            ),
            (r"Collector'?s?[-_. ]?Edition|Collector", &["Collector"][..]),
            (
                r"Special[-_. ]?Edition|Edition[-_. ]?Special",
                &["Special"][..],
            ),
            (
                r"Criterion[-_. ]?Edition|Edition[-_. ]?Criterion|Criterion",
                &["Criterion"][..],
            ),
            (
                r"Deluxe[-_. ]?Edition|Edition[-_. ]?Deluxe|Deluxe",
                &["Deluxe"][..],
            ),
            (
                r"Limited[-_. ]?Edition|Edition[-_. ]?Limited|Limited",
                &["Limited"][..],
            ),
            (r"Theatrical([-_. ]?(Cut|Edition))?", &["Theatrical"][..]),
            (
                r"Director'?s?[-_. ]?Cut([-_. ]?Edition)?|\bDC\b",
                &["Director's Cut"][..],
            ),
            (r"Extended([-_. ]?(Cut|Version))?", &["Extended"][..]),
            (r"Alternat(e|ive)([-_. ]?Cut)?", &["Alternative Cut"][..]),
            (r"Remaster(ed)?", &["Remastered"][..]),
            (r"Restore(d)?", &["Restored"][..]),
            (r"Uncensored", &["Uncensored"][..]),
            (r"Uncut", &["Uncut"][..]),
            (r"Unrated", &["Unrated"][..]),
            (r"Festival", &["Festival"][..]),
            (r"IMAX[-_. ]?Edition|\bIMAX\b", &["IMAX"][..]),
            (r"Fan[-_. ]?Edit(ion)?|Fan[-_. ]?Collection", &["Fan"][..]),
            (r"Ultimate[-_. ]?Edition", &["Ultimate"][..]),
        ])
    })
}

/// Episode-word lists (config `episodes`; the English/Germanic subset —
/// non-English words are skipped).
pub(crate) fn season_words() -> &'static [&'static str] {
    &[
        "season", "seasons", "saison", "saisons", "staffel", "temp", "sæson", "sesong", "säsong",
    ]
}

pub(crate) fn episode_words() -> &'static [&'static str] {
    &[
        "episode",
        "episodes",
        "eps",
        "ep",
        "aflevering",
        "afl",
        "folge",
    ]
}

/// Trailing/bracketed release-group candidate exclusions: guessit's
/// `release_group.forbidden_names` plus the other/edition marker words
/// (those carry guessit's `release-group-prefix` / `not-a-release-group`
/// tags, so they never become a group). Codecs and sources are
/// deliberately NOT excluded: guessit takes `...x264-aac` and
/// `...x264-VHS` as group `aac` / `VHS`.
pub(crate) fn group_excluded() -> &'static [&'static str] {
    &[
        "bonus",
        "by",
        "for",
        "par",
        "pour",
        "rip",
        "complete",
        "complet",
        "proper",
        "real",
        "repack",
        "rerip",
        "internal",
        "sample",
        "proof",
        "extras",
        "trailer",
        "retail",
        "colorized",
        "classic",
        "extended",
        "unrated",
        "uncut",
        "uncensored",
        "remastered",
        "restored",
        "collector",
        "special",
        "limited",
        "theatrical",
        "criterion",
        "deluxe",
        "fan",
        "ultimate",
        "imax",
        "dual",
        "widescreen",
        "reencoded",
        "screener",
        "remux",
        "hybrid",
        "3d",
        "sbs",
        "hsbs",
        "hou",
        "hdr",
        "hdr10",
        "sdr",
        "dv",
        "mux",
        "oar",
        "stv",
        "part",
        "pt",
        "cd",
    ]
}

/// Season/episode number sanity limits (config `episodes`:
/// `season_max_range` 100). Episodes are only bounded by digit count.
pub(crate) const SEASON_MAX: i64 = 100;
