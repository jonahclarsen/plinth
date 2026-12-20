//! WebKit releases a desktop's artwork while its Space is hidden and needs a moment to
//! decode it again. A flat layer over the webview shows the resting desktop meanwhile.
//! It costs only its bitmap: WindowServer composites it without waking the webview.
//! The webview keeps drawing underneath but turns transparent while covered: its shadows
//! would otherwise show through the still's and darken them.
//! The still is the window's own composited pixels whenever it is on screen, so it matches
//! exactly; WebKit's snapshot renderer scales artwork and blurs shadows a little
//! differently, so it only serves when the window is hidden.
use block2::RcBlock;
use objc2::{rc::Retained, runtime::AnyObject, MainThreadMarker};
use objc2_app_kit::{NSImage, NSWindow, NSWindowOcclusionState};
use objc2_foundation::NSError;
use objc2_quartz_core::{CALayer, CATransaction};
use objc2_web_kit::{WKSnapshotConfiguration, WKWebView};
use std::{
    cell::RefCell,
    collections::HashMap,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

// A returning desktop normally repaints well within this. If its page never confirms (it
// reloaded, or WebKit held back its frames), lift the still anyway rather than freeze.
const PATIENCE: Duration = Duration::from_secs(4);

#[derive(Default)]
struct Cover {
    shown: bool,
    announced: Option<Instant>,
    generation: u64,
}

#[derive(Debug, PartialEq)]
enum Step {
    None,
    Show,
    Announce(u64),
    Lift,
}

impl Cover {
    fn update(&mut self, visible: bool, now: Instant) -> Step {
        if !visible {
            if self.announced.take().is_some() {
                // A reveal still on its way belongs to the visit that just ended.
                self.generation += 1;
            }
            if !self.shown {
                self.shown = true;
                return Step::Show;
            }
        } else if self.shown {
            match self.announced {
                None => {
                    self.announced = Some(now);
                    return Step::Announce(self.generation);
                }
                Some(at) if now.duration_since(at) >= PATIENCE => {
                    self.lift();
                    return Step::Lift;
                }
                Some(_) => {}
            }
        }
        Step::None
    }

    fn reveal(&mut self, generation: u64, visible: bool) -> bool {
        let lift =
            visible && self.shown && self.announced.is_some() && generation == self.generation;
        if lift {
            self.lift();
        }
        lift
    }

    fn lift(&mut self) {
        self.shown = false;
        self.announced = None;
        self.generation += 1;
    }
}

struct Still {
    layer: Retained<CALayer>,
    webview: Retained<WKWebView>,
    cover: Cover,
}

impl Still {
    // WebKit still paints and runs frames at zero opacity; only the screen stops showing it.
    fn set_covered(&self, shown: bool) {
        without_animation(|| {
            self.layer.setHidden(!shown);
            self.webview.setAlphaValue(if shown { 0. } else { 1. });
        });
    }
}

thread_local! {
    // Layers belong to the main thread.
    static STILLS: RefCell<HashMap<String, Still>> = RefCell::new(HashMap::new());
}

fn ns_window(window: &WebviewWindow) -> Option<Retained<NSWindow>> {
    let pointer = window.ns_window().ok()?;
    unsafe { Retained::retain(pointer.cast::<NSWindow>()) }
}

fn is_visible(window: &NSWindow) -> bool {
    window
        .occlusionState()
        .contains(NSWindowOcclusionState::Visible)
}

// Layer changes would otherwise fade.
fn without_animation(change: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    change();
    CATransaction::commit();
}

fn store(
    window: &WebviewWindow,
    webview: &Retained<WKWebView>,
    image: &AnyObject,
) -> Result<(), String> {
    // The window may have been replaced during the capture.
    if window
        .app_handle()
        .get_webview_window(window.label())
        .is_none()
    {
        return Ok(());
    }
    let ns = ns_window(window).ok_or("The desktop window is unavailable")?;
    let content = ns
        .contentView()
        .ok_or("The desktop window has no content")?;
    content.setWantsLayer(true);
    let parent = content.layer().ok_or("The desktop window has no layer")?;
    STILLS.with_borrow_mut(|stills| {
        let still = stills.entry(window.label().to_owned()).or_insert_with(|| {
            let layer = CALayer::new();
            layer.setHidden(true);
            // Above the webview. A bare layer takes no clicks.
            layer.setZPosition(1.);
            Still {
                layer,
                webview: webview.clone(),
                cover: Cover::default(),
            }
        });
        without_animation(|| {
            if still.layer.superlayer().is_none() {
                parent.addSublayer(&still.layer);
            }
            still.layer.setFrame(parent.bounds());
            unsafe { still.layer.setContents(Some(image)) };
        });
        // Showing and lifting belong to `update` alone: stepping the cover here could take a
        // returning desktop's announcement without sending it.
    });
    Ok(())
}

/// Whether the still is exact: the window's own pixels rather than WebKit's snapshot.
pub(super) async fn capture(window: WebviewWindow) -> Result<bool, String> {
    let (sender, mut receiver) = tauri::async_runtime::channel(1);
    let target = window.clone();
    window
        .with_webview(move |webview| {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let Some(webview) = (unsafe { Retained::retain(webview.inner().cast::<WKWebView>()) })
            else {
                return;
            };
            if let Some(image) = composited(&target, &webview) {
                use foreign_types::ForeignType;
                // A CGImage is valid layer contents.
                let contents = unsafe { &*(image.as_ptr() as *const AnyObject) };
                let _ = sender.try_send(store(&target, &webview, contents).map(|()| true));
                return;
            }
            let configuration = unsafe { WKSnapshotConfiguration::new(mtm) };
            // Hidden webviews have no next screen update to wait for.
            unsafe { configuration.setAfterScreenUpdates(false) };
            let captured = webview.clone();
            let done = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
                let result = match unsafe { image.as_ref() } {
                    Some(image) => store(&target, &captured, image).map(|()| false),
                    None => Err(unsafe { error.as_ref() }
                        .map(|e| e.localizedDescription().to_string())
                        .unwrap_or_else(|| "The desktop could not be captured".into())),
                };
                let _ = sender.try_send(result);
            });
            unsafe {
                webview.takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &done)
            };
        })
        .map_err(|e| e.to_string())?;
    receiver
        .recv()
        .await
        .unwrap_or_else(|| Err("The desktop closed before it was captured".into()))
}

