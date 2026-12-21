// Station sources scraped outside RadioBrowser (TODO: "find/scrape iradio
// stations and add to db - don't skip").
//
// Every source is best-effort: a source that fails to fetch or parse logs
// and the remaining sources still run, and every station a source yields is
// upserted — nothing is filtered out ("don't skip"). Stations carry no
// RadioBrowser UUID, so each gets a deterministic UUIDv5 derived from the
// source and the stream URL; mm_radio upserts on the address either way.
//
// Sources:
//   * deroverda/recommended-radio-streams — the single aggregated
//     all-stations.m3u (a few hundred curated stations).
//   * mikepierce/internet-radio-streams — one .m3u per station group; the
//     repo tree is listed through the GitHub API and each file fetched.
//   * dir.xiph.org — the Icecast directory's random-selection index page
//     (a few dozen per run; the selection rotates, so repeated runs
//     accumulate). Genre badges become the tags column.
//
// The Wikipedia list, mytuner-radio.com, internet-radio.com and
// getmeradio.com are deliberately not scraped: the Wikipedia list carries
// no stream URLs (names only, mostly dead entries), and the three are
// unversioned HTML sites whose markup churns; RadioBrowser already covers
// that ground. Revisit if the lists gain stable machine-readable feeds.

use serde_json::Value;
use sqlx::PgPool;

/// A station found in a scraped list.
pub struct ScrapedStation {
    pub name: String,
    /// The stream URL; also the mm_radio upsert key (address).
    pub address: String,
    pub tags: Option<String>,
}

const DEROVERDA_PLAYLIST_URL: &str = "https://raw.githubusercontent.com/deroverda/recommended-radio-streams/main/playlists/all-stations.m3u";
const MIKEPIERCE_TREE_URL: &str =
    "https://api.github.com/repos/mikepierce/internet-radio-streams/git/trees/main?recursive=1";
const MIKEPIERCE_RAW_BASE: &str =
    "https://raw.githubusercontent.com/mikepierce/internet-radio-streams/main/";
const XIPH_INDEX_URL: &str = "https://dir.xiph.org/";

/// Run every source in turn and upsert what each yields. Failures are
/// logged per source; the call always completes so one broken source can
/// never stall the importer.
pub async fn scrape_all(http: &reqwest::Client, sqlx_pool_rw: &PgPool) {
    for (source, stations) in [
        ("recommended-radio-streams", scrape_deroverda(http).await),
        ("internet-radio-streams", scrape_mikepierce(http).await),
        ("xiph-directory", scrape_xiph(http).await),
    ] {
        match stations {
            Ok(stations) => {
                let upserted = upsert_stations(sqlx_pool_rw, source, stations).await;
                println!("Scraped source {source}: {upserted} stations upserted into mm_radio.");
            }
            Err(error) => {
                eprintln!("Scraped source {source} failed: {error}");
            }
        }
    }
}

/// Upsert every scraped station. Returns how many rows were written.
async fn upsert_stations(
    sqlx_pool_rw: &PgPool,
    source: &str,
    stations: Vec<ScrapedStation>,
) -> usize {
    let mut upserted = 0usize;
    for station in stations {
        // Deterministic stand-in for the RadioBrowser UUID: the same
        // source+address always maps to the same station row identity.
        let seed = format!("mediakraken-iradio:{source}:{}", station.address);
        let station_uuid = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, seed.as_bytes());
        match mk_lib_database::database_media::mk_lib_database_media_iradio::mk_lib_database_media_iradio_upsert(
            sqlx_pool_rw,
            &station_uuid.to_string(),
            &station.name,
            &station.address,
            None,
            None,
            station.tags.as_deref(),
            &station.address,
        )
        .await
        {
            Ok(_) => upserted += 1,
            Err(error) => {
                eprintln!(
                    "Failed to upsert scraped station '{}' ({}): {error}",
                    station.name, station.address
                );
            }
        }
    }
    upserted
}

