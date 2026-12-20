//! MediaKraken API helpers for the widget, ported from theater_roku's
//! HttpCommon.brs and the per-task request/response handling. The widget
//! runs in the TV's browser context, so the session cookie is managed by
//! the webview (every fetch uses `credentials: "include"`) instead of the
//! Roku channel's manual Cookie header echo — the parsing side of every
//! endpoint stays identical.

/// The server base URL without a trailing slash (port of
/// `MK_ServerOrigin`): it doubles as the URL base so a trailing slash in
/// the configured URL cannot produce a "//api/login".
pub fn server_origin(server_url: &str) -> String {
    let mut url = server_url.to_string();
    while url.ends_with('/') {
        url.pop();
    }
    url
}

/// Fallback server URL when nothing is stored (port of
/// `MK_DefaultServerUrl`).
pub fn default_server_url() -> &'static str {
    "https://mk.mediakraken.media"
}

/// The "error" string of a JSON error body, or "" when it is absent or the
/// body does not parse (port of `MK_JsonErrorText`). Used to show the
/// server's own message on 4xx/5xx.
pub fn json_error_text(body: &str) -> String {
    if body.is_empty() {
        return String::new();
    }
    match serde_json::from_str::<serde_json::Value>(body) {
        Ok(parsed) => parsed
            .get("error")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string(),
        Err(_) => String::new(),
    }
}

/// Minimal JSON string escaping for request bodies (port of
/// `MK_JsonEscape`): quotes, backslash and the control characters are
/// escaped; everything else passes through.
pub fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out
}

/// Percent-encode a value for a URL path segment or query value. Stricter
/// than `encodeURIComponent` (only the RFC 3986 unreserved set survives):
/// every value encoded with it is a media guid or a number, so the extra
/// strictness is free and keeps the encoded form stable.
pub fn url_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => {
                out.push('%');
                // Uppercase hex, matching the common encoders.
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0f) as usize] as char);
            }
        }
    }
    out
}

/// One title in a category listing (`GET /api/catalog/<category>` answers
/// `{ "category": ..., "items": [ ... ] }`).
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogItem {
    pub guid: String,
    pub title: String,
    pub subtitle: String,
    /// Server-relative poster path; "" when the record has none.
    pub poster: String,
}

/// Pull the items array out of a catalog response, tolerating missing or
/// wrongly typed fields the way the Roku task did (`DoesExist` + type
/// checks).
pub fn parse_catalog_items(body: &str) -> Vec<CatalogItem> {
    let mut items = Vec::new();
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(body) else {
        return items;
    };
    let Some(array) = parsed.get("items").and_then(|value| value.as_array()) else {
        return items;
    };
    for item in array {
        let Some(object) = item.as_object() else {
            continue;
        };
        items.push(CatalogItem {
            guid: object
                .get("guid")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string(),
            title: object
                .get("title")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string(),
            subtitle: object
                .get("subtitle")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string(),
            poster: object
                .get("poster")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string(),
        });
    }
    items
}

/// One chapter marker (`GET /api/catalog/movie/<guid>/chapters` answers
/// `{ "guid": ..., "chapters": [ { "position": <seconds>, "title": ... } ] }`).
#[derive(Clone, Debug, PartialEq)]
pub struct Chapter {
    /// Start position in seconds.
    pub position: f64,
    pub title: String,
}

/// Pull the chapter markers out of a chapters response. Positions arrive as
/// JSON numbers of either integer or float spelling; coerce every spelling
/// to f64 so the player's seek field gets one consistent type (port of the
/// ChaptersTask coercion). Entries without a usable, non-negative position
/// are dropped.
pub fn parse_chapters(body: &str) -> Vec<Chapter> {
    let mut chapters = Vec::new();
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(body) else {
        return chapters;
    };
    let Some(array) = parsed.get("chapters").and_then(|value| value.as_array()) else {
        return chapters;
    };
    for entry in array {
        let Some(object) = entry.as_object() else {
            continue;
        };
        let Some(position) = object.get("position").and_then(|value| value.as_f64()) else {
            continue;
        };
        if position < 0.0 || !position.is_finite() {
            continue;
        }
        chapters.push(Chapter {
            position,
            title: object
                .get("title")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string(),
        });
    }
    chapters
}

/// The saved resume position (seconds) from
/// `GET /user/playback/position?media=<guid>` (`{ "ok": true, "position":
/// <seconds> }`). Integer and float spellings both coerce; negatives clamp
/// to 0 (port of the ResumeTask coercion).
pub fn parse_resume_position(body: &str) -> Option<f64> {
    let parsed = serde_json::from_str::<serde_json::Value>(body).ok()?;
    let position = parsed.get("position")?.as_f64()?;
    Some(if position < 0.0 { 0.0 } else { position })
}

