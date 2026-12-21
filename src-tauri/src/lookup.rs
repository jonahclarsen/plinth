//! Finds album artwork and release dates by name: Apple's iTunes Search API first, then Deezer for
//! releases Apple doesn't carry. Neither needs a key. Deezer's API sends no CORS headers, so the
//! search runs here rather than in the webview.
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::time::Duration;

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub title: String,
    pub artist: String,
    /// `YYYY-MM-DD`, or empty when the service has none.
    pub date: String,
    pub thumbnail: String,
    /// The largest image the service will render.
    pub full: String,
    pub service: String,
}

const USER_AGENT: &str = "Plinth/1.1";
const MAX_IMAGE: u64 = 60 * 1024 * 1024;

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(12))
        .user_agent(USER_AGENT)
        .build()
}
fn get_json(agent: &ureq::Agent, url: &str, query: &[(&str, &str)]) -> Result<serde_json::Value, String> {
    let mut request = agent.get(url);
    for (key, value) in query {
        request = request.query(key, value);
    }
    let body = request.call().map_err(|e| e.to_string())?.into_string().map_err(|e| e.to_string())?;
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

/// Lowercase words of letters and digits.
pub fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('&', " and ")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}
/// Apple appends the release type to singles and EPs.
pub fn clean_title(title: &str) -> String {
    let trimmed = title.trim();
    for suffix in [" - Single", " - EP"] {
        if let Some(stripped) = trimmed.strip_suffix(suffix) {
            return stripped.trim().to_owned();
        }
    }
    trimmed.to_owned()
}
/// How many of the query's words the album's title and artist contain, with a bonus when the
/// title is exactly the words left over after the artist.
fn score(query: &[String], found: &Found) -> usize {
    let title = words(&found.title);
    let mut have = title.clone();
    have.extend(words(&found.artist));
    let matched = query.iter().filter(|w| have.contains(w)).count();
    let exact = !title.is_empty() && title.iter().all(|w| query.contains(w));
    matched * 2 + usize::from(exact)
}
fn key(found: &Found) -> String {
    format!("{}\n{}", words(&found.title).join(" "), words(&found.artist).join(" "))
}

fn apple(agent: &ureq::Agent, query: &str, country: &str) -> Result<Vec<Found>, String> {
    let json = get_json(
        agent,
        "https://itunes.apple.com/search",
        &[("term", query), ("media", "music"), ("entity", "album"), ("limit", "25"), ("country", country)],
    )?;
    Ok(json["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let art = r["artworkUrl100"].as_str()?;
            let sized = |size: u32| match art.rfind('/') {
                Some(slash) => format!("{}/{size}x{size}bb.jpg", &art[..slash]),
                None => art.to_owned(),
            };
            Some(Found {
                title: clean_title(r["collectionName"].as_str()?),
                artist: r["artistName"].as_str()?.to_owned(),
                date: r["releaseDate"].as_str().unwrap_or_default().chars().take(10).collect(),
                thumbnail: sized(300),
                // Apple's image server renders any size up to the source, so this returns the original.
                full: sized(10000),
                service: "Apple Music".into(),
            })
        })
        .collect())
}