// What the screen shows of the window, while it is on screen showing the live webview.
fn composited(
    window: &WebviewWindow,
    webview: &WKWebView,
) -> Option<core_graphics::image::CGImage> {
    use core_graphics::{
        geometry::{CGPoint, CGRect, CGSize},
        window::{
            create_image, kCGWindowImageBestResolution, kCGWindowImageBoundsIgnoreFraming,
            kCGWindowListOptionIncludingWindow,
        },
    };
    let ns = ns_window(window)?;
    let covered = STILLS.with_borrow(|stills| {
        stills
            .get(window.label())
            .is_some_and(|still| still.cover.shown)
    });
    if covered || !is_visible(&ns) || webview.alphaValue() < 1. {
        return None;
    }
    let null = CGRect::new(
        &CGPoint::new(f64::INFINITY, f64::INFINITY),
        &CGSize::new(0., 0.),
    );
    let image = create_image(
        null,
        kCGWindowListOptionIncludingWindow,
        ns.windowNumber() as u32,
        kCGWindowImageBoundsIgnoreFraming | kCGWindowImageBestResolution,
    )?;
    // Anything but the whole window at full resolution would no longer match.
    let size = ns.frame().size;
    let scale = ns.backingScaleFactor();
    let full = image.width() == (size.width * scale).round() as usize
        && image.height() == (size.height * scale).round() as usize;
    // A refused capture comes back empty; WebKit's snapshot still works then.
    let data = image.data();
    let drawn = image.bits_per_pixel() == 32 && data.bytes().iter().any(|&byte| byte != 0);
    (full && drawn).then_some(image)
}

/// Cover hidden desktops, and ask returning ones to say when they have painted.
pub(super) fn update(app: &AppHandle) {
    let now = Instant::now();
    STILLS.with_borrow_mut(|stills| {
        stills.retain(|label, still| {
            let Some(window) = app.get_webview_window(label) else {
                // AppKit can keep a closed window around; release its bitmap.
                still.layer.removeFromSuperlayer();
                return false;
            };
            let Some(ns) = ns_window(&window) else {
                return true;
            };
            match still.cover.update(is_visible(&ns), now) {
                Step::None => {}
                Step::Show => still.set_covered(true),
                Step::Lift => still.set_covered(false),
                Step::Announce(generation) => {
                    let _ = window.emit_to(window.label(), "desktop-visible", generation);
                }
            }
            true
        });
    });
}

pub(super) fn reveal(window: &WebviewWindow, generation: u64) {
    let visible = ns_window(window).is_some_and(|ns| is_visible(&ns));
    STILLS.with_borrow_mut(|stills| {
        if let Some(still) = stills.get_mut(window.label()) {
            if still.cover.reveal(generation, visible) {
                still.set_covered(false);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{Cover, Step, PATIENCE};
    use std::time::{Duration, Instant};

    #[test]
    fn still_covers_hidden_desktops_until_the_current_visit_has_painted() {
        let now = Instant::now();
        let mut cover = Cover::default();
        assert_eq!(cover.update(true, now), Step::None);
        assert_eq!(cover.update(false, now), Step::Show);
        assert_eq!(cover.update(false, now), Step::None);
        assert!(!cover.reveal(0, true));
        assert_eq!(cover.update(true, now), Step::Announce(0));
        assert_eq!(cover.update(true, now), Step::None);
        // Leaving before the webview painted keeps the cover for the next visit.
        assert_eq!(cover.update(false, now), Step::None);
        assert_eq!(cover.update(true, now), Step::Announce(1));
        assert!(!cover.reveal(0, true));
        assert!(!cover.reveal(1, false));
        assert!(cover.reveal(1, true));
        assert_eq!(cover.update(true, now), Step::None);
        assert_eq!(cover.update(false, now), Step::Show);
        assert_eq!(cover.update(true, now), Step::Announce(2));
    }

    #[test]
    fn still_lifts_when_the_page_never_confirms() {
        let now = Instant::now();
        let mut cover = Cover::default();
        assert_eq!(cover.update(false, now), Step::Show);
        assert_eq!(cover.update(true, now), Step::Announce(0));
        let almost = now + PATIENCE - Duration::from_millis(1);
        assert_eq!(cover.update(true, almost), Step::None);
        assert_eq!(cover.update(true, now + PATIENCE), Step::Lift);
        assert_eq!(cover.update(true, now + PATIENCE), Step::None);
        // A late confirmation changes nothing.
        assert!(!cover.reveal(0, true));
        assert_eq!(cover.update(false, now), Step::Show);
        // Time spent away doesn't count toward the next visit.
        let later = now + PATIENCE * 10;
        assert_eq!(cover.update(true, later), Step::Announce(1));
        assert_eq!(cover.update(true, later), Step::None);
    }
}
