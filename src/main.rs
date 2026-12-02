//! charlotte: one quick-access window for macOS.
//!
//! A background app (no Dock icon, no menu bar). The main hotkey (⌘⇧Space by
//! default) opens a search panel over whatever app you are in; ↩ runs the
//! chosen result. Each mode (Translate ⌥Space, Grammar ⌥⇧Space by default)
//! has its own hotkey that opens the panel straight into that mode with the
//! selected text. Hotkeys, modes and models are in
//! `~/Library/Application Support/charlotte/config.toml`.

// GPUI comes through GPUI Kit; alias it so `use gpui::…` and the paths GPUI's
// macros emit resolve through the Kit.
extern crate gpui_kit as gpui;

mod answers;
mod apps;
mod calc;
mod clipboard;
mod command;
mod config;
mod currency;
mod dictionary;
mod diff;
mod files;
mod history;
mod history_window;
mod hotkeys;
mod icons;
mod live;
mod llm;
mod log;
mod login;
mod matcher;
mod panel;
mod provider_check;
mod providers;
mod selection;
mod settings_panes;
mod settings_window;
mod source;
mod system;
mod usage;

use futures::StreamExt as _;
use gpui::*;
use hotkeys::Press;
use panel::{Intent, Opened};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Clipboard history (src/clipboard.rs).
pub struct ClipboardStore(pub Arc<clipboard::Store>);
impl Global for ClipboardStore {}

/// The pasteboard change count the watcher has already handled.
static CLIPBOARD_SEEN: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(-1);

/// Mark the pasteboard's current state as handled (after charlotte wrote it).
pub fn clipboard_seen(count: isize) {
    CLIPBOARD_SEEN.store(count, std::sync::atomic::Ordering::SeqCst);
}

/// Twice a second: if the pasteboard changed, keep what was copied.
fn watch_clipboard(cx: &mut App) {
    clipboard_seen(clipboard::change_count());
    cx.spawn(async move |cx| loop {
        cx.background_executor().timer(Duration::from_millis(500)).await;
        let _ = cx.update(check_clipboard);
    })
    .detach();
}

/// New entry limits apply once they have stayed the same for 3 seconds: the
/// Settings number field writes every keystroke, and typing 2000 passes
/// through 10, which would prune the history for good.
fn apply_clipboard_limits(config: &config::Config, store: &clipboard::Store) {
    use std::sync::Mutex;
    static PENDING: Mutex<Option<((usize, u64), Instant)>> = Mutex::new(None);
    let wanted = (config.clipboard_max, config.clipboard_days);
    let Ok(mut pending) = PENDING.lock() else { return };
    match *pending {
        Some((value, since)) if value == wanted => {
            if since.elapsed() >= Duration::from_secs(3) {
                store.set_limits(wanted.0, wanted.1);
            }
        }
        _ => *pending = Some((wanted, Instant::now())),
    }
}

fn check_clipboard(cx: &mut App) {
    use std::sync::atomic::Ordering::SeqCst;
    let config = live::current(cx);
    if let Some(store) = cx.try_global::<ClipboardStore>().map(|s| s.0.clone()) {
        apply_clipboard_limits(&config, &store);
    }
    let count = clipboard::change_count();
    if CLIPBOARD_SEEN.swap(count, SeqCst) == count || clipboard::is_quiet() {
        return;
    }
    if !config.clipboard_history {
        return;
    }
    let Some(store) = cx.try_global::<ClipboardStore>().map(|s| s.0.clone()) else { return };
    let app = frontmost_app().map(|(name, _)| name);
    match clipboard::read_pasteboard(&config.clipboard_ignore_apps) {
        clipboard::Copied::Text(text) => store.add_text(&text, app),
        clipboard::Copied::Files(paths) => store.add_files(&paths, app),
        clipboard::Copied::Image => {
            // A helper process reads and stores it, so a large image never
            // enters (and never stays in) this process's memory.
            cx.background_spawn(async move {
                if let Some(saved) = clipboard::save_image(count, store.dir()) {
                    store.add_stored_image(saved, app);
                }
            })
            .detach();
        }
        clipboard::Copied::Skip(reason) => log!("clipboard: not kept ({reason})"),
    }
}

/// The app index, shared by the search sources (rebuilt when modes change).
struct AppsStore(Arc<apps::Apps>);
impl Global for AppsStore {}

