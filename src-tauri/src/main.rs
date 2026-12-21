#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod branding;
mod desktop;
mod displays;
mod history;
mod library;
mod lookup;
mod music;
mod permissions;
mod spaces;
mod window_placement;
use library::{Album, Library, Settings};
use std::{path::PathBuf, process::Command, sync::Mutex};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder,
};
struct DesktopMenu(MenuItem<tauri::Wry>);
fn desktop_action(enabled: bool) -> &'static str {
    if enabled {
        "Hide desktop"
    } else {
        "Show desktop"
    }
}
struct Store {
    dir: PathBuf,
    library: Mutex<Library>,
}
fn editor(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err("Open the library window to make changes".into())
    }
}
fn broadcast(app: &tauri::AppHandle, library: &Library) {
    let handle = app.clone();
    let enabled = library.settings.desktop_enabled;
    let _ = app.run_on_main_thread(move || {
        if let Some(menu) = handle.try_state::<DesktopMenu>() {
            let _ = menu.0.set_text(desktop_action(enabled));
        }
    });
    let _ = app.emit("library-changed", library);
    if let Some(store) = app.try_state::<Store>() {
        warm_thumbnails(store.dir.clone(), library);
    }
}
// Cache thumbnails for new covers in the background, one pass at a time, so Stats opens
// with its artwork ready.
fn warm_thumbnails(dir: PathBuf, library: &Library) {
    static WARMING: Mutex<()> = Mutex::new(());
    let covers: Vec<String> = library
        .albums
        .iter()
        .map(|album| album.cover.clone())
        .collect();
    std::thread::spawn(move || {
        let _pass = WARMING.lock();
        library::warm_thumbnails(&dir, &covers);
    });
}
fn update_finder_icon() -> bool {
    std::env::var_os("PLINTH_DEV_DAEMON").is_none()
}
#[tauri::command]
fn get_displays(
    window: tauri::WebviewWindow,
    store: State<Store>,
) -> Result<Vec<displays::DisplayInfo>, String> {
    displays::detect(&window, &store.dir)
}
#[tauri::command]
fn get_spaces(window: tauri::WebviewWindow) -> Result<spaces::Availability, String> {
    editor(&window)?;
    Ok(spaces::availability())
}
#[tauri::command]
fn get_library(store: State<Store>) -> Result<serde_json::Value, String> {
    Ok(
        serde_json::json!({"library":store.library.lock().map_err(|e|e.to_string())?.clone(),"dataDir":store.dir.to_string_lossy()}),
    )
}
#[tauri::command]
fn save_settings(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    store: State<Store>,
    settings: Settings,
) -> Result<(), String> {
    editor(&window)?;
    library::validate_settings(&settings)?;
    let mut lib = store.library.lock().map_err(|e| e.to_string())?;
    let before = lib.settings.clone();
    if settings.target_space != before.target_space
        || (settings.desktop_enabled && !before.desktop_enabled)
    {
        if let Some(number) = settings.target_space {
            spaces::resolve(number)?;
        }
    }
    let mut updated = lib.clone();
    updated.settings = settings;
    library::save(&store.dir, &updated)?;
    *lib = updated;
    broadcast(&app, &lib);
    let after = lib.settings.clone();
    drop(lib);
    apply_settings_effects(&app, &before, &after)
}

