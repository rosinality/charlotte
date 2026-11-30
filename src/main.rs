//! charlotte: one quick-access window for macOS.
//!
//! A background app (no Dock icon, no menu bar). A global hotkey
//! (⌘⇧Space by default, `CHARLOTTE_HOTKEY` to change) opens a search panel
//! over whatever app you are in; ↩ runs the chosen result.

// GPUI comes through GPUI Kit; alias it so `use gpui::…` and the paths GPUI's
// macros emit resolve through the Kit.
extern crate gpui_kit as gpui;

mod apps;
mod log;
mod matcher;
mod panel;
mod source;

use futures::StreamExt as _;
use gpui::*;
use panel::Opened;
use std::sync::Arc;
use std::time::Instant;

/// ⌘Space is Spotlight's (and often the input-source switch); ⌥Space and
/// ⌥⇧Space are outil's, ⌃⇧Space louise's.
const DEFAULT_HOTKEY: &str = "cmd+shift+space";

fn main() {
    log::init();
    log!("charlotte starting (pid {})", std::process::id());

    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    app.run(move |cx: &mut App| {
        gpui_kit::init(cx);
        set_accessory();
        panel::bind_keys(cx);

        let t = Instant::now();
        let apps = apps::Apps::scan();
        log!("indexed {} apps in {} ms", apps.all().len(), t.elapsed().as_millis());
        let sources: Vec<Box<dyn source::Source>> = vec![Box::new(apps), Box::new(source::Commands)];
        cx.set_global(panel::Sources(Arc::new(sources)));

        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Opened>();
        let spec = std::env::var("CHARLOTTE_HOTKEY").unwrap_or_else(|_| DEFAULT_HOTKEY.into());
        match register_hotkey(&spec, tx.clone()) {
            // The manager unregisters the hotkey when dropped; it lives as long as the app.
            Ok(manager) => std::mem::forget(manager),
            Err(e) => log!("could not register hotkey {spec}: {e}"),
        }
        cx.spawn(async move |cx| {
            while let Some(opened) = rx.next().await {
                let _ = cx.update(|cx| panel::toggle(opened, cx));
            }
        })
        .detach();

        // For trying it out without the hotkey.
        if std::env::args().any(|a| a == "--show") {
            let _ = tx.unbounded_send(Opened { at: Instant::now(), frontmost: frontmost_app() });
        }
        // Open and close the panel a few times to time it (with CHARLOTTE_QUIET).
        if std::env::args().any(|a| a == "--bench-open") {
            let tx = tx.clone();
            cx.spawn(async move |cx| {
                let rounds = std::env::var("CHARLOTTE_BENCH_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(6);
                for _ in 0..rounds {
                    cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                    let _ = tx.unbounded_send(Opened { at: Instant::now(), frontmost: frontmost_app() });
                    cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                    let _ = tx.unbounded_send(Opened { at: Instant::now(), frontmost: None });
                    cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
                    log!("frontmost 400 ms after close: {:?}", frontmost_app());
                }
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        }
        log!("ready; panel open: {}", panel::is_open(cx));
    });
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

fn register_hotkey(
    spec: &str,
    tx: futures::channel::mpsc::UnboundedSender<Opened>,
) -> Result<global_hotkey::GlobalHotKeyManager, String> {
    use global_hotkey::{hotkey::HotKey, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
    let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
    let hotkey: HotKey = spec.parse().map_err(|e| format!("{e}"))?;
    manager.register(hotkey).map_err(|e| e.to_string())?;
    let id = hotkey.id();
    log!("hotkey {spec} registered");
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        // Pressed only: a release would toggle the panel shut again.
        if e.id == id && e.state == HotKeyState::Pressed {
            // Read the frontmost app now, before the panel can change anything.
            let _ = tx.unbounded_send(Opened { at: Instant::now(), frontmost: frontmost_app() });
        }
    }));
    Ok(manager)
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