struct PanesStore(Arc<settings_panes::Panes>);
impl Global for PanesStore {}

/// Build the search sources from the current config: apps, charlotte's
/// commands (its modes), saved results.
pub fn rebuild_sources(cx: &mut App) {
    let config = live::current(cx);
    let apps: Arc<dyn source::Source> = cx.global::<AppsStore>().0.clone();
    let panes: Arc<dyn source::Source> = cx.global::<PanesStore>().0.clone();
    let saved = history::Saved::new(cx.global::<command::HistoryStore>().0.shared(), &config);
    let sources: Vec<Arc<dyn source::Source>> = vec![
        Arc::new(answers::Answers::new(&config)),
        apps,
        panes,
        Arc::new(source::Commands::new(&config)),
        Arc::new(system::Commands),
        Arc::new(system::QuitApps),
        Arc::new(saved),
        Arc::new(providers::Commands),
    ];
    cx.set_global(panel::Sources(Arc::new(sources)));
}

fn main() {
    // The clipboard image helper (src/clipboard.rs): no app, no window.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--clip-image") {
        std::process::exit(clipboard::save_image_child(&args[2..]));
    }
    if args.get(1).map(String::as_str) == Some("--check-provider") {
        std::process::exit(provider_check::main(&args[2..]));
    }
    log::init();
    log!("charlotte starting (pid {})", std::process::id());
    // Korean wraps at spaces, not between syllables (vendor/gpui-pre). Must
    // be set before any text is laid out: wrapped lines are cached.
    LineWrapper::set_keep_all(true);
    let (config, config_ok) = config::Config::load();
    let config = Arc::new(config);

    // The whole Lucide set (the default bundle holds only gpui-component's own
    // icons), so commands and a mode's `icon` can use any of them.
    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    app.run(move |cx: &mut App| {
        gpui_kit::init(cx);
        set_accessory();
        panel::bind_keys(cx);
        command::bind_keys(cx);
        settings_window::bind_keys(cx);
        history_window::bind_keys(cx);
        live::install((*config).clone(), config_ok, cx);
        live::apply_theme(cx);
        cx.set_global(command::HistoryStore(history::History::load()));
        cx.set_global(ClipboardStore(Arc::new(clipboard::Store::open(config.clipboard_max, config.clipboard_days))));
        watch_clipboard(cx);
        cx.set_global(panel::UsageStore(usage::Usage::load()));

        let t = Instant::now();
        let apps = apps::Apps::scan();
        log!("indexed {} apps in {} ms", apps.all().len(), t.elapsed().as_millis());
        icons::prefetch(apps.all().iter().map(|a| a.path.clone()).collect());
        cx.set_global(AppsStore(Arc::new(apps)));
        let t = Instant::now();
        let panes = settings_panes::Panes::scan();
        log!("indexed {} settings pages in {} ms", panes.len(), t.elapsed().as_millis());
        cx.set_global(PanesStore(Arc::new(panes)));
        rebuild_sources(cx);
        watch_apps(cx);
        let trusted = selection::is_trusted();
        log!("accessibility trusted: {trusted}");
        // Running as Charlotte.app without the permission: ask macOS to show its
        // prompt (a bare cargo binary is attributed to its terminal instead).
        if !trusted && is_bundled() {
            selection::request_access();
        }
        let mut models: Vec<String> =
            config.modes.iter().map(|m| m.model.clone()).filter(|m| m != "test-echo").collect();
        models.sort();
        llm::prefetch_keys(models);

        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Press>();
        hotkeys::install(tx.clone(), cx);
        hotkeys::apply(hotkeys::wanted(&config), cx);
        // A key that was taken (Spotlight's ⌘Space) works once it is freed.
        cx.spawn(async move |cx| loop {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let _ = cx.update(|cx| {
                if hotkeys::retry(cx) {
                    cx.refresh_windows();
                }
            });
        })
        .detach();
        cx.spawn(async move |cx| {
            while let Some(press) = rx.next().await {
                let open = cx.update(|cx| panel::is_open(cx));
                // Read the selection while its app is still frontmost; not
                // when the panel is open (it would read charlotte's own).
                let trusted = selection::is_trusted();
                let wants = press.intent.wants_selection() && !open;
                // Accessibility answers at once; an app without it needs ⌘C,
                // which can take up to 300 ms: then the panel shows first
                // (without the keyboard) and the text follows.
                let late = std::env::var("CHARLOTTE_TEXT_DELAY_MS").ok().and_then(|ms| ms.parse::<u64>().ok());
                let (selection, pending) = match std::env::var("CHARLOTTE_TEXT") {
                    // Smoke tests: a stand-in selection (CHARLOTTE_TEXT_DELAY_MS:
                    // arriving late, as with ⌘C).
                    Ok(_) if wants && late.is_some() => (None, true),
                    Ok(text) if wants => (Some(text), false),
                    _ if wants && trusted => match quick_selection() {
                        Some(found) => (found, false),
                        None => (None, true),
                    },
                    _ => (None, false),
                };
                let opened = Opened {
                    at: press.at,
                    frontmost: press.frontmost,
                    intent: press.intent,
                    selection,
                    trusted,
                    pending,
                };
                let _ = cx.update(|cx| panel::toggle(opened, cx));
                if pending {
                    let text = match (std::env::var("CHARLOTTE_TEXT"), late) {
                        (Ok(text), Some(ms)) => {
                            cx.background_executor().timer(Duration::from_millis(ms)).await;
                            Some(text)
                        }
                        _ => copy_selection(cx).await,
                    };
                    let _ = cx.update(|cx| panel::deliver_selection(text, cx));
                }
            }
        })
        .detach();

        let press = |intent: Intent| Press { at: Instant::now(), intent, frontmost: frontmost_app() };
        // For trying it out without the hotkey: --show, or --show=<mode id>.
        for arg in std::env::args() {
            if arg == "--show" {
                let _ = tx.unbounded_send(press(Intent::Search));
            } else if arg == "--show=settings" {
                settings_window::open(
                    std::env::var("CHARLOTTE_SETTINGS_PAGE").ok().and_then(|p| p.parse().ok()).unwrap_or(0),
                    cx,
                );
            } else if arg == "--show=history" {
                history_window::open(cx);
            } else if arg == "--show=clipboard" {
                let _ = tx.unbounded_send(press(Intent::Clipboard));
            } else if arg == "--show=actions" {
                let _ = tx.unbounded_send(press(Intent::Actions));
            } else if let Some(id) = arg.strip_prefix("--show=") {
                let _ = tx.unbounded_send(press(Intent::Mode(id.to_string())));
            }
        }
        // Open and close the panel a few times to time it (with CHARLOTTE_QUIET).
        if std::env::args().any(|a| a == "--bench-open") {
            let tx = tx.clone();
            cx.spawn(async move |cx| {
                let rounds = std::env::var("CHARLOTTE_BENCH_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(6);
                for _ in 0..rounds {
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    let _ = tx.unbounded_send(press(Intent::Search));
                    let hold =
                        std::env::var("CHARLOTTE_BENCH_HOLD_MS").ok().and_then(|n| n.parse().ok()).unwrap_or(500);
                    cx.background_executor().timer(Duration::from_millis(hold)).await;
                    let _ = tx.unbounded_send(press(Intent::Search));
                    cx.background_executor().timer(Duration::from_millis(400)).await;
                    log!("frontmost 400 ms after close: {:?}", frontmost_app());
                }
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        }
        log!("ready; panel open: {}", panel::is_open(cx));
    });
}

/// The selected text through Accessibility: Some(text or nothing) when the
/// app answers, None when it doesn't support it (then ⌘C is needed).
fn quick_selection() -> Option<Option<String>> {
    let t = Instant::now();
    match selection::accessibility_selection() {
        selection::AxSelection::Text(text) => {
            log!("selection: {} chars via Accessibility in {} ms", text.chars().count(), t.elapsed().as_millis());
            Some(Some(text))
        }
        selection::AxSelection::Empty => {
            log!("selection: empty");
            Some(None)
        }
        selection::AxSelection::Unsupported => None,
    }
}

/// The selected text through ⌘C, with the clipboard put back.
async fn copy_selection(cx: &mut AsyncApp) -> Option<String> {
    let t = Instant::now();
    // charlotte's own ⌘C and the restore after it aren't clipboard history.
    let _quiet = clipboard::Quiet::start();
    let snapshot = selection::Snapshot::take();
    let before = selection::change_count();
    selection::send_copy();
    for _ in 0..30 {
        if selection::change_count() != before {
            break;
        }
        cx.background_executor().timer(Duration::from_millis(10)).await;
    }
    if selection::change_count() == before {
        log!("selection: none (⌘C copied nothing in {} ms)", t.elapsed().as_millis());
        return None;
    }
    let text = selection::clipboard_text();
    snapshot.restore();
    clipboard_seen(clipboard::change_count());
    log!(
        "selection: {} chars via ⌘C in {} ms",
        text.as_ref().map_or(0, |t| t.chars().count()),
        t.elapsed().as_millis()
    );
    text.filter(|t| !t.is_empty())
}

/// Every 10 s: if an app was added, removed or replaced, index the apps
/// again (off the main thread) and search the new list.
fn watch_apps(cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut last = cx.background_spawn(async { apps::fingerprint() }).await;
        loop {
            cx.background_executor().timer(Duration::from_secs(10)).await;
            let now = cx.background_spawn(async { apps::fingerprint() }).await;
            if now == last {
                continue;
            }
            last = now;
            let t = Instant::now();
            let apps = cx.background_spawn(async { apps::Apps::scan() }).await;
            log!("apps changed: indexed {} apps in {} ms", apps.all().len(), t.elapsed().as_millis());
            let _ = cx.update(|cx| {
                icons::prefetch(apps.all().iter().map(|a| a.path.clone()).collect());
                cx.set_global(AppsStore(Arc::new(apps)));
                rebuild_sources(cx);
            });
        }
    })
    .detach();
}