/// deroverda/recommended-radio-streams: the aggregated all-stations playlist.
async fn scrape_deroverda(http: &reqwest::Client) -> Result<Vec<ScrapedStation>, String> {
    let content = http_get_text(http, DEROVERDA_PLAYLIST_URL).await?;
    let stations = parse_m3u(&content)
        .into_iter()
        .map(|(name, address)| ScrapedStation {
            name,
            address,
            tags: Some("recommended-radio-streams".to_string()),
        })
        .collect();
    Ok(stations)
}

/// mikepierce/internet-radio-streams: list the repo tree, fetch every .m3u
/// blob, and merge the playlists (the file name becomes the tag).
async fn scrape_mikepierce(http: &reqwest::Client) -> Result<Vec<ScrapedStation>, String> {
    let tree: Value = http
        .get(MIKEPIERCE_TREE_URL)
        .header(reqwest::header::USER_AGENT, "MediaKraken/mkiradio")
        .send()
        .await
        .map_err(|error| format!("tree request failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("tree request failed: {error}"))?
        .json()
        .await
        .map_err(|error| format!("tree JSON parse failed: {error}"))?;

    let playlist_paths: Vec<&str> = tree["tree"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter(|entry| {
                    entry["type"].as_str() == Some("blob")
                        && entry["path"]
                            .as_str()
                            .is_some_and(|path| path.ends_with(".m3u"))
                })
                .filter_map(|entry| entry["path"].as_str())
                .collect()
        })
        .unwrap_or_default();

    let mut stations = Vec::new();
    let mut failed = 0usize;
    for path in &playlist_paths {
        let url = format!("{MIKEPIERCE_RAW_BASE}{path}");
        match http_get_text(http, &url).await {
            Ok(content) => {
                let tag = path.trim_end_matches(".m3u").to_string();
                stations.extend(parse_m3u(&content).into_iter().map(|(name, address)| {
                    ScrapedStation {
                        name,
                        address,
                        tags: Some(format!("internet-radio-streams:{tag}")),
                    }
                }));
            }
            Err(error) => {
                failed += 1;
                eprintln!("Playlist {path} fetch failed: {error}");
            }
        }
    }
    if failed > 0 {
        eprintln!(
            "{failed} of {} playlists failed to fetch",
            playlist_paths.len()
        );
    }
    Ok(stations)
}

/// dir.xiph.org: the random-selection index page. Each station is a card
/// with its name in `card-title` and its stream URL in the Play link; the
/// genre badges in between become tags. Stations whose Play href is empty
/// have no stream yet and are skipped (there is nothing to play).
async fn scrape_xiph(http: &reqwest::Client) -> Result<Vec<ScrapedStation>, String> {
    let html = http_get_text(http, XIPH_INDEX_URL).await?;
    Ok(parse_xiph_index(&html))
}

async fn http_get_text(http: &reqwest::Client, url: &str) -> Result<String, String> {
    http.get(url)
        .header(reqwest::header::USER_AGENT, "MediaKraken/mkiradio")
        .send()
        .await
        .map_err(|error| format!("{url} request failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("{url} request failed: {error}"))?
        .text()
        .await
        .map_err(|error| format!("{url} body read failed: {error}"))
}

/// Parse an M3U playlist into (name, URL) pairs: an `#EXTINF:-1,Name` line
/// is followed by the stream URL on the next non-comment line. Some
/// playlists trail URLs with a stray comma or semicolon; strip those, and
/// drop a leading UTF-8 BOM (it would otherwise turn the `#EXTM3U` header
/// into a bogus stream URL). Entries without an EXTINF title fall back to
/// the URL itself as the name.
fn parse_m3u(content: &str) -> Vec<(String, String)> {
    let mut stations = Vec::new();
    let mut pending_name: Option<String> = None;
    for line in content.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            // "#EXTINF:-1,Name" — the display title is everything after
            // the first comma; some variants omit it entirely.
            pending_name = Some(
                rest.split_once(',')
                    .map(|(_, name)| name.trim().to_string())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_default(),
            );
        } else if line.starts_with('#') || line.is_empty() {
            // #EXTM3U, "# Group:", "# Homepage:" and friends.
            continue;
        } else {
            let address = line.trim_end_matches([' ', ',', ';']).to_string();
            if address.is_empty() {
                continue;
            }
            let name = pending_name
                .take()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| address.clone());
            stations.push((name, address));
        }
    }
    stations
}

