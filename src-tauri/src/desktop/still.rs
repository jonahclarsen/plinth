//! WebKit releases a desktop's artwork while its Space is hidden and needs a moment to
//! decode it again. A flat layer over the webview shows the resting desktop meanwhile.
//! It costs only its bitmap: WindowServer composites it without waking the webview.
use block2::RcBlock;
use objc2::{rc::Retained, MainThreadMarker};
use objc2_app_kit::{NSImage, NSWindow, NSWindowOcclusionState};
use objc2_foundation::NSError;
use objc2_quartz_core::{CALayer, CATransaction};
use objc2_web_kit::{WKSnapshotConfiguration, WKWebView};
use std::{cell::RefCell, collections::HashMap};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

#[derive(Default)]
struct Cover {
    shown: bool,
    announced: bool,
    generation: u64,
}

#[derive(Debug, PartialEq)]
enum Step {
    None,
    Show,
    Announce(u64),
}

impl Cover {
    fn update(&mut self, visible: bool) -> Step {
        if !visible {
            if self.announced {
                // A reveal still on its way belongs to the visit that just ended.
                self.announced = false;
                self.generation += 1;
            }
            if !self.shown {
                self.shown = true;
                return Step::Show;
            }
        } else if self.shown && !self.announced {
            self.announced = true;
            return Step::Announce(self.generation);
        }
        Step::None
    }

    fn reveal(&mut self, generation: u64, visible: bool) -> bool {
        let lift = visible && self.shown && self.announced && generation == self.generation;
        if lift {
            self.shown = false;
            self.announced = false;
            self.generation += 1;
        }
        lift
    }
}

struct Still {
    layer: Retained<CALayer>,
    cover: Cover,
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

fn store(window: &WebviewWindow, image: &NSImage) -> Result<(), String> {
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
                cover: Cover::default(),
            }
        });
        without_animation(|| {
            if still.layer.superlayer().is_none() {
                parent.addSublayer(&still.layer);
            }
            still.layer.setFrame(parent.bounds());
            unsafe { still.layer.setContents(Some(image)) };
            if still.cover.update(is_visible(&ns)) == Step::Show {
                still.layer.setHidden(false);
            }
        });
    });
    Ok(())
}

pub(super) async fn capture(window: WebviewWindow) -> Result<(), String> {
    let (sender, mut receiver) = tauri::async_runtime::channel(1);
    let target = window.clone();
    window
        .with_webview(move |webview| {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let webview = unsafe { &*webview.inner().cast::<WKWebView>() };
            let configuration = unsafe { WKSnapshotConfiguration::new(mtm) };
            // Hidden webviews have no next screen update to wait for.
            unsafe { configuration.setAfterScreenUpdates(false) };
            let done = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
                let result = match unsafe { image.as_ref() } {
                    Some(image) => store(&target, image),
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

/// Cover hidden desktops, and ask returning ones to say when they have painted.
pub(super) fn update(app: &AppHandle) {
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
            match still.cover.update(is_visible(&ns)) {
                Step::None => {}
                Step::Show => without_animation(|| still.layer.setHidden(false)),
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
                without_animation(|| still.layer.setHidden(true));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{Cover, Step};

    #[test]
    fn still_covers_hidden_desktops_until_the_current_visit_has_painted() {
        let mut cover = Cover::default();
        assert_eq!(cover.update(true), Step::None);
        assert_eq!(cover.update(false), Step::Show);
        assert_eq!(cover.update(false), Step::None);
        assert!(!cover.reveal(0, true));
        assert_eq!(cover.update(true), Step::Announce(0));
        assert_eq!(cover.update(true), Step::None);
        // Leaving before the webview painted keeps the cover for the next visit.
        assert_eq!(cover.update(false), Step::None);
        assert_eq!(cover.update(true), Step::Announce(1));
        assert!(!cover.reveal(0, true));
        assert!(!cover.reveal(1, false));
        assert!(cover.reveal(1, true));
        assert_eq!(cover.update(true), Step::None);
        assert_eq!(cover.update(false), Step::Show);
        assert_eq!(cover.update(true), Step::Announce(2));
    }
}