/// No Dock icon and no menu bar; never activated on its own.
fn set_accessory() {
    #[cfg(target_os = "macos")]
    {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
        if let Some(mtm) = MainThreadMarker::new() {
            NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        }
    }
}

/// After a Settings or History window closes: with no window left, hand focus
/// back to the app below (hiding charlotte lets macOS activate it).
pub fn hand_back_focus(cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(50)).await;
        let _ = cx.update(|cx| {
            if cx.windows().is_empty() {
                cx.hide();
            }
        });
    })
    .detach();
}

/// Debug builds, for the README's pictures: with CHARLOTTE_SHOT=<out.png>, a
/// window captures itself CHARLOTTE_SHOT_MS (1500) after it opens and the app
/// quits. A window may capture itself without Screen Recording, and the
/// picture holds that window alone.
pub fn shoot_later(window: &Window, cx: &mut App) {
    #[cfg(debug_assertions)]
    {
        let Some(out) = std::env::var_os("CHARLOTTE_SHOT") else { return };
        let ms = std::env::var("CHARLOTTE_SHOT_MS").ok().and_then(|n| n.parse().ok()).unwrap_or(1500);
        let Some(id) = window_number(window) else { return };
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_millis(ms)).await;
            match shoot(id, &out.to_string_lossy()) {
                Ok(()) => log!("shot: window {id} to {}", out.to_string_lossy()),
                Err(e) => log!("shot: {e}"),
            }
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    }
    #[cfg(not(debug_assertions))]
    let _ = (window, cx);
}