/// Parse the Xiph directory index into stations. The card structure is
/// stable (bootstrap card markup):
///
/// `<h5 class="card-title">NAME</h5>` … genre badges …
/// `<a href="URL" class="btn btn-sm btn-primary">Play</a>`
///
/// `(?s)` lets the card regex span the markup between the title and the
/// Play link; the match is non-greedy so cards never bleed into each other.
fn parse_xiph_index(html: &str) -> Vec<ScrapedStation> {
    let card_re = match fancy_regex::Regex::new(
        r#"(?s)<h5 class="card-title">(.*?)</h5>(.*?)<a href="([^"]*)"[^>]*>\s*Play\s*</a>"#,
    ) {
        Ok(regex) => regex,
        Err(error) => {
            eprintln!("xiph card regex failed to compile: {error}");
            return Vec::new();
        }
    };
    let genre_re = match fancy_regex::Regex::new(r#"href="/genres/[^"]*"[^>]*>([^<]+)</a>"#) {
        Ok(regex) => regex,
        Err(error) => {
            eprintln!("xiph genre regex failed to compile: {error}");
            return Vec::new();
        }
    };

    let mut stations = Vec::new();
    for caps in card_re.captures_iter(html) {
        let Ok(caps) = caps else { continue };
        let name = decode_html_entities(caps.get(1).map(|m| m.as_str()).unwrap_or("").trim());
        let url = caps.get(3).map(|m| m.as_str()).unwrap_or("").trim();
        if name.is_empty() || url.is_empty() {
            continue;
        }
        let body = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let genres: Vec<String> = genre_re
            .captures_iter(body)
            .filter_map(Result::ok)
            .filter_map(|caps| caps.get(1).map(|m| decode_html_entities(m.as_str().trim())))
            .filter(|genre| !genre.is_empty())
            .collect();
        stations.push(ScrapedStation {
            name,
            address: url.to_string(),
            tags: if genres.is_empty() {
                Some("xiph-directory".to_string())
            } else {
                Some(format!("xiph-directory:{}", genres.join(",")))
            },
        });
    }
    stations
}