fn apply_settings_effects(
    app: &tauri::AppHandle,
    before: &Settings,
    after: &Settings,
) -> Result<(), String> {
    let logo_changed = before.logo != after.logo;
    let changed = before.desktop_enabled != after.desktop_enabled
        || before.all_spaces != after.all_spaces
        || before.target_space != after.target_space;
    let logo = after.logo;
    let enabled = after.desktop_enabled;
    let all_spaces = after.all_spaces;
    let target_space = after.target_space;
    if logo_changed {
        let a = app.clone();
        app.run_on_main_thread(move || {
            if let Err(e) = branding::apply(&a, logo, update_finder_icon()) {
                let _ = a.emit("app-error", e);
            }
        })
        .map_err(|e| e.to_string())?;
    }
    if changed {
        let a = app.clone();
        app.run_on_main_thread(move || {
            if let Err(e) = desktop::rebuild(&a, enabled, all_spaces, target_space) {
                let _ = a.emit("app-error", e);
            }
        })
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}
#[tauri::command]
async fn cover_thumbnail(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    cover: String,
) -> Result<tauri::ipc::Response, String> {
    editor(&window)?;
    let dir = app.state::<Store>().dir.clone();
    tauri::async_runtime::spawn_blocking(move || library::cover_thumbnail(&dir, &cover))
        .await
        .map_err(|e| e.to_string())?
        .map(tauri::ipc::Response::new)
}
#[tauri::command]
async fn get_history(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<history::HistoryView, String> {
    editor(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let store = app.state::<Store>();
        let _library = store.library.lock().map_err(|e| e.to_string())?;
        history::list(&store.dir)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn navigate_history(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    action: String,
    id: Option<usize>,
) -> Result<history::HistoryView, String> {
    editor(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let store = app.state::<Store>();
        let mut library = store.library.lock().map_err(|e| e.to_string())?;
        let before = library.settings.clone();
        let (restored, history) = history::navigate(&store.dir, &action, id)?;
        *library = restored;
        broadcast(&app, &library);
        let after = library.settings.clone();
        drop(library);
        apply_settings_effects(&app, &before, &after)?;
        Ok(history)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn import_images(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    paths: Vec<String>,
) -> Result<library::ImportResult, String> {
    editor(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let store = app.state::<Store>();
        let mut lib = store.library.lock().map_err(|e| e.to_string())?;
        let result = library::import(
            &store.dir,
            &mut lib,
            paths.into_iter().map(PathBuf::from).collect(),
        )?;
        broadcast(&app, &lib);
        Ok(result)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn choose_images(window: tauri::WebviewWindow, single: bool) -> Result<Vec<String>, String> {
    editor(&window)?;
    let dialog = rfd::AsyncFileDialog::new()
        .set_title("Choose artwork")
        .add_filter(
            "Artwork",
            &["png", "jpg", "jpeg", "webp", "gif", "tiff", "bmp"],
        );
    let files = if single {
        dialog.pick_file().await.into_iter().collect()
    } else {
        dialog.pick_files().await.unwrap_or_default()
    };
    Ok(files
        .into_iter()
        .map(|f| f.path().to_string_lossy().into_owned())
        .collect())
}

#[tauri::command]
fn update_album(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    store: State<Store>,
    album: Album,
) -> Result<(), String> {
    editor(&window)?;
    if album.title.trim().is_empty() {
        return Err("Give this album a title".into());
    }
    if !album.url.is_empty() {
        let u = tauri::Url::parse(&album.url).map_err(|_| "Enter a valid https URL")?;
        if u.scheme() != "https" {
            return Err("Album links must use HTTPS".into());
        }
    }
    let mut lib = store.library.lock().map_err(|e| e.to_string())?;
    let mut updated = lib.clone();
    let original = updated
        .albums
        .iter_mut()
        .find(|a| a.id == album.id)
        .ok_or("Album not found")?;
    original.title = album.title;
    original.artist = album.artist;
    original.date = album.date;
    original.url = album.url;
    original.playlist = album.playlist.trim().to_owned();
    original.enabled = album.enabled;
    library::save(&store.dir, &updated)?;
    *lib = updated;
    broadcast(&app, &lib);
    Ok(())
}
#[tauri::command]
fn remove_album(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    store: State<Store>,
    id: String,
) -> Result<(), String> {
    editor(&window)?;
    let mut lib = store.library.lock().map_err(|e| e.to_string())?;
    let mut updated = lib.clone();
    updated.albums.retain(|a| a.id != id);
    library::save(&store.dir, &updated)?;
    *lib = updated;
    broadcast(&app, &lib);
    Ok(())
}
// Pass user text as argv, never interpolate it into AppleScript or shell code.
fn run_music_script(script: &'static str, args: &[&str]) -> Result<(), String> {
    let output = music::script_command(script, args)
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}
/// osascript reports `path:range: execution error: Message (-1234)`; keep the message.
fn script_message(error: &str) -> String {
    let message = error
        .split_once("execution error: ")
        .map_or(error, |(_, message)| message);
    let message = match message.rfind(" (-") {
        Some(code) if message.ends_with(')') => &message[..code],
        _ => message,
    };
    message.trim().to_owned()
}

/// Something Plinth was asked to open in Music, kept so the access window can retry it.
#[derive(Clone)]
enum MusicRequest {
    Link(music::LibraryLink),
    Album(String),
}
#[derive(Clone)]
struct PendingAccess {
    request: MusicRequest,
    subject: String,
    permissions: &'static [permissions::Permission],
}
#[derive(Default)]
struct AccessPrompt(Mutex<Option<PendingAccess>>);
const ACCESS_WINDOW: &str = "music-access";
enum MusicFailure {
    Access,
    Message(String),
}
/// Skip a script macOS will refuse anyway, so the access window appears at once.
/// Accessibility isn't pre-checked: the script's own attempt registers Plinth in
/// that list and shows the system prompt.
fn automation_denied(needed: &[permissions::Permission]) -> bool {
    needed.iter().any(|permission| {
        *permission != permissions::Permission::Accessibility
            && permission.check(false) == permissions::Access::Denied
    })
}
fn classify(error: String) -> MusicFailure {
    if permissions::is_denial(&error) {
        MusicFailure::Access
    } else {
        MusicFailure::Message(script_message(&error))
    }
}

fn show_music_access(app: &tauri::AppHandle, pending: PendingAccess) {
    let rows = pending.permissions.len() as f64;
    *app.state::<AccessPrompt>().0.lock().unwrap() = Some(pending);
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window(ACCESS_WINDOW) {
            let _ = window.emit("music-access-changed", ());
            let _ = window.set_size(tauri::LogicalSize::new(460., 182. + 66. * rows));
            let _ = window.show();
            let _ = window.set_focus();
            return;
        }
        let built = WebviewWindowBuilder::new(
            &handle,
            ACCESS_WINDOW,
            WebviewUrl::App("index.html?access=1".into()),
        )
        .title("Music Access")
        .inner_size(460., 182. + 66. * rows)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .center()
        .focused(true)
        .build();
        match built {
            Ok(window) => {
                let _ = window.set_focus();
            }
            Err(error) => eprintln!("Could not open the Music access window: {error}"),
        }
    });
}
fn access_window(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() == ACCESS_WINDOW {
        Ok(())
    } else {
        Err("Only the Music access window can do this".into())
    }
}
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct MusicAccess {
    subject: String,
    permissions: Vec<permissions::Status>,
}
#[tauri::command]
async fn music_access(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<MusicAccess, String> {
    access_window(&window)?;
    let pending = app
        .state::<AccessPrompt>()
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .clone()
        .ok_or("Nothing is waiting on Music access")?;
    tauri::async_runtime::spawn_blocking(move || MusicAccess {
        subject: pending.subject,
        permissions: pending.permissions.iter().map(|p| p.status()).collect(),
    })
    .await
    .map_err(|e| e.to_string())
}
/// Shows the system's own consent prompt for an automation target macOS hasn't asked about.
#[tauri::command]
async fn request_music_access(
    window: tauri::WebviewWindow,
    permission: permissions::Permission,
) -> Result<(), String> {
    access_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        permission.check(true);
    })
    .await
    .map_err(|e| e.to_string())
}
#[tauri::command]
fn open_privacy_settings(
    window: tauri::WebviewWindow,
    permission: permissions::Permission,
) -> Result<(), String> {
    access_window(&window)?;
    let url = permission.settings_url();
    Command::new("open")
        .arg(url)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}
#[tauri::command]
fn retry_music_request(window: tauri::WebviewWindow, app: tauri::AppHandle) -> Result<(), String> {
    access_window(&window)?;
    let pending = app.state::<AccessPrompt>().0.lock().unwrap().take();
    let _ = window.close();
    match pending.map(|pending| pending.request) {
        Some(MusicRequest::Link(target)) => dispatch_music_link(app, target),
        Some(MusicRequest::Album(id)) => {
            tauri::async_runtime::spawn(async move {
                let _ = open_album_now(app, id).await;
            });
        }
        None => {}
    }
    Ok(())
}

fn dispatch_music_link(app: tauri::AppHandle, target: music::LibraryLink) {
    let start_worker = app
        .state::<Mutex<music::LinkQueue>>()
        .lock()
        .unwrap()
        .enqueue(target);
    if !start_worker {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let mut failure = None;
        loop {
            let target = app
                .state::<Mutex<music::LinkQueue>>()
                .lock()
                .unwrap()
                .next_target();
            let Some(target) = target else { break };
            eprintln!("Opening Music library link");
            let request = target.clone();
            let result = tauri::async_runtime::spawn_blocking(move || {
                if automation_denied(target.permissions()) {
                    return Err(MusicFailure::Access);
                }
                let (script, args) = target.script_and_args();
                run_music_script(script, &args).map_err(classify)
            })
            .await;
            match result {
                Ok(Ok(())) => eprintln!("Music library link finished"),
                Ok(Err(MusicFailure::Access)) => {
                    eprintln!("Music library link needs permission");
                    show_music_access(
                        &app,
                        PendingAccess {
                            subject: request.describe(),
                            permissions: request.permissions(),
                            request: MusicRequest::Link(request),
                        },
                    );
                }
                Ok(Err(MusicFailure::Message(error))) => {
                    eprintln!("Music library link failed: {error}");
                    failure = Some((request.describe(), error));
                }
                Err(error) => {
                    eprintln!("Music library link worker failed: {error}");
                    failure = Some((request.describe(), error.to_string()));
                }
            }
        }
        // Release the queue before displaying an error; a dismissed or hidden
        // alert must not cause subsequent clicks to be silently discarded.
        if let Some((subject, error)) = failure {
            let _ = show_alert(format!("Music couldn’t open {subject}.\n\n{error}")).await;
        }
    });
}

#[tauri::command]
async fn open_album(app: tauri::AppHandle, id: String) -> Result<(), String> {
    open_album_now(app, id).await
}
async fn open_album_now(app: tauri::AppHandle, id: String) -> Result<(), String> {
    let handle = app.clone();
    let album_id = id.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let store = handle.state::<Store>();
        let lib = store.library.lock().map_err(|e| e.to_string())?;
        let album = lib
            .albums
            .iter()
            .find(|a| a.id == album_id)
            .ok_or("Album not found")?
            .clone();
        drop(lib);
        let subject = format!("the album “{}”", album.title);
        let scripted = |script, args: &[&str]| {
            if automation_denied(&[permissions::Permission::Music]) {
                return Err(Some(subject.clone()));
            }
            run_music_script(script, args).map_err(|error| {
                if permissions::is_denial(&error) {
                    Some(subject.clone())
                } else {
                    None
                }
            })
        };
        if !album.playlist.is_empty() {
            return Ok(scripted(
                include_str!("open_playlist.applescript"),
                &[&album.playlist],
            ));
        }
        if let Some(url) = music::apple_music_link(&album.url) {
            let status = Command::new("open")
                .args(["-b", "com.apple.Music"])
                .arg(url.as_str())
                .status()
                .map_err(|e| e.to_string())?;
            return if status.success() {
                Ok(Ok(()))
            } else {
                Err("Could not open album link".into())
            };
        }
        Ok(scripted(
            include_str!("open_album.applescript"),
            &[&album.title, &album.artist],
        ))
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|result| result);
    match result {
        Ok(Ok(())) => {}
        Ok(Err(Some(subject))) => show_music_access(
            &app,
            PendingAccess {
                request: MusicRequest::Album(id),
                subject,
                permissions: &[permissions::Permission::Music],
            },
        ),
        Ok(Err(None)) | Err(_) => {
            show_alert(
                "Apple Music couldn’t open this album. Check that it is in your library, or add an album link in Plinth."
                    .into(),
            )
            .await?;
        }
    }
    Ok(())
}
#[tauri::command]
async fn replace_artwork(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    id: String,
    path: String,
) -> Result<Album, String> {
    editor(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let store = app.state::<Store>();
        let mut lib = store.library.lock().map_err(|e| e.to_string())?;
        let album = library::replace_artwork(&store.dir, &mut lib, &id, &PathBuf::from(path))?;
        broadcast(&app, &lib);
        Ok(album)
    })
    .await
    .map_err(|e| e.to_string())?
}
// The webview fetches the iTunes cover and sends its bytes as a raw body with the album and source in headers.
#[tauri::command]
async fn download_artwork(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    request: tauri::ipc::Request<'_>,
) -> Result<Album, String> {
    editor(&window)?;
    // The postMessage fallback IPC delivers a byte array as JSON instead of a raw body.
    let bytes = match request.body() {
        tauri::ipc::InvokeBody::Raw(bytes) => bytes.clone(),
        tauri::ipc::InvokeBody::Json(value) => {
            serde_json::from_value(value.clone()).map_err(|_| "Expected artwork bytes")?
        }
    };
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
            .ok_or_else(|| format!("Missing {name}"))
    };
    let (id, source, bytes) = (
        header("plinth-album")?,
        header("plinth-source")?,
        bytes.clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let store = app.state::<Store>();
        let mut lib = store.library.lock().map_err(|e| e.to_string())?;
        let album = library::replace_artwork_download(&store.dir, &mut lib, &id, bytes, &source)?;
        broadcast(&app, &lib);
        Ok(album)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn search_albums(
    window: tauri::WebviewWindow,
    query: String,
    country: String,
) -> Result<Vec<lookup::Found>, String> {
    editor(&window)?;
    tauri::async_runtime::spawn_blocking(move || lookup::search(&query, &country))
        .await
        .map_err(|e| e.to_string())?
}
#[derive(serde::Serialize)]
struct Added {
    album: Album,
    added: bool,
}
#[tauri::command]
async fn add_found_album(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    found: lookup::Found,
) -> Result<Added, String> {
    editor(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let bytes = lookup::download(&found.full)?;
        let store = app.state::<Store>();
        let mut lib = store.library.lock().map_err(|e| e.to_string())?;
        let (album, added) = library::add_found(&store.dir, &mut lib, &found, bytes)?;
        if added {
            broadcast(&app, &lib);
        }
        Ok(Added { album, added })
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn reveal_artwork(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    id: String,
) -> Result<(), String> {
    editor(&window)?;
    let source = {
        let store = app.state::<Store>();
        let lib = store.library.lock().map_err(|e| e.to_string())?;
        let album = lib
            .albums
            .iter()
            .find(|album| album.id == id)
            .ok_or("Album not found")?;
        store.dir.join("originals").join(&album.original)
    };
    tauri::async_runtime::spawn_blocking(move || {
        if !source.is_file() {
            return Err("Original artwork not found".into());
        }
        let status = Command::new("open")
            .arg("-R")
            .arg(source)
            .status()
            .map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err("Finder could not reveal the artwork".into())
        }
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn show_alert(message: String) -> Result<(), String> {
    rfd::AsyncMessageDialog::new()
        .set_title("Plinth")
        .set_description(message)
        .set_level(rfd::MessageLevel::Warning)
        .show()
        .await;
    Ok(())
}
#[tauri::command]
fn reveal_data(window: tauri::WebviewWindow, store: State<Store>) -> Result<(), String> {
    editor(&window)?;
    Command::new("open")
        .arg(&store.dir)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}
fn remember_window_size(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        if let (Ok(size), Ok(scale)) = (w.inner_size(), w.scale_factor()) {
            if size.width == 0 || size.height == 0 {
                return;
            }
            let dir = library::data_dir();
            let _ = std::fs::create_dir_all(&dir);
            let value = serde_json::json!({"width":size.width as f64/scale,"height":size.height as f64/scale});
            if std::fs::write(dir.join("window.json.tmp"), value.to_string()).is_ok() {
                let _ = std::fs::rename(dir.join("window.json.tmp"), dir.join("window.json"));
            }
        }
    }
}
fn restore_window_size(app: &tauri::AppHandle) {
    let result = (|| -> Option<()> {
        let data = std::fs::read(library::data_dir().join("window.json")).ok()?;
        let size: serde_json::Value = serde_json::from_slice(&data).ok()?;
        let w = app.get_webview_window("main")?;
        let width = size["width"].as_f64()?;
        let height = size["height"].as_f64()?;
        if !width.is_finite() || !height.is_finite() {
            return None;
        }
        let monitor = w.current_monitor().ok()??;
        let scale = monitor.scale_factor();
        let max_width = (monitor.size().width as f64 / scale).max(640.);
        let max_height = (monitor.size().height as f64 / scale - 50.).max(500.);
        if let Err(error) = window_placement::restore_size_and_center(
            &w,
            width.clamp(640., max_width),
            height.clamp(500., max_height),
        ) {
            eprintln!("Could not restore window size: {error}");
        }
        Some(())
    })();
    let _ = result;
}
static TRAY_PRESS: Mutex<Option<(f64, f64, bool)>> = Mutex::new(None);

fn command_held() -> bool {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSEvent, NSEventModifierFlags};
        NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Command)
    }
    #[cfg(not(target_os = "macos"))]
    false
}

fn show_main(app: &tauri::AppHandle) {
    let logo = app.state::<Store>().library.lock().unwrap().settings.logo;
    if let Err(e) = branding::apply(app, logo, false) {
        let _ = app.emit("app-error", e);
    }
    // Set the saved icon before exposing the app in the Dock.
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}
fn hide_main(app: &tauri::AppHandle) {
    remember_window_size(app);
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.hide();
    }
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
}
fn request_quit(app: &tauri::AppHandle) {
    show_main(app);
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.emit("request-quit", ());
    }
}
#[tauri::command]
fn hide_window(window: tauri::WebviewWindow, app: tauri::AppHandle) -> Result<(), String> {
    editor(&window)?;
    hide_main(&app);
    Ok(())
}
#[tauri::command]
fn quit_app(window: tauri::WebviewWindow, app: tauri::AppHandle) -> Result<(), String> {
    editor(&window)?;
    remember_window_size(&app);
    app.exit(0);
    Ok(())
}

fn main() {
    if std::env::var_os("PLINTH_DEV_SUPERVISOR").is_some() {
        let repository = std::env::var("PLINTH_REPO")
            .expect("PLINTH_REPO is required in development supervisor mode");
        let pnpm = std::env::var("PLINTH_PNPM")
            .expect("PLINTH_PNPM is required in development supervisor mode");
        let runner = format!("{repository}/scripts/daemon-dev-app-runner.sh");
        let status = Command::new(pnpm)
            .args(["tauri", "dev", "--runner", &runner])
            .current_dir(repository)
            .env_remove("PLINTH_DEV_SUPERVISOR")
            .status()
            .expect("failed to start the Plinth development watcher");
        std::process::exit(status.code().unwrap_or(1));
    }

    let dir = library::data_dir();
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--import") {
        let result = (|| -> Result<(), String> {
            let path = args
                .get(2)
                .ok_or("Usage: plinth --import IMAGE [--settings JSON_FILE]")?;
            let mut lib = library::load(&dir)?;
            let r = library::import(&dir, &mut lib, vec![PathBuf::from(path)])?;
            if args.get(3).map(String::as_str) == Some("--settings") {
                let s = args.get(4).ok_or("Missing settings file")?;
                lib.settings =
                    serde_json::from_slice(&std::fs::read(s).map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?;
                library::validate_settings(&lib.settings)?;
                library::save(&dir, &lib)?;
            }
            println!("{}", serde_json::to_string(&r).unwrap());
            Ok(())
        })();
        if let Err(e) = result {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    let lib = library::load(&dir).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
    let initial_link = music::link_argument(&args).and_then(Result::ok);
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(
            |app, args, _| match music::link_argument(&args) {
                Some(Ok(target)) => dispatch_music_link(app.clone(), target),
                Some(Err(_)) => {}
                None => {
                    let handle = app.clone();
                    let _ = app.run_on_main_thread(move || show_main(&handle));
                }
            },
        ))
        .manage(Mutex::new(music::LinkQueue::default()))
        .manage(AccessPrompt::default())
        .manage(Store {
            dir,
            library: Mutex::new(lib),
        })
        .invoke_handler(tauri::generate_handler![
            desktop::set_desktop_cursor,
            desktop::capture_desktop,
            desktop::reveal_desktop,
            hide_window,
            quit_app,
            replace_artwork,
            download_artwork,
            search_albums,
            add_found_album,
            reveal_artwork,
            show_alert,
            get_displays,
            get_spaces,
            get_library,
            cover_thumbnail,
            get_history,
            navigate_history,
            save_settings,
            import_images,
            choose_images,
            update_album,
            remove_album,
            open_album,
            music_access,
            request_music_access,
            open_privacy_settings,
            retry_music_request,
            reveal_data
        ])
        .setup(move |app| {
            {
                let store = app.state::<Store>();
                warm_thumbnails(store.dir.clone(), &store.library.lock().unwrap());
            }
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let open = MenuItem::with_id(app, "open", "Open Plinth", true, None::<&str>)?;
            let enabled = app
                .state::<Store>()
                .library
                .lock()
                .unwrap()
                .settings
                .desktop_enabled;
            let toggle =
                MenuItem::with_id(app, "toggle", desktop_action(enabled), true, None::<&str>)?;
            app.manage(DesktopMenu(toggle.clone()));
            let quit = MenuItem::with_id(app, "quit", "Quit Plinth", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &toggle, &quit])?;
            let logo = app.state::<Store>().library.lock().unwrap().settings.logo;
            TrayIconBuilder::with_id("plinth")
                .icon(logo.tray()?)
                .icon_as_template(false)
                .tooltip("Plinth — your records, on your desktop")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state,
                        position,
                        ..
                    } = event
                    {
                        let mut press = TRAY_PRESS.lock().unwrap();
                        match button_state {
                            MouseButtonState::Down => {
                                *press = Some((position.x, position.y, command_held()));
                            }
                            MouseButtonState::Up => {
                                // Command-drag rearranges menu bar items; only a
                                // plain click in place opens the window.
                                let dragged = press.take().is_none_or(|(x, y, command)| {
                                    command || (position.x - x).hypot(position.y - y) > 4.0
                                });
                                if !dragged {
                                    show_main(tray.app_handle());
                                }
                            }
                        }
                    }
                })
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => show_main(app),
                    "quit" => request_quit(app),
                    "toggle" => {
                        let store = app.state::<Store>();
                        if let Ok(mut lib) = store.library.lock() {
                            let mut updated = lib.clone();
                            updated.settings.desktop_enabled = !updated.settings.desktop_enabled;
                            if updated.settings.desktop_enabled {
                                if let Some(number) = updated.settings.target_space {
                                    if let Err(error) = spaces::resolve(number) {
                                        let _ = app.emit("app-error", error);
                                        return;
                                    }
                                }
                            }
                            if library::save(&store.dir, &updated).is_ok() {
                                *lib = updated;
                                broadcast(app, &lib);
                                if let Err(error) = desktop::rebuild(
                                    app,
                                    lib.settings.desktop_enabled,
                                    lib.settings.all_spaces,
                                    lib.settings.target_space,
                                ) {
                                    let _ = app.emit("app-error", error);
                                }
                            }
                        };
                    }
                    _ => {}
                })
                .build(app)?;
            let settings = app
                .state::<Store>()
                .library
                .lock()
                .unwrap()
                .settings
                .clone();
            if let Err(error) = desktop::rebuild(
                app.handle(),
                settings.desktop_enabled,
                settings.all_spaces,
                settings.target_space,
            ) {
                // A saved numbered Space may have been removed while Plinth was closed.
                // Keep the main window usable so another destination can be selected.
                eprintln!("{error}");
            }
            desktop::start_pointer_tracking(app.handle().clone());
            if let Err(e) = branding::apply(app.handle(), logo, update_finder_icon()) {
                eprintln!("{e}");
            }
            let handle = app.handle().clone();
            window_placement::after_window_creation(move || {
                restore_window_size(&handle);
                // Startup and URL launches stay behind other apps. Only an
                // explicit tray/menu/reopen action reveals the editor.
                if let Some(target) = initial_link {
                    dispatch_music_link(handle, target);
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    hide_main(window.app_handle());
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("Could not build Plinth")
        .run(|app, event| match event {
            tauri::RunEvent::ExitRequested {
                api, code: None, ..
            } => {
                api.prevent_exit();
                request_quit(app);
            }
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Opened { urls } => {
                // OS URLs never enter the import CLI or the general URL opener.
                for target in urls
                    .iter()
                    .skip(urls.len().saturating_sub(8))
                    .filter_map(|url| music::LibraryLink::parse(url.as_str()).ok())
                {
                    dispatch_music_link(app.clone(), target);
                }
            }
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => show_main(app),
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_failures_keep_only_the_message() {
        assert_eq!(
            script_message("/tmp/a.scpt:4099:4170: execution error: Music’s Show Artist in Library command is unavailable. (-2700)"),
            "Music’s Show Artist in Library command is unavailable."
        );
        assert_eq!(
            script_message("Could not start osascript"),
            "Could not start osascript"
        );
    }

    #[test]
    fn privacy_refusals_open_the_access_window_and_other_errors_do_not() {
        assert!(matches!(
            classify(
                "execution error: Not authorized to send Apple events to Music. (-1743)".into()
            ),
            MusicFailure::Access
        ));
        assert!(matches!(
            classify("execution error: Music got an error: Can’t get playlist 1. (-1728)".into()),
            MusicFailure::Message(message) if message == "Music got an error: Can’t get playlist 1."
        ));
    }
}