#[cfg(debug_assertions)]
fn window_number(window: &Window) -> Option<u32> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return None };
    // SAFETY: GPUI's live content view, on the main thread.
    unsafe {
        let view = handle.ns_view.as_ptr() as *mut AnyObject;
        let ns_window: *mut AnyObject = msg_send![view, window];
        if ns_window.is_null() {
            return None;
        }
        let n: isize = msg_send![ns_window, windowNumber];
        u32::try_from(n).ok()
    }
}

#[cfg(debug_assertions)]
#[allow(deprecated)]
fn shoot(id: u32, out: &str) -> Result<(), String> {
    use objc2_core_foundation::{CFString, CFURLPathStyle, CGPoint, CGRect, CGSize, CFURL};
    use objc2_core_graphics::{CGWindowImageOption, CGWindowListCreateImage, CGWindowListOption};
    use objc2_image_io::CGImageDestination;
    let null = CGRect::new(CGPoint::new(f64::INFINITY, f64::INFINITY), CGSize::new(0.0, 0.0));
    let image = CGWindowListCreateImage(
        null,
        CGWindowListOption::OptionIncludingWindow,
        id,
        CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::BestResolution,
    )
    .ok_or("no image")?;
    let url =
        CFURL::with_file_system_path(None, Some(&CFString::from_str(out)), CFURLPathStyle::CFURLPOSIXPathStyle, false)
            .ok_or("no url")?;
    // SAFETY: a file URL, the PNG type, one image, no options.
    let dest = unsafe { CGImageDestination::with_url(&url, &CFString::from_str("public.png"), 1, None) }
        .ok_or("no destination")?;
    // SAFETY: the image is a CGImage; no properties.
    unsafe {
        dest.add_image(&image, None);
        if dest.finalize() {
            Ok(())
        } else {
            Err("not written".into())
        }
    }
}

