// Compare what the screen shows while the desktop still covers a returning desktop with what
// it shows once the still lifts. They must match, shadows included, and the covered page
// must keep running frames so it can confirm its repaint.
#[allow(dead_code)]
#[path = "../src/desktop/still.rs"]
mod still;

#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::process::exit;
    use tauri::Manager;

    let mut context = tauri::generate_context!();
    context.config_mut().identifier = "com.plinth.desktop-still-probe".into();
    context.config_mut().app.windows.clear();
    context.config_mut().build.dev_url = None;
    let app = tauri::Builder::default()
        .setup(|app| {
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                let code = match probe(&handle) {
                    Ok(()) => 0,
                    Err(error) => {
                        eprintln!("{error}");
                        1
                    }
                };
                for window in handle.webview_windows().into_values() {
                    let _ = window.destroy();
                }
                exit(code);
            });
            Ok(())
        })
        .build(context)?;
    app.run(|_, _| {});
    Ok(())
}

#[cfg(target_os = "macos")]
fn probe(app: &tauri::AppHandle) -> Result<(), String> {
    use core_graphics::{
        geometry::{CGPoint, CGRect, CGSize},
        window::{
            create_image, kCGWindowImageBestResolution, kCGWindowImageBoundsIgnoreFraming,
            kCGWindowListOptionIncludingWindow,
        },
    };
    use objc2::{runtime::AnyObject, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSScreen, NSWindow};
    use objc2_foundation::{NSError, NSPoint, NSRect, NSSize, NSString};
    use objc2_web_kit::WKWebView;
    use std::{
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Arc,
        },
        thread::{sleep, spawn},
        time::Duration,
    };
    use tauri::{WebviewUrl, WebviewWindow, WebviewWindowBuilder};

    const SIZE: f64 = 160.;
    // The desktop's cover style (see app.css), at the default shadow, with detailed artwork
    // drawn larger than the cover so it is scaled down as album art is.
    const PAGE: &str = r#"<html style="background:transparent"><body style="margin:0;background:transparent">
        <div style="position:absolute;left:40px;top:30px;width:80px;height:80px;border-radius:5px;box-shadow:0 5px 4px rgb(0 0 0 / .4)"><img id="art" style="display:block;width:100%;height:100%;object-fit:cover;border-radius:inherit"></div>
        <div id="patch" style="position:absolute;left:4px;top:4px;width:20px;height:20px;background:#c64"></div>
        <script>
            const canvas = Object.assign(document.createElement('canvas'), { width: 600, height: 600 });
            const g = canvas.getContext('2d');
            let seed = 7;
            const random = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
            for (let y = 0; y < 600; y += 6) for (let x = 0; x < 600; x += 6) {
                g.fillStyle = `hsl(${(x + y) / 4 + random() * 40} 70% ${30 + random() * 40}%)`;
                g.fillRect(x, y, 6, 6);
            }
            g.fillStyle = '#fff';
            g.font = 'bold 120px sans-serif';
            g.fillText('Aa', 150, 340);
            art.src = canvas.toDataURL('image/jpeg', .9);
            window.frames_ = 0;
            (function count() { frames_++; requestAnimationFrame(count) })();
        </script>
    </body></html>"#;

    fn main_thread<T: Send + 'static>(
        app: &tauri::AppHandle,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        let (sender, receiver) = mpsc::channel();
        app.run_on_main_thread(move || {
            let _ = sender.send(work());
        })
        .unwrap();
        receiver.recv().unwrap()
    }
    fn ns(window: &WebviewWindow) -> &NSWindow {
        unsafe { &*window.ns_window().unwrap().cast::<NSWindow>() }
    }
    fn js(window: &WebviewWindow, code: &str) -> Option<String> {
        let (sender, receiver) = mpsc::channel();
        let code = code.to_owned();
        window
            .with_webview(move |webview| {
                let webview = unsafe { &*webview.inner().cast::<WKWebView>() };
                let done = block2::RcBlock::new(move |value: *mut AnyObject, _: *mut NSError| {
                    let text = unsafe { value.as_ref() }
                        .and_then(|v| v.downcast_ref::<NSString>())
                        .map(|s| s.to_string());
                    let _ = sender.send(text);
                });
                unsafe {
                    webview.evaluateJavaScript_completionHandler(
                        &NSString::from_str(&code),
                        Some(&done),
                    )
                };
            })
            .unwrap();
        receiver.recv_timeout(Duration::from_secs(5)).ok().flatten()
    }
    let frames = |window: &WebviewWindow| -> u64 {
        js(window, "String(window.frames_)")
            .and_then(|t| t.parse().ok())
            .unwrap_or(0)
    };

    let window = WebviewWindowBuilder::new(
        app,
        "desktop-still-probe",
        WebviewUrl::App("probe.html".into()),
    )
    .transparent(true)
    .decorations(false)
    .shadow(false)
    .visible(false)
    .focused(false)
    .focusable(false)
    .inner_size(SIZE, SIZE)
    .build()
    .map_err(|e| e.to_string())?;
    let shown = window.clone();
    let (scale, id) = main_thread(app, move || {
        let mtm = MainThreadMarker::new().unwrap();
        NSApplication::sharedApplication(mtm)
            .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let screen = NSScreen::mainScreen(mtm).unwrap().visibleFrame();
        let ns = ns(&shown);
        // A corner of the screen above other windows, so it stays unoccluded; never focused.
        // Shown the way the app shows desktop windows.
        ns.setFrame_display(
            NSRect::new(
                NSPoint::new(
                    screen.origin.x + screen.size.width - SIZE - 24.,
                    screen.origin.y + 24.,
                ),
                NSSize::new(SIZE, SIZE),
            ),
            true,
        );
        ns.setAlphaValue(0.);
        ns.orderFrontRegardless();
        ns.setLevel(
            std::env::var("STILL_PROBE_LEVEL")
                .ok()
                .and_then(|l| l.parse().ok())
                .unwrap_or(25),
        );
        ns.setAlphaValue(1.);
        ns.setIgnoresMouseEvents(true);
        ns.orderFrontRegardless();
        (ns.backingScaleFactor(), ns.windowNumber() as u32)
    });
    window
        .eval(format!(
            "document.open();document.write({});document.close()",
            serde_json::to_string(PAGE).unwrap()
        ))
        .map_err(|e| e.to_string())?;
    // A desktop-level window can take a moment to count as visible to WebKit.
    for _ in 0..50 {
        if js(
            &window,
            "document.visibilityState + document.images[0].complete",
        )
        .as_deref()
            == Some("visibletrue")
        {
            break;
        }
        sleep(Duration::from_millis(100));
    }
    sleep(Duration::from_millis(500));

    // The app steps the still from its pointer tick; do the same.
    let ticking = Arc::new(AtomicBool::new(true));
    let ticker = {
        let (app, ticking) = (app.clone(), ticking.clone());
        spawn(move || {
            while ticking.load(Ordering::Relaxed) {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || still::update(&handle));
                sleep(Duration::from_millis(16));
            }
        })
    };

    let grab = || -> Vec<[f64; 4]> {
        let null = CGRect::new(
            &CGPoint::new(f64::INFINITY, f64::INFINITY),
            &CGSize::new(0., 0.),
        );
        let image = create_image(
            null,
            kCGWindowListOptionIncludingWindow,
            id,
            kCGWindowImageBoundsIgnoreFraming | kCGWindowImageBestResolution,
        )
        .expect("window capture");
        let (w, h, row) = (image.width(), image.height(), image.bytes_per_row());
        let data = image.data();
        let bytes = data.bytes();
        let mut pixels = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let p = &bytes[y * row + x * 4..][..4];
                // BGRA, premultiplied.
                pixels.push([p[2] as f64, p[1] as f64, p[0] as f64, p[3] as f64]);
            }
        }
        pixels
    };
    let width = (SIZE * scale).round() as usize;
    let at = |pixels: &[[f64; 4]], x: f64, y: f64| {
        pixels[(y * scale) as usize * width + (x * scale) as usize]
    };
    // Just below the cover's bottom edge, in its shadow.
    let shadow_at = |pixels: &[[f64; 4]]| at(pixels, 80., 113.)[3] / 255.;
    // The largest opacity difference across the shadow below the cover, from 0 to 1.
    let shadow_difference = |a: &[[f64; 4]], b: &[[f64; 4]]| {
        let mut largest: f64 = 0.;
        for y in 110..122 {
            for x in 45..115 {
                largest = largest
                    .max((at(a, x as f64, y as f64)[3] - at(b, x as f64, y as f64)[3]).abs());
            }
        }
        largest / 255.
    };
    let color_difference =
        |a: [f64; 4], b: [f64; 4]| (0..4).map(|i| (a[i] - b[i]).abs()).fold(0., f64::max);
    let patch = |pixels: &[[f64; 4]]| at(pixels, 14., 14.);

    let live = grab();
    let drawn = live.iter().filter(|p| p[3] > 0.).count();
    println!(
        "page {:?}, {drawn} pixels drawn",
        js(&window, "document.visibilityState")
    );
    if drawn == 0 {
        let shown = window.clone();
        let state = main_thread(app, move || {
            let ns = ns(&shown);
            format!(
                "visible {}, occlusion {:?}, on the active Space {}",
                ns.isVisible(),
                ns.occlusionState(),
                ns.isOnActiveSpace()
            )
        });
        return Err(format!(
            "The probe page never drew; is the screen locked? ({state})"
        ));
    }

    tauri::async_runtime::block_on(still::capture(window.clone()))
        .map_err(|e| format!("still capture: {e}"))?;
    // A change after the capture shows whether the screen shows the still or the page.
    window
        .eval("patch.style.background = '#36c'")
        .map_err(|e| e.to_string())?;

    // Leave and return, as a Space switch does; nothing confirms the repaint, so the
    // still stays until its patience runs out.
    let hidden = window.clone();
    main_thread(app, move || ns(&hidden).orderOut(None));
    sleep(Duration::from_millis(500));
    let returned = window.clone();
    main_thread(app, move || ns(&returned).orderFrontRegardless());
    sleep(Duration::from_millis(1000));
    let before = frames(&window);
    sleep(Duration::from_millis(500));
    let ran = frames(&window).saturating_sub(before);
    let covered = grab();
    sleep(Duration::from_millis(3500));
    let lifted = grab();
    ticking.store(false, Ordering::Relaxed);
    let _ = ticker.join();

    let shadow = shadow_difference(&covered, &lifted);
    println!(
        "shadow opacity below the cover: covered {:.3}, live {:.3}; largest difference {shadow:.3}",
        shadow_at(&covered),
        shadow_at(&lifted)
    );
    println!("frames run in 0.5 s while covered: {ran}");
    if color_difference(patch(&covered), patch(&live)) > 2.
        || color_difference(patch(&lifted), patch(&live)) < 30.
    {
        return Err("The still didn't cover the returning page".into());
    }
    // Everything but the patch, which changed on purpose.
    let mut largest: f64 = 0.;
    for (i, (a, b)) in covered.iter().zip(&lifted).enumerate() {
        let (x, y) = ((i % width) as f64 / scale, (i / width) as f64 / scale);
        if x < 28. && y < 28. {
            continue;
        }
        largest = largest.max(color_difference(*a, *b));
    }
    println!("largest channel difference, covered vs live: {largest}");
    if largest > 2. {
        return Err("The still isn't pixel-identical to the live desktop".into());
    }
    if shadow > 0.05 {
        return Err("The still's shadows don't match the live desktop".into());
    }
    if ran < 10 {
        return Err("The covered page stopped running frames".into());
    }
    println!("The still matches the live desktop.");
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {}