/// The signed playlist URL from `POST /user/playback/hls/start` (the
/// server only signs it when MKWEBAPP_SIGNING_KEY is set).
pub fn parse_playlist_url(body: &str) -> Option<String> {
    let parsed = serde_json::from_str::<serde_json::Value>(body).ok()?;
    parsed
        .get("playlist_url")
        .and_then(|value| value.as_str())
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// The `user_id` of a successful `POST /api/login` (logged only).
pub fn parse_login_user_id(body: &str) -> Option<i64> {
    let parsed = serde_json::from_str::<serde_json::Value>(body).ok()?;
    parsed.get("user_id").and_then(|value| value.as_i64())
}

/// The first variant playlist URI from a master playlist, resolved against
/// the master URL: the line following the first `#EXT-X-STREAM-INF` tag,
/// which is either absolute or relative to the master's directory. Returns
/// "" when the master carries no (yet) variant (port of the HlsStartTask
/// helper, mirroring the web player's parser).
pub fn first_variant_url(master_body: &str, master_url: &str) -> String {
    if master_body.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = master_body.split('\n').collect();
    for index in 0..lines.len().saturating_sub(1) {
        let line = lines[index].trim();
        if line.starts_with("#EXT-X-STREAM-INF") {
            let candidate = lines[index + 1].trim();
            if candidate.is_empty() {
                break;
            }
            if candidate.starts_with("http://") || candidate.starts_with("https://") {
                return candidate.to_string();
            }
            // Relative URI: resolve against the master URL's directory.
            let Some(last_slash) = master_url.rfind('/') else {
                return String::new();
            };
            return format!("{}{}", &master_url[..=last_slash], candidate);
        }
    }
    String::new()
}

/// Whether a playlist body is a complete HLS manifest: only a body carrying
/// the `#EXTM3U` header counts as ready (a 200 with a truncated body means
/// the read caught ffmpeg mid-rewrite — port of the HlsStartTask readiness
/// check).
pub fn playlist_is_ready(body: &str) -> bool {
    body.starts_with("#EXTM3U")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_origin_strips_trailing_slashes() {
        assert_eq!(server_origin("https://mk.example"), "https://mk.example");
        assert_eq!(server_origin("https://mk.example/"), "https://mk.example");
        assert_eq!(server_origin("https://mk.example///"), "https://mk.example");
    }

    #[test]
    fn json_escape_matches_roku_helper() {
        assert_eq!(json_escape(r#"a"b\c"#), r#"a\"b\\c"#);
        assert_eq!(json_escape("tab\there"), "tab\\there");
        assert_eq!(json_escape("plain"), "plain");
        assert_eq!(json_escape("ünïcödé"), "ünïcödé");
    }

    #[test]
    fn json_error_text_reads_error_field() {
        assert_eq!(
            json_error_text(r#"{"error":"bad password"}"#),
            "bad password"
        );
        assert_eq!(json_error_text(r#"{"other":1}"#), "");
        assert_eq!(json_error_text("not json"), "");
        assert_eq!(json_error_text(""), "");
    }

    #[test]
    fn url_escape_keeps_unreserved_only() {
        assert_eq!(url_escape("abc-123_.~"), "abc-123_.~");
        assert_eq!(url_escape("a b"), "a%20b");
        assert_eq!(url_escape("/"), "%2F");
        assert_eq!(url_escape("="), "%3D");
    }

    #[test]
    fn parse_catalog_items_tolerates_missing_fields() {
        let body = r#"{"category":"movie","items":[
            {"guid":"g1","title":"One","subtitle":"2001","poster":"/p1.jpg"},
            {"guid":"g2"},
            "not-an-object"
        ]}"#;
        let items = parse_catalog_items(body);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].guid, "g1");
        assert_eq!(items[0].poster, "/p1.jpg");
        assert_eq!(items[1].title, "");
        assert_eq!(items[1].poster, "");
    }

    #[test]
    fn parse_chapters_coerces_and_drops() {
        let body = r#"{"chapters":[
            {"position":0,"title":"Start"},
            {"position":61.5,"title":"Middle"},
            {"position":-5,"title":"Bad"},
            {"position":"7","title":"String position"},
            {"title":"No position"}
        ]}"#;
        let chapters = parse_chapters(body);
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].position, 0.0);
        assert_eq!(chapters[1].position, 61.5);
    }

    #[test]
    fn parse_resume_position_clamps_negatives() {
        assert_eq!(
            parse_resume_position(r#"{"ok":true,"position":120}"#),
            Some(120.0)
        );
        assert_eq!(
            parse_resume_position(r#"{"ok":true,"position":-3}"#),
            Some(0.0)
        );
        assert_eq!(parse_resume_position(r#"{"ok":true}"#), None);
        assert_eq!(parse_resume_position("junk"), None);
    }

    #[test]
    fn parse_playlist_url_requires_nonempty_string() {
        assert_eq!(
            parse_playlist_url(
                r#"{"ok":true,"playlist_url":"/user/playback/hls/x/master.m3u8?t=1"}"#
            ),
            Some("/user/playback/hls/x/master.m3u8?t=1".to_string())
        );
        assert_eq!(parse_playlist_url(r#"{"ok":true,"playlist_url":""}"#), None);
        assert_eq!(parse_playlist_url(r#"{"ok":true}"#), None);
    }

    #[test]
    fn first_variant_url_resolves_relative_and_absolute() {
        let master = "https://mk.example/user/playback/hls/x/master.m3u8?t=1";
        let body = "#EXTM3U\n#EXT-X-STREAM-INF:PROGRAM-ID=1,BANDWIDTH=800000\n720p.m3u8?t=1\n";
        assert_eq!(
            first_variant_url(body, master),
            "https://mk.example/user/playback/hls/x/720p.m3u8?t=1"
        );
        let absolute = "#EXT-X-STREAM-INF:BANDWIDTH=1\nhttps://other.example/v.m3u8\n";
        assert_eq!(
            first_variant_url(absolute, master),
            "https://other.example/v.m3u8"
        );
        assert_eq!(first_variant_url("#EXTM3U\n", master), "");
        assert_eq!(first_variant_url("", master), "");
    }

    #[test]
    fn playlist_readiness_requires_extm3u() {
        assert!(playlist_is_ready("#EXTM3U\n#EXT-X-VERSION:3\n"));
        assert!(!playlist_is_ready(""));
        assert!(!playlist_is_ready("garbage"));
    }

    #[test]
    fn login_user_id_parsing() {
        assert_eq!(parse_login_user_id(r#"{"user_id":42}"#), Some(42));
        assert_eq!(parse_login_user_id(r#"{"user_id":"42"}"#), None);
        assert_eq!(parse_login_user_id("junk"), None);
    }
}