/// Deezer serves covers up to 1500 px; larger requests fall back to 1200 px or fail.
fn deezer_cover(md5: &str, size: u32) -> String {
    format!("https://cdn-images.dzcdn.net/images/cover/{md5}/{size}x{size}-000000-100-0-0.jpg")
}
fn deezer(agent: &ureq::Agent, query: &str) -> Result<Vec<Found>, String> {
    let json = get_json(agent, "https://api.deezer.com/search/album", &[("q", query), ("limit", "12")])?;
    let albums: Vec<(u64, Found)> = json["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let md5 = r["md5_image"].as_str().filter(|m| m.chars().all(|c| c.is_ascii_hexdigit()) && !m.is_empty())?;
            Some((
                r["id"].as_u64()?,
                Found {
                    title: r["title"].as_str()?.trim().to_owned(),
                    artist: r["artist"]["name"].as_str()?.to_owned(),
                    date: String::new(),
                    thumbnail: deezer_cover(md5, 300),
                    full: deezer_cover(md5, 1500),
                    service: "Deezer".into(),
                },
            ))
        })
        .collect();
    // Search results omit release dates; each album's own record has one.
    let dated = std::thread::scope(|scope| {
        let handles: Vec<_> = albums
            .into_iter()
            .map(|(id, mut found)| {
                scope.spawn(move || {
                    if let Ok(album) = get_json(agent, &format!("https://api.deezer.com/album/{id}"), &[]) {
                        let date = album["release_date"].as_str().unwrap_or_default();
                        if date != "0000-00-00" {
                            found.date = date.to_owned();
                        }
                    }
                    found
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect::<Vec<_>>()
    });
    Ok(dated)
}

/// Combines both services, best match first. When both carry an album, Apple's larger artwork wins
/// and Deezer fills in a missing date.
pub fn merge(query: &str, apple: Vec<Found>, deezer: Vec<Found>, limit: usize) -> Vec<Found> {
    let wanted = words(query);
    let mut all: Vec<Found> = Vec::new();
    for found in apple.into_iter().chain(deezer) {
        if let Some(existing) = all.iter_mut().find(|f| key(f) == key(&found) || f.full == found.full) {
            if existing.date.is_empty() {
                existing.date = found.date;
            }
            continue;
        }
        all.push(found);
    }
    let mut ranked: Vec<(usize, usize, Found)> = all
        .into_iter()
        .enumerate()
        .map(|(index, found)| (score(&wanted, &found), index, found))
        .filter(|(score, _, _)| *score > 0)
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    ranked.into_iter().take(limit).map(|(_, _, f)| f).collect()
}

pub fn search(query: &str, country: &str) -> Result<Vec<Found>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(vec![]);
    }
    let country = if country.len() == 2 && country.chars().all(|c| c.is_ascii_alphabetic()) { country } else { "US" };
    let agent = agent();
    let (apple, deezer) = std::thread::scope(|scope| {
        let a = scope.spawn(|| apple(&agent, query, country));
        let d = scope.spawn(|| deezer(&agent, query));
        (a.join().unwrap_or_else(|_| Err("Search failed".into())), d.join().unwrap_or_else(|_| Err("Search failed".into())))
    });
    if let (Err(a), Err(_)) = (&apple, &deezer) {
        return Err(a.clone());
    }
    Ok(merge(query, apple.unwrap_or_default(), deezer.unwrap_or_default(), 12))
}

/// Only Apple's and Deezer's image servers, over HTTPS.
pub fn trusted_image(url: &str) -> bool {
    let Ok(parsed) = tauri::Url::parse(url) else { return false };
    let host = parsed.host_str().unwrap_or_default();
    parsed.scheme() == "https"
        && (host == "mzstatic.com" || host.ends_with(".mzstatic.com") || host.ends_with(".dzcdn.net"))
}
pub fn download(url: &str) -> Result<Vec<u8>, String> {
    if !trusted_image(url) {
        return Err("Artwork must come from Apple Music or Deezer".into());
    }
    let response = agent().get(url).call().map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    response.into_reader().take(MAX_IMAGE + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_IMAGE {
        return Err("Artwork is too large".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn found(title: &str, artist: &str, date: &str, service: &str) -> Found {
        Found { title: title.into(), artist: artist.into(), date: date.into(), thumbnail: String::new(), full: format!("{service}/{title}"), service: service.into() }
    }
    #[test]
    fn strips_release_type() {
        assert_eq!(clean_title("Logan Paul - Single"), "Logan Paul");
        assert_eq!(clean_title("Heroine - EP"), "Heroine");
        assert_eq!(clean_title("Hamartia"), "Hamartia");
    }
    #[test]
    fn ranks_title_and_artist_above_title_alone() {
        let results = merge(
            "hamartia col3trane",
            vec![found("Hamartia", "Novembers Doom", "2017-04-14", "Apple Music")],
            vec![found("Hamartia", "Col3trane", "2024-11-22", "Deezer")],
            10,
        );
        assert_eq!(results[0].artist, "Col3trane");
        assert_eq!(results[1].artist, "Novembers Doom");
    }
    #[test]
    fn prefers_apple_and_borrows_deezer_date() {
        let results = merge(
            "in rainbows",
            vec![found("In Rainbows", "Radiohead", "", "Apple Music")],
            vec![found("In Rainbows", "Radiohead", "2007-10-10", "Deezer")],
            10,
        );
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].service, "Apple Music");
        assert_eq!(results[0].date, "2007-10-10");
    }
    #[test]
    fn drops_unrelated_results() {
        assert!(merge("hamartia", vec![found("Other", "Someone", "", "Deezer")], vec![], 10).is_empty());
    }
    #[test]
    fn trusts_only_artwork_hosts() {
        assert!(trusted_image("https://is1-ssl.mzstatic.com/image/thumb/a/10000x10000bb.jpg"));
        assert!(trusted_image("https://cdn-images.dzcdn.net/images/cover/abc/1500x1500-000000-100-0-0.jpg"));
        assert!(!trusted_image("http://cdn-images.dzcdn.net/x.jpg"));
        assert!(!trusted_image("https://dzcdn.net.example.com/x.jpg"));
        assert!(!trusted_image("https://example.com/mzstatic.com.jpg"));
    }
}

/// Hits the real services: `cargo test live_lookup -- --ignored --nocapture`.
#[cfg(test)]
mod live {
    #[test]
    #[ignore]
    fn live_lookup() {
        for query in ["hamartia col3trane", "in rainbows radiohead"] {
            let results = super::search(query, "US").unwrap();
            for r in &results {
                println!("{query}: {} | {} | {} | {} | {}", r.title, r.artist, r.date, r.service, r.full);
            }
            let first = &results[0];
            let bytes = super::download(&first.full).unwrap();
            let size = image::load_from_memory(&bytes).unwrap();
            println!("{query}: first cover {}x{}", size.width(), size.height());
            assert!(size.width() >= 1000);
        }
    }
}
