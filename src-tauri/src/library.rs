use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Album {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub date: String,
    pub url: String,
    #[serde(default)]
    pub playlist: String,
    pub cover: String,
    pub original: String,
    pub enabled: bool,
    /// The iTunes artwork URL a downloaded cover came from; empty for a local file.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Layout {
    pub columns: u32,
    pub gap: f64,
    pub row_gap: Option<f64>,
    pub top: f64,
    pub radius: f64,
    pub rounded_on_hover: bool,
    pub shadow: f64,
}
impl Default for Layout {
    fn default() -> Self {
        Self {
            columns: 12,
            gap: 6.,
            row_gap: None,
            top: 42.,
            radius: 5.,
            rounded_on_hover: false,
            shadow: 0.4,
        }
    }
}
#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub logo: crate::branding::Logo,
    pub layout: Layout,
    pub wide_layout: Layout,
    pub hover_scale: f64,
    pub hover_speed: f64,
    pub hover_enabled: bool,
    pub hover_in_background: bool,
    pub push_neighbors: bool,
    pub sort: String,
    pub shuffle_seed: u32,
    pub shuffle_daily: bool,
    pub theme: String,
    pub desktop_enabled: bool,
    pub all_spaces: bool,
    pub target_space: Option<u8>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            logo: crate::branding::Logo::default(),
            layout: Layout::default(),
            wide_layout: Layout {
                columns: 18,
                ..Layout::default()
            },
            hover_scale: 2.1,
            hover_speed: 1.,
            hover_enabled: true,
            hover_in_background: true,
            push_neighbors: true,
            sort: "artist".into(),
            shuffle_seed: 0,
            shuffle_daily: false,
            theme: "dark".into(),
            desktop_enabled: true,
            all_spaces: true,
            target_space: None,
        }
    }
}
#[derive(Clone, Serialize, Deserialize, Default, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Library {
    pub albums: Vec<Album>,
    pub settings: Settings,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub added: usize,
    pub duplicates: usize,
    pub errors: Vec<String>,
}
pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .expect("OS data directory unavailable")
        .join("com.plinth.desktop")
}
pub fn load(dir: &Path) -> Result<Library, String> {
    let path = dir.join("library.json");
    if !path.exists() {
        return Ok(Library::default());
    }
    serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| format!("Cannot read saved library: {e}"))
}
pub fn save(dir: &Path, library: &Library) -> Result<(), String> {
    crate::history::record(dir, library)
}

