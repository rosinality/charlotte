//! Global hotkeys that can change while charlotte runs (Settings, or an edit
//! to config.toml).
//!
//! global-hotkey keeps its event handler in a set-once cell, so the handler is
//! installed once and looks the pressed key up in a shared map, which
//! re-registering updates. Changing a hotkey registers the new key before
//! dropping the old one: a key that fails to register (taken, or not a valid
//! key) leaves the old one working, and the failure is reported to Settings.

use crate::panel::Intent;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gpui::{App, Global};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// A press, as the handler sees it (before anything changes focus).
pub struct Press {
    pub at: Instant,
    pub intent: Intent,
    pub frontmost: Option<(String, i32)>,
}

struct Registered {
    spec: String,
    hotkey: HotKey,
}

pub struct Hotkeys {
    manager: GlobalHotKeyManager,
    registered: HashMap<Intent, Registered>,
    /// Hotkey id -> what it opens; read by the event handler.
    ids: Arc<Mutex<HashMap<u32, Intent>>>,
    /// Why a wanted hotkey isn't active (shown in Settings).
    pub errors: HashMap<Intent, String>,
}

impl Global for Hotkeys {}

/// Create the manager and install the one event handler.
pub fn install(tx: futures::channel::mpsc::UnboundedSender<Press>, cx: &mut App) {
    let manager = match GlobalHotKeyManager::new() {
        Ok(m) => m,
        Err(e) => {
            crate::log!("hotkeys unavailable: {e}");
            return;
        }
    };
    let ids: Arc<Mutex<HashMap<u32, Intent>>> = Arc::default();
    let lookup = ids.clone();
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        // Pressed only: a release would toggle the panel shut again.
        if e.state != HotKeyState::Pressed {
            return;
        }
        let intent = lookup.lock().ok().and_then(|ids| ids.get(&e.id).cloned());
        if let Some(intent) = intent {
            // Read the frontmost app now, before the panel can change anything.
            let _ = tx.unbounded_send(Press { at: Instant::now(), intent, frontmost: crate::frontmost_app() });
        }
    }));
    cx.set_global(Hotkeys { manager, registered: HashMap::new(), ids, errors: HashMap::new() });
}

/// The hotkeys the config asks for (CHARLOTTE_HOTKEY overrides the search key).
pub fn wanted(config: &crate::config::Config) -> Vec<(Intent, String)> {
    let main = std::env::var("CHARLOTTE_HOTKEY").unwrap_or_else(|_| config.hotkey.clone());
    let mut keys = vec![(Intent::Search, main)];
    if let Some(key) = config.actions_hotkey.as_ref().filter(|k| !k.trim().is_empty()) {
        keys.push((Intent::Actions, key.clone()));
    }
    if config.clipboard_history {
        if let Some(key) = config.clipboard_hotkey.as_ref().filter(|k| !k.trim().is_empty()) {
            keys.push((Intent::Clipboard, key.clone()));
        }
    }
    for mode in &config.modes {
        if let Some(key) = mode.hotkey.as_ref().filter(|k| !k.trim().is_empty()) {
            keys.push((Intent::Mode(mode.id.clone()), key.clone()));
        }
    }
    keys
}

/// Make the registered hotkeys match `wanted`.
pub fn apply(wanted: Vec<(Intent, String)>, cx: &mut App) {
    if !cx.has_global::<Hotkeys>() {
        return;
    }
    let hk = cx.global_mut::<Hotkeys>();
    let wanted_intents: Vec<Intent> = wanted.iter().map(|(i, _)| i.clone()).collect();
    // Gone from the config: unregister.
    let gone: Vec<Intent> = hk.registered.keys().filter(|i| !wanted_intents.contains(i)).cloned().collect();
    for intent in gone {
        if let Some(old) = hk.registered.remove(&intent) {
            let _ = hk.manager.unregister(old.hotkey);
            hk.ids.lock().unwrap().remove(&old.hotkey.id());
            crate::log!("hotkey {} for {intent:?} removed", old.spec);
        }
    }
    hk.errors.retain(|i, _| wanted_intents.contains(i));
    for (intent, spec) in wanted {
        if hk.registered.get(&intent).is_some_and(|r| r.spec == spec) {
            continue;
        }
        let result = spec
            .parse::<HotKey>()
            .map_err(|e| format!("not a hotkey: {e}"))
            .and_then(|h| hk.manager.register(h).map(|_| h).map_err(|e| match e {
                    global_hotkey::Error::AlreadyRegistered(_) => "another app already uses it".to_string(),
                    e => e.to_string(),
                }));
        match result {
            Ok(hotkey) => {
                if let Some(old) = hk.registered.remove(&intent) {
                    let _ = hk.manager.unregister(old.hotkey);
                    hk.ids.lock().unwrap().remove(&old.hotkey.id());
                }
                hk.ids.lock().unwrap().insert(hotkey.id(), intent.clone());
                crate::log!("hotkey {spec} registered for {intent:?}");
                hk.registered.insert(intent.clone(), Registered { spec, hotkey });
                hk.errors.remove(&intent);
            }
            Err(e) => {
                let keeping = hk.registered.get(&intent).map(|r| r.spec.clone());
                crate::log!("could not register hotkey {spec} for {intent:?}: {e} (keeping {keeping:?})");
                hk.errors.insert(intent, e);
            }
        }
    }
}

/// The key that is actually active for `intent`, if any.
pub fn active(intent: &Intent, cx: &App) -> Option<String> {
    cx.try_global::<Hotkeys>()?.registered.get(intent).map(|r| r.spec.clone())
}