/// Screenshot runs (CHARLOTTE_FRONT): show a window above the others
/// without taking focus. GPUI draws nothing into a fully covered window, so a
/// window behind the terminal can't be captured.
pub fn front_for_screenshot(window: &Window) {
    if std::env::var_os("CHARLOTTE_FRONT").is_none() {
        return;
    }
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return };
    // SAFETY: GPUI's live content view, on the main thread.
    unsafe {
        let view = handle.ns_view.as_ptr() as *mut AnyObject;
        let ns_window: *mut AnyObject = msg_send![view, window];
        if !ns_window.is_null() {
            let _: () = msg_send![ns_window, orderFrontRegardless];
        }
    }
}

/// The display the mouse is on. AppKit's mouse location has its origin at the
/// bottom left of the main screen; GPUI's display bounds are top-left based.
pub fn mouse_display(cx: &App) -> Option<std::rc::Rc<dyn PlatformDisplay>> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSEvent, NSScreen};
    let mtm = MainThreadMarker::new()?;
    let mouse = NSEvent::mouseLocation();
    let main_height = NSScreen::screens(mtm).firstObject()?.frame().size.height;
    let point = point(px(mouse.x as f32), px((main_height - mouse.y) as f32));
    cx.displays().into_iter().find(|d| d.bounds().contains(&point))
}

/// Give a window's title bar charlotte's light/dark setting (it otherwise
/// follows macOS, so a Dark charlotte had a light title bar).
pub fn sync_window_appearance(window: &Window, cx: &App) {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSString;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let name = match live::current(cx).appearance.as_str() {
        "dark" => Some("NSAppearanceNameDarkAqua"),
        "light" => Some("NSAppearanceNameAqua"),
        _ => None,
    };
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return };
    // SAFETY: GPUI's live content view on the main thread; NSAppearance's
    // appearanceNamed: with a system name, or nil to follow macOS.
    unsafe {
        let view = handle.ns_view.as_ptr() as *mut AnyObject;
        let ns_window: *mut AnyObject = msg_send![view, window];
        if ns_window.is_null() {
            return;
        }
        let appearance: *mut AnyObject = match name {
            Some(name) => {
                let Some(class) = AnyClass::get(c"NSAppearance") else { return };
                msg_send![class, appearanceNamed: &*NSString::from_str(name)]
            }
            None => std::ptr::null_mut(),
        };
        let _: () = msg_send![ns_window, setAppearance: appearance];
    }
}

/// Running as Charlotte.app (not a bare binary from a terminal).
pub fn is_bundled() -> bool {
    std::env::current_exe().is_ok_and(|p| p.to_string_lossy().contains(".app/Contents/MacOS"))
}

/// Make the app with this pid the active one (focus back after the panel).
pub fn activate_pid(pid: i32) {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
        if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
            // Deprecated in macOS 14 for cooperative activation, but charlotte is
            // the active app at this point, so it may still hand focus over.
            #[allow(deprecated)]
            app.activateWithOptions(NSApplicationActivationOptions::empty());
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = pid;
}

/// The frontmost app's name and pid, as macOS sees it.
/// The frontmost app's bundle identifier.
pub fn frontmost_bundle_id() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let app = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()?;
        app.bundleIdentifier().map(|id| id.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    None
}

pub fn frontmost_app() -> Option<(String, i32)> {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::NSWorkspace;
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        let name = app.localizedName().map(|n| n.to_string()).unwrap_or_default();
        Some((name, app.processIdentifier()))
    }
    #[cfg(not(target_os = "macos"))]
    None
}
