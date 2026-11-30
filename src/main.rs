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
mod command;
mod config;
mod currency;
mod diff;
mod dictionary;
mod files;
mod history;
mod history_window;
mod hotkeys;
mod icons;
mod live;
mod llm;
mod login;
mod log;
mod matcher;
mod panel;
mod selection;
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

/// The app index, shared by the search sources (rebuilt when modes change).
struct AppsStore(Arc<apps::Apps>);
impl Global for AppsStore {}

/// Build the search sources from the current config: apps, charlotte's
/// commands (its modes), saved results.
pub fn rebuild_sources(cx: &mut App) {
    let config = live::current(cx);
    let apps: Arc<dyn source::Source> = cx.global::<AppsStore>().0.clone();
    let saved = history::Saved::new(cx.global::<command::HistoryStore>().0.shared(), &config);
    let sources: Vec<Arc<dyn source::Source>> = vec![
        Arc::new(answers::Answers::new(&config)),
        apps,
        Arc::new(source::Commands::new(&config)),
        Arc::new(system::Commands),
        Arc::new(system::QuitApps),
        Arc::new(saved),
    ];
    cx.set_global(panel::Sources(Arc::new(sources)));
}

fn main() {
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
        cx.set_global(panel::UsageStore(usage::Usage::load()));

        let t = Instant::now();
        let apps = apps::Apps::scan();
        log!("indexed {} apps in {} ms", apps.all().len(), t.elapsed().as_millis());
        icons::prefetch(apps.all().iter().map(|a| a.path.clone()).collect());
        cx.set_global(AppsStore(Arc::new(apps)));
        rebuild_sources(cx);
        let trusted = selection::is_trusted();
        log!("accessibility trusted: {trusted}");
        // Running as Charlotte.app without the permission: ask macOS to show its
        // prompt (a bare cargo binary is attributed to its terminal instead).
        if !trusted && is_bundled() {
            selection::request_access();
        }
        let mut models: Vec<String> = config.modes.iter().map(|m| m.model.clone()).filter(|m| m != "test-echo").collect();
        models.sort();
        llm::prefetch_keys(models);

        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Press>();
        hotkeys::install(tx.clone(), cx);
        hotkeys::apply(hotkeys::wanted(&config), cx);
        cx.spawn(async move |cx| {
            while let Some(press) = rx.next().await {
                let open = cx.update(|cx| panel::is_open(cx));
                // Read the selection while its app is still frontmost; not
                // when the panel is open (it would read charlotte's own).
                let trusted = selection::is_trusted();
                let wants = press.intent.wants_selection() && !open;
                let selection = match std::env::var("CHARLOTTE_TEXT") {
                    // Smoke tests: a stand-in selection.
                    Ok(text) if wants => Some(text),
                    _ if wants && trusted => capture_selection(cx).await,
                    _ => None,
                };
                let opened = Opened {
                    at: press.at,
                    frontmost: press.frontmost,
                    intent: press.intent,
                    selection,
                    trusted,
                };
                let _ = cx.update(|cx| panel::toggle(opened, cx));
            }
        })
        .detach();

        let press = |intent: Intent| Press { at: Instant::now(), intent, frontmost: frontmost_app() };
        // For trying it out without the hotkey: --show, or --show=<mode id>.
        for arg in std::env::args() {
            if arg == "--show" {
                let _ = tx.unbounded_send(press(Intent::Search));
            } else if arg == "--show=settings" {
                settings_window::open(std::env::var("CHARLOTTE_SETTINGS_PAGE").ok().and_then(|p| p.parse().ok()).unwrap_or(0), cx);
            } else if arg == "--show=history" {
                history_window::open(cx);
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
                    let hold = std::env::var("CHARLOTTE_BENCH_HOLD_MS").ok().and_then(|n| n.parse().ok()).unwrap_or(500);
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

/// The selected text in the frontmost app: Accessibility first, else ⌘C
/// with the clipboard put back.
async fn capture_selection(cx: &mut AsyncApp) -> Option<String> {
    let t = Instant::now();
    match selection::accessibility_selection() {
        selection::AxSelection::Text(text) => {
            log!("selection: {} chars via Accessibility in {} ms", text.chars().count(), t.elapsed().as_millis());
            return Some(text);
        }
        selection::AxSelection::Empty => {
            log!("selection: empty");
            return None;
        }
        selection::AxSelection::Unsupported => {}
    }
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
    log!(
        "selection: {} chars via ⌘C in {} ms",
        text.as_ref().map_or(0, |t| t.chars().count()),
        t.elapsed().as_millis()
    );
    text.filter(|t| !t.is_empty())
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