/// Decode the handful of HTML entities the directory pages actually use
/// (numeric references included); anything else passes through untouched.
fn decode_html_entities(text: &str) -> String {
    let mut decoded = text.replace("&lt;", "<");
    decoded = decoded.replace("&gt;", ">");
    decoded = decoded.replace("&quot;", "\"");
    decoded = decoded.replace("&#39;", "'");
    decoded = decoded.replace("&apos;", "'");
    decoded = decoded.replace("&amp;", "&");
    decoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_m3u_extracts_titles_and_strips_trailing_punctuation() {
        let playlist = "\
#EXTM3U
# Group: All stations
# Homepage: https://example.com
#EXTINF:-1,Example Station
http://stream.example.com:8000/,
# Homepage: https://other.example
#EXTINF:-1,Other Station
https://stream.example.org/live;
#EXTINF:-1
http://no-title.example/stream
#EXTINF:-1,
http://empty-title.example/stream
";
        let stations = parse_m3u(playlist);
        assert_eq!(stations.len(), 4);
        assert_eq!(
            stations[0],
            (
                "Example Station".to_string(),
                "http://stream.example.com:8000/".to_string()
            )
        );
        assert_eq!(
            stations[1],
            (
                "Other Station".to_string(),
                "https://stream.example.org/live".to_string()
            )
        );
        // No title after the comma: the URL becomes the name.
        assert_eq!(stations[2].0, "http://no-title.example/stream");
        // Empty title: same fallback.
        assert_eq!(stations[3].0, "http://empty-title.example/stream");
    }

    #[test]
    fn parse_m3u_ignores_comments_and_blank_lines() {
        let stations = parse_m3u("#EXTM3U\n\n# just a comment\n");
        assert!(stations.is_empty());
    }

    #[test]
    fn parse_m3u_strips_leading_bom() {
        // A BOM in front of #EXTM3U would otherwise parse as a URL entry.
        let stations = parse_m3u("\u{feff}#EXTM3U\n#EXTINF:-1,Station\nhttp://stream.example/x\n");
        assert_eq!(stations.len(), 1);
        assert_eq!(stations[0].0, "Station");
        assert_eq!(stations[0].1, "http://stream.example/x");
    }

    #[test]
    fn parse_xiph_index_extracts_names_urls_and_genres() {
        let html = r#"
<div class="card shadow-sm mt-3">
    <div class="card-body">
        <h5 class="card-title">A Call to Repentance Radio</h5>
        <h6 class="card-subtitle mb-2 text-muted">On Air: something</h6>
        <p class="card-text">Gospel of Jesus Christ &amp; more</p>
    </div>
    <div class="card-footer d-block text-muted">
        1 Listeners &mdash;
        <a href="/genres/Sermons%20and%20Worship" class="badge badge-secondary">Sermons and Worship</a>
        <a href="/genres/Christian%20Gospel" class="badge badge-secondary">Christian Gospel</a>
        &mdash;
        <a href="/codecs/MP3" class="badge badge-primary">MP3</a>
        <div class="d-inline-block float-right">
            <a href="http://s6.voscast.com:12002/stream/1/" class="btn btn-sm btn-primary">Play</a>
        </div>
    </div>
</div>
<div class="card shadow-sm mt-3">
    <div class="card-body">
        <h5 class="card-title">No Stream Station</h5>
    </div>
    <div class="card-footer d-block text-muted">
        <div class="d-inline-block float-right">
            <a href="" class="btn btn-sm btn-primary">Play</a>
        </div>
    </div>
</div>
<div class="card shadow-sm mt-3">
    <div class="card-body">
        <h5 class="card-title">Plain Station</h5>
    </div>
    <div class="card-footer d-block text-muted">
        <a href="http://plain.example:8000/stream" class="btn btn-sm btn-primary">Play</a>
    </div>
</div>
"#;
        let stations = parse_xiph_index(html);
        assert_eq!(stations.len(), 2, "the streamless station is skipped");
        assert_eq!(stations[0].name, "A Call to Repentance Radio");
        assert_eq!(stations[0].address, "http://s6.voscast.com:12002/stream/1/");
        assert_eq!(
            stations[0].tags.as_deref(),
            Some("xiph-directory:Sermons and Worship,Christian Gospel")
        );
        assert_eq!(stations[1].name, "Plain Station");
        assert_eq!(stations[1].tags.as_deref(), Some("xiph-directory"));
    }

    #[test]
    fn decode_html_entities_handles_common_forms() {
        assert_eq!(
            decode_html_entities(
                "Rock &amp; Roll &lt;live&gt; &#39;tune&#39; in &quot;stereo&quot;"
            ),
            "Rock & Roll <live> 'tune' in \"stereo\""
        );
        assert_eq!(
            decode_html_entities("plain & untouched"),
            "plain & untouched"
        );
    }

    /// Live smoke test for the three sources: each must fetch and parse to
    /// at least a minimum number of stations. Needs network; run with
    /// `cargo test -p mkiradio -- --ignored`.
    #[tokio::test]
    #[ignore = "hits the network"]
    async fn live_sources_yield_stations() {
        let http = reqwest::Client::builder()
            .user_agent("MediaKraken/mkiradio-test")
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .unwrap();
        let deroverda = scrape_deroverda(&http).await.expect("deroverda source");
        assert!(
            deroverda.len() > 100,
            "deroverda yielded {}",
            deroverda.len()
        );
        assert!(deroverda.iter().all(|s| s.address.starts_with("http")));
        let mikepierce = scrape_mikepierce(&http).await.expect("mikepierce source");
        assert!(
            mikepierce.len() > 20,
            "mikepierce yielded {}",
            mikepierce.len()
        );
        let xiph = scrape_xiph(&http).await.expect("xiph source");
        assert!(xiph.len() >= 5, "xiph yielded {}", xiph.len());
        assert!(
            xiph.iter()
                .all(|s| !s.name.is_empty() && s.address.starts_with("http"))
        );
    }
}
