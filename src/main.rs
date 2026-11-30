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

mod apps;
mod command;
mod config;
mod diff;
mod history;
mod icons;
mod llm;
mod login;
mod log;
mod matcher;
mod panel;
mod selection;
mod source;
mod usage;

use futures::StreamExt as _;
use gpui::*;
use panel::{Intent, Opened};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A hotkey press, as the handler sees it (before anything changes focus).
struct Press {
    at: Instant,
    intent: Intent,
    frontmost: Option<(String, i32)>,
}

fn main() {
    log::init();
    log!("charlotte starting (pid {})", std::process::id());
    let config = Arc::new(config::Config::load());

    // The whole Lucide set (the default bundle holds only gpui-component's own
    // icons), so commands and a mode's `icon` can use any of them.
    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    app.run(move |cx: &mut App| {
        gpui_kit::init(cx);
        set_accessory();
        panel::bind_keys(cx);
        command::bind_keys(cx);
        cx.set_global(command::ConfigStore(config.clone()));
        let history = history::History::load();
        let saved = history::Saved::new(history.shared(), &config);
        cx.set_global(command::HistoryStore(history));
        cx.set_global(panel::UsageStore(usage::Usage::load()));

        let t = Instant::now();
        let apps = apps::Apps::scan();
        log!("indexed {} apps in {} ms", apps.all().len(), t.elapsed().as_millis());
        icons::prefetch(apps.all().iter().map(|a| a.path.clone()).collect());
        let sources: Vec<Box<dyn source::Source>> =
            vec![Box::new(apps), Box::new(source::Commands::new(&config)), Box::new(saved)];
        cx.set_global(panel::Sources(Arc::new(sources)));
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
        let main_key = std::env::var("CHARLOTTE_HOTKEY").unwrap_or_else(|_| config.hotkey.clone());
        let mut keys = vec![(main_key, Intent::Search)];
        if let Some(key) = &config.actions_hotkey {
            keys.push((key.clone(), Intent::Actions));
        }
        for mode in &config.modes {
            if let Some(key) = &mode.hotkey {
                keys.push((key.clone(), Intent::Mode(mode.id.clone())));
            }
        }
        match register_hotkeys(&keys, tx.clone()) {
            // The manager unregisters the hotkeys when dropped; it lives as long as the app.
            Ok(manager) => std::mem::forget(manager),
            Err(e) => log!("could not set up hotkeys: {e}"),
        }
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
                    cx.background_executor().timer(Duration::from_millis(500)).await;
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

fn register_hotkeys(
    keys: &[(String, Intent)],
    tx: futures::channel::mpsc::UnboundedSender<Press>,
) -> Result<global_hotkey::GlobalHotKeyManager, String> {
    use global_hotkey::{hotkey::HotKey, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
    let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
    let mut ids = Vec::new();
    for (spec, intent) in keys {
        let registered = spec
            .parse::<HotKey>()
            .map_err(|e| format!("{e}"))
            .and_then(|h| manager.register(h).map(|_| h).map_err(|e| e.to_string()));
        match registered {
            Ok(hotkey) => {
                log!("hotkey {spec} registered for {intent:?}");
                ids.push((hotkey.id(), intent.clone()));
            }
            // outil holding ⌥Space is the usual cause.
            Err(e) => log!("could not register hotkey {spec} for {intent:?}: {e}"),
        }
    }
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        // Pressed only: a release would toggle the panel shut again.
        if e.state != HotKeyState::Pressed {
            return;
        }
        if let Some((_, intent)) = ids.iter().find(|(id, _)| *id == e.id) {
            // Read the frontmost app now, before the panel can change anything.
            let _ = tx.unbounded_send(Press { at: Instant::now(), intent: intent.clone(), frontmost: frontmost_app() });
        }
    }));
    Ok(manager)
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