pub fn metadata(filename: &str) -> (String, String, String, String) {
    let stem = Path::new(filename)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    let (name, link) = stem.split_once('=').unwrap_or((&stem, ""));
    let re = regex::Regex::new(r"\s*\((\d{4}[-:]\d{2}[-:]\d{2})\)").unwrap();
    let date = re
        .captures(name)
        .map(|c| c[1].replace(':', "-"))
        .unwrap_or_default();
    let clean = re.replace(name, "");
    let (artist, title) = clean.split_once(" - ").unwrap_or(("", &clean));
    let parts: Vec<&str> = link.split('=').collect();
    let url = if parts.len() >= 3 && ["album", "playlist", "artist"].contains(&parts[0]) {
        format!("https://music.apple.com/ca/{}", parts.join("/"))
    } else {
        String::new()
    };
    (title.trim().to_owned(), artist.trim().to_owned(), date, url)
}
pub fn prepare_artwork(dir: &Path, path: &Path) -> Result<Album, String> {
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Select image files, not folders".into());
    }
    if meta.len() > 100 * 1024 * 1024 {
        return Err("Image exceeds 100 MB".into());
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    prepare_artwork_bytes(dir, bytes, &name)
}
fn prepare_artwork_bytes(dir: &Path, bytes: Vec<u8>, name: &str) -> Result<Album, String> {
    if bytes.len() > 100 * 1024 * 1024 {
        return Err("Image exceeds 100 MB".into());
    }
    let id = format!("{:x}", Sha256::digest(&bytes));
    let mut reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(24000);
    limits.max_image_height = Some(24000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|e| e.to_string())?;
    let resized = if decoded.width() > 1200 || decoded.height() > 1200 {
        decoded.resize(1200, 1200, image::imageops::FilterType::Lanczos3)
    } else {
        decoded
    };
    fs::create_dir_all(dir.join("covers")).map_err(|e| e.to_string())?;
    fs::create_dir_all(dir.join("originals")).map_err(|e| e.to_string())?;
    let cover = format!("{id}.jpg");
    let original = format!(
        "{id}.{}",
        Path::new(name)
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
    );
    let mut out = std::io::BufWriter::new(
        fs::File::create(dir.join("covers").join(&cover)).map_err(|e| e.to_string())?,
    );
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
        .encode_image(&resized.to_rgb8())
        .map_err(|e| e.to_string())?;
    use std::io::Write;
    out.flush().map_err(|e| e.to_string())?;
    fs::write(dir.join("originals").join(&original), bytes).map_err(|e| e.to_string())?;
    let (title, artist, date, url) = metadata(name);
    Ok(Album {
        id,
        title,
        artist,
        date,
        url,
        playlist: String::new(),
        cover,
        original,
        enabled: true,
        source: String::new(),
    })
}
pub fn import(
    dir: &Path,
    library: &mut Library,
    paths: Vec<PathBuf>,
) -> Result<ImportResult, String> {
    let mut result = ImportResult {
        added: 0,
        duplicates: 0,
        errors: vec![],
    };
    let mut updated = library.clone();
    let mut files = paths;
    files.sort();
    for path in files {
        let attempt = (|| -> Result<bool, String> {
            if !path.is_file() {
                return Err("Select image files, not folders".into());
            }
            if fs::metadata(&path).map_err(|e| e.to_string())?.len() > 100 * 1024 * 1024 {
                return Err("Image exceeds 100 MB".into());
            }
            let digest = format!(
                "{:x}.jpg",
                Sha256::digest(fs::read(&path).map_err(|e| e.to_string())?)
            );
            if updated.albums.iter().any(|a| a.cover == digest) {
                return Ok(false);
            }
            updated.albums.push(prepare_artwork(dir, &path)?);
            Ok(true)
        })();
        match attempt {
            Ok(true) => result.added += 1,
            Ok(false) => result.duplicates += 1,
            Err(e) => result.errors.push(format!(
                "{}: {e}",
                path.file_name().unwrap_or_default().to_string_lossy()
            )),
        }
    }
    save(dir, &updated)?;
    *library = updated;
    Ok(result)
}
pub fn replace_artwork(
    dir: &Path,
    library: &mut Library,
    id: &str,
    path: &Path,
) -> Result<Album, String> {
    let artwork = prepare_artwork(dir, path)?;
    use_artwork(dir, library, id, artwork)
}
/// Replaces an album's artwork with a cover downloaded from Apple Music or Deezer.
pub fn replace_artwork_download(
    dir: &Path,
    library: &mut Library,
    id: &str,
    bytes: Vec<u8>,
    source: &str,
) -> Result<Album, String> {
    if !crate::lookup::trusted_image(source) {
        return Err("Artwork must come from Apple Music or Deezer".into());
    }
    let mut artwork = prepare_artwork_bytes(dir, bytes, "artwork.jpg")?;
    artwork.source = source.to_owned();
    use_artwork(dir, library, id, artwork)
}
/// Adds an album found by name, with its downloaded cover, title, artist and release date.
/// Returns the album and whether it was new; the same cover already in the library is reused.
pub fn add_found(
    dir: &Path,
    library: &mut Library,
    found: &crate::lookup::Found,
    bytes: Vec<u8>,
) -> Result<(Album, bool), String> {
    let id = format!("{:x}", Sha256::digest(&bytes));
    if let Some(existing) = library.albums.iter().find(|a| a.id == id || (!a.source.is_empty() && a.source == found.full)) {
        return Ok((existing.clone(), false));
    }
    let mut album = prepare_artwork_bytes(dir, bytes, "artwork.jpg")?;
    album.title = found.title.trim().to_owned();
    album.artist = found.artist.trim().to_owned();
    album.date = found.date.clone();
    album.source = found.full.clone();
    if album.title.is_empty() {
        return Err("This album has no title".into());
    }
    let mut updated = library.clone();
    updated.albums.push(album.clone());
    save(dir, &updated)?;
    *library = updated;
    Ok((album, true))
}
fn use_artwork(
    dir: &Path,
    library: &mut Library,
    id: &str,
    artwork: Album,
) -> Result<Album, String> {
    let index = library
        .albums
        .iter()
        .position(|a| a.id == id)
        .ok_or("Album not found")?;
    let mut updated = library.clone();
    updated.albums[index].cover = artwork.cover;
    updated.albums[index].original = artwork.original;
    updated.albums[index].source = artwork.source;
    save(dir, &updated)?;
    *library = updated;
    Ok(library.albums[index].clone())
}
pub fn validate_settings(s: &Settings) -> Result<(), String> {
    if s.target_space
        .is_some_and(|number| !(1..=3).contains(&number) || s.all_spaces)
    {
        return Err("Choose All Spaces, This Space, or Space 1–3".into());
    }
    for l in [&s.layout, &s.wide_layout] {
        if !(3..=30).contains(&l.columns)
            || ![l.gap, l.top, l.radius, l.shadow]
                .iter()
                .all(|v| v.is_finite() && *v >= 0.)
            || l.gap > 40.
            || l.row_gap
                .is_some_and(|gap| !gap.is_finite() || !(0.0..=32768.0).contains(&gap))
            || l.top > 200.
            || l.radius > 40.
            || l.shadow > 1.
        {
            return Err("Layout values are outside their supported range".into());
        }
    }
    if !s.hover_scale.is_finite()
        || !(1.0..=3.0).contains(&s.hover_scale)
        || !s.hover_speed.is_finite()
        || !(0.25..=3.0).contains(&s.hover_speed)
    {
        return Err("Invalid appearance values".into());
    }
    if !["artist", "title", "date", "oldest", "shuffle"].contains(&s.sort.as_str())
        || !["dark", "light", "system"].contains(&s.theme.as_str())
    {
        return Err("Invalid setting".into());
    }
    Ok(())
}
const THUMBNAIL_SIZE: u32 = 128;
fn valid_cover(cover: &str) -> bool {
    !cover.is_empty() && !cover.starts_with('.') && !cover.contains(['/', '\\'])
}
/// A small square JPEG of a stored cover, center-cropped like `object-fit: cover`.
/// Full covers are up to 1200 px; decoding them in the webview stalls animated previews.
fn render_thumbnail(dir: &Path, cover: &str, size: u32) -> Result<Vec<u8>, String> {
    let decoded = image::open(dir.join("covers").join(cover)).map_err(|e| e.to_string())?;
    let side = decoded.width().min(decoded.height());
    let size = size.min(side.max(1));
    let square = decoded.crop_imm(
        (decoded.width() - side) / 2,
        (decoded.height() - side) / 2,
        side,
        side,
    );
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90)
        .encode_image(&square.thumbnail_exact(size, size).to_rgb8())
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}
/// The cached thumbnail of a cover, made on first use. Cover names are content hashes,
/// so a cached copy never goes stale.
pub fn cover_thumbnail(dir: &Path, cover: &str) -> Result<Vec<u8>, String> {
    if !valid_cover(cover) {
        return Err("Invalid cover".into());
    }
    let folder = dir.join("thumbnails");
    if let Ok(bytes) = fs::read(folder.join(cover)) {
        return Ok(bytes);
    }
    let bytes = render_thumbnail(dir, cover, THUMBNAIL_SIZE)?;
    // Write beside the final name, then rename, so a reader never sees a partial file.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let partial = folder.join(format!(
        ".{cover}.{}.{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    if fs::create_dir_all(&folder).is_ok() && fs::write(&partial, &bytes).is_ok() {
        if fs::rename(&partial, folder.join(cover)).is_err() {
            let _ = fs::remove_file(&partial);
        }
    }
    Ok(bytes)
}
/// Caches thumbnails for covers that lack one, on a few threads.
pub fn warm_thumbnails(dir: &Path, covers: &[String]) {
    let missing: Vec<&String> = covers
        .iter()
        .filter(|cover| valid_cover(cover) && !dir.join("thumbnails").join(cover).is_file())
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = std::thread::available_parallelism()
        .map_or(2, |n| n.get() / 2)
        .clamp(1, 4)
        .min(missing.len());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let Some(cover) =
                    missing.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                else {
                    break;
                };
                let _ = cover_thumbnail(dir, cover);
            });
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cover_thumbnail_crops_square_and_rejects_paths() {
        let dir = std::env::temp_dir().join(format!("plinth-thumb-{}", std::process::id()));
        fs::create_dir_all(dir.join("covers")).unwrap();
        image::RgbImage::from_pixel(300, 200, image::Rgb([200, 40, 90]))
            .save(dir.join("covers").join("wide.jpg"))
            .unwrap();
        let fresh = cover_thumbnail(&dir, "wide.jpg").unwrap();
        let thumb = image::load_from_memory(&fresh).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (128, 128));
        assert_eq!(
            fs::read(dir.join("thumbnails").join("wide.jpg")).unwrap(),
            fresh
        );
        fs::write(dir.join("thumbnails").join("wide.jpg"), b"cached").unwrap();
        assert_eq!(cover_thumbnail(&dir, "wide.jpg").unwrap(), b"cached");
        image::RgbImage::from_pixel(64, 90, image::Rgb([20, 40, 90]))
            .save(dir.join("covers").join("tall.jpg"))
            .unwrap();
        warm_thumbnails(
            &dir,
            &["tall.jpg".into(), "missing.jpg".into(), "../x".into()],
        );
        let warmed = image::open(dir.join("thumbnails").join("tall.jpg")).unwrap();
        assert_eq!((warmed.width(), warmed.height()), (64, 64));
        assert_eq!(fs::read_dir(dir.join("thumbnails")).unwrap().count(), 2);
        for name in ["", "../library.json", "covers/wide.jpg", ".hidden"] {
            assert!(cover_thumbnail(&dir, name).is_err());
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn obsolete_open_mode_is_ignored() {
        for mode in ["library", "link"] {
            let settings: Settings =
                serde_json::from_value(serde_json::json!({"openMode": mode})).unwrap();
            assert!(serde_json::to_value(settings)
                .unwrap()
                .get("openMode")
                .is_none());
        }
    }
    #[test]
    fn rounded_hover_defaults_and_round_trips() {
        let mut settings: Settings = serde_json::from_str(r#"{"layout":{"radius":20}}"#).unwrap();
        assert!(!settings.layout.rounded_on_hover);
        assert!(!settings.wide_layout.rounded_on_hover);
        settings.layout.rounded_on_hover = true;
        let restored: Settings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert!(restored.layout.rounded_on_hover);
        assert!(!restored.wide_layout.rounded_on_hover);
    }
    #[test]
    fn hover_speed_defaults_and_validates() {
        let mut settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.hover_speed, 1.);
        assert!(settings.hover_in_background);
        assert!(settings.push_neighbors);
        settings.hover_in_background = false;
        settings.push_neighbors = false;
        let reloaded: Settings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert!(!reloaded.hover_in_background);
        assert!(!reloaded.push_neighbors);
        for speed in [0.25, 1., 3.] {
            settings.hover_speed = speed;
            assert!(validate_settings(&settings).is_ok());
        }
        for speed in [0., 3.25, f64::NAN] {
            settings.hover_speed = speed;
            assert!(validate_settings(&settings).is_err());
        }
    }
    #[test]
    fn automatic_spacing_is_default_and_old_opacity_settings_are_ignored() {
        assert_eq!(Settings::default().layout.row_gap, None);
        let legacy: Settings = serde_json::from_value(serde_json::json!({
            "layout": {"rowGap": 27}, "opacity": 0.2, "dimOthers": true
        }))
        .unwrap();
        assert_eq!(legacy.layout.row_gap, Some(27.));
        assert!(validate_settings(&legacy).is_ok());
        let saved = serde_json::to_value(legacy).unwrap();
        assert!(saved.get("opacity").is_none());
        assert!(saved.get("dimOthers").is_none());
        assert!(serde_json::to_value(Settings::default()).unwrap()["layout"]["rowGap"].is_null());
    }
    #[test]
    fn spaces_setting_defaults_for_existing_libraries_and_round_trips() {
        let mut library: Library =
            serde_json::from_str(r#"{"settings":{"desktopEnabled":true}}"#).unwrap();
        assert!(library.settings.all_spaces);
        library.settings.all_spaces = false;
        let saved = serde_json::to_string(&library).unwrap();
        let restored: Library = serde_json::from_str(&saved).unwrap();
        assert!(!restored.settings.all_spaces);
    }
    #[test]
    fn numbered_spaces_validate_migrate_and_round_trip_through_history() {
        let legacy: Settings = serde_json::from_str(r#"{"allSpaces":false}"#).unwrap();
        assert!(!legacy.all_spaces);
        assert_eq!(legacy.target_space, None);
        let dir =
            std::env::temp_dir().join(format!("plinth-numbered-spaces-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut library = Library::default();
        library.settings.all_spaces = false;
        for number in 1..=3 {
            library.settings.target_space = Some(number);
            assert!(validate_settings(&library.settings).is_ok());
            save(&dir, &library).unwrap();
            assert_eq!(load(&dir).unwrap().settings.target_space, Some(number));
        }
        assert_eq!(
            crate::history::navigate(&dir, "undo", None)
                .unwrap()
                .0
                .settings
                .target_space,
            Some(2)
        );
        assert_eq!(
            crate::history::navigate(&dir, "redo", None)
                .unwrap()
                .0
                .settings
                .target_space,
            Some(3)
        );
        library.settings.all_spaces = true;
        assert!(validate_settings(&library.settings).is_err());
        library.settings.all_spaces = false;
        library.settings.target_space = Some(4);
        assert!(validate_settings(&library.settings).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn imports_legacy_metadata() {
        let (t, a, d, u) = metadata("Artist - Title - EP (2025:04:03) =album=title=123.png");
        assert_eq!(
            (t.as_str(), a.as_str(), d.as_str()),
            ("Title - EP", "Artist", "2025-04-03")
        );
        assert_eq!(u, "https://music.apple.com/ca/album/title/123");
    }
    #[test]
    fn legacy_names_with_suffix_or_no_link_spacing() {
        let (title, _, date, _) =
            metadata("Artist - Record (2021:12:21) - EP =album=record=123.png");
        assert_eq!(title, "Record - EP");
        assert_eq!(date, "2021-12-21");
        let (title, _, date, url) = metadata("Artist - Record (2021:12:21)=album=record=123.png");
        assert_eq!(title, "Record");
        assert_eq!(date, "2021-12-21");
        assert_eq!(url, "https://music.apple.com/ca/album/record/123");
    }
    #[test]
    fn albums_saved_without_a_playlist_load_with_none() {
        let album: Album = serde_json::from_str(
            r#"{"id":"a","title":"T","artist":"A","date":"","url":"","cover":"c","original":"o","enabled":true}"#,
        )
        .unwrap();
        assert_eq!(album.playlist, "");
    }
    #[test]
    fn plain_filename_works() {
        assert_eq!(metadata("A cover.webp").0, "A cover");
    }
    #[test]
    fn replacement_preserves_metadata_and_originals() {
        let dir = std::env::temp_dir().join(format!("plinth-replace-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let first = dir.join("Artist - Title.png");
        let second = dir.join("Replacement.png");
        image::RgbImage::new(20, 20).save(&first).unwrap();
        image::RgbImage::new(25, 25).save(&second).unwrap();
        let mut lib = Library::default();
        import(&dir, &mut lib, vec![first]).unwrap();
        let old = lib.albums[0].clone();
        let album = replace_artwork(&dir, &mut lib, &old.id, &second).unwrap();
        assert_eq!(album.id, old.id);
        assert_eq!(album.title, old.title);
        assert_ne!(album.original, old.original);
        assert!(dir.join("originals").join(old.original).exists());
        assert_eq!(load(&dir).unwrap().albums.len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn downloaded_artwork_records_its_source_until_a_local_file_replaces_it() {
        let dir = std::env::temp_dir().join(format!("plinth-download-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let first = dir.join("Artist - Title.png");
        image::RgbImage::new(20, 20).save(&first).unwrap();
        let mut lib = Library::default();
        import(&dir, &mut lib, vec![first.clone()]).unwrap();
        let id = lib.albums[0].id.clone();
        let mut jpeg = Vec::new();
        image::RgbImage::new(30, 30)
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        let source = "https://is1-ssl.mzstatic.com/image/thumb/a.png/10000x10000bb.jpg";
        for rejected in [
            "http://is1-ssl.mzstatic.com/a.jpg",
            "https://mzstatic.com.example/a.jpg",
        ] {
            assert!(replace_artwork_download(&dir, &mut lib, &id, jpeg.clone(), rejected).is_err());
        }
        assert!(
            replace_artwork_download(&dir, &mut lib, &id, b"not an image".to_vec(), source)
                .is_err()
        );
        let album = replace_artwork_download(&dir, &mut lib, &id, jpeg, source).unwrap();
        assert_eq!(
            (album.title.as_str(), album.source.as_str()),
            ("Title", source)
        );
        assert!(
            album.original.ends_with(".jpg")
                && dir.join("originals").join(&album.original).exists()
        );
        assert_eq!(load(&dir).unwrap().albums[0].source, source);
        let local = replace_artwork(&dir, &mut lib, &id, &first).unwrap();
        assert!(local.source.is_empty());
        assert!(!serde_json::to_string(&local).unwrap().contains("source"));
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn legacy_bottom_spacing_is_ignored_on_load_and_removed_on_save() {
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "layout": {"columns": 9, "bottom": 1800},
            "wideLayout": {"columns": 20, "bottom": 2000}
        }))
        .unwrap();
        assert_eq!(settings.layout.columns, 9);
        assert_eq!(settings.wide_layout.columns, 20);
        assert!(validate_settings(&settings).is_ok());
        let saved = serde_json::to_value(&settings).unwrap();
        assert!(saved["layout"].get("bottom").is_none());
        assert!(saved["wideLayout"].get("bottom").is_none());
    }
    #[test]
    fn invalid_settings_rejected() {
        let mut s = Settings::default();
        s.layout.columns = 0;
        assert!(validate_settings(&s).is_err());
    }
    #[test]
    fn import_preserves_original_deduplicates_and_survives_reload() {
        let dir = std::env::temp_dir().join(format!("plinth-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("Artist - Record (2024-01-01).png");
        image::RgbImage::new(20, 20).save(&src).unwrap();
        let bytes = fs::read(&src).unwrap();
        let mut lib = Library::default();
        let r = import(&dir, &mut lib, vec![src.clone(), src.clone()]).unwrap();
        assert_eq!((r.added, r.duplicates), (1, 1));
        assert_eq!(
            fs::read(dir.join("originals").join(&lib.albums[0].original)).unwrap(),
            bytes
        );
        assert_eq!(load(&dir).unwrap().albums[0].title, "Record");
        assert!(src.exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
