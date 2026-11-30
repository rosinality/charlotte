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

/// Spotlight's own shortcuts (System Settings › Keyboard › Keyboard
/// Shortcuts › Spotlight): which one is set to this key, and whether it is
/// on. macOS keeps them in com.apple.symbolichotkeys: 64 is "Show Spotlight
/// search", 65 "Show Finder search window", as (character, key code,
/// modifier mask). Spotlight takes the key a shortcut is set to every time
/// it starts, even with the shortcut turned off (macOS 26.5), so only
/// setting it to another key frees ⌘Space.
pub fn spotlight_uses(hotkey: &HotKey) -> Option<(&'static str, bool)> {
    use global_hotkey::hotkey::Code;
    // Only Space is compared (key code 49): Spotlight's keys are on it by
    // default, and other keys would need a key-code table.
    if hotkey.key != Code::Space {
        return None;
    }
    let mask = modifier_mask(hotkey.mods);
    let path = dirs::home_dir()?.join("Library/Preferences/com.apple.symbolichotkeys.plist");
    spotlight_in(&plist::Value::from_file(path).ok()?, mask)
}

fn spotlight_in(prefs: &plist::Value, mask: u64) -> Option<(&'static str, bool)> {
    let keys = prefs.as_dictionary()?.get("AppleSymbolicHotKeys")?.as_dictionary()?;
    [("64", "Spotlight"), ("65", "Spotlight's Finder search")].into_iter().find_map(|(id, name)| {
        let entry = keys.get(id)?.as_dictionary()?;
        let enabled = entry.get("enabled").and_then(|v| v.as_boolean().or(v.as_signed_integer().map(|n| n != 0)))?;
        let params = entry.get("value")?.as_dictionary()?.get("parameters")?.as_array()?;
        let code = params.get(1)?.as_unsigned_integer()?;
        let mods = params.get(2)?.as_unsigned_integer()?;
        (code == 49 && mods == mask).then_some((name, enabled))
    })
}

/// macOS's modifier bits (NSEvent.ModifierFlags) for global-hotkey's
/// modifiers; "cmd" parses to META.
fn modifier_mask(mods: global_hotkey::hotkey::Modifiers) -> u64 {
    use global_hotkey::hotkey::Modifiers;
    [(Modifiers::SHIFT, 1 << 17), (Modifiers::CONTROL, 1 << 18), (Modifiers::ALT, 1 << 19), (Modifiers::META, 1 << 20)]
        .into_iter()
        .filter(|(m, _)| mods.contains(*m))
        .map(|(_, bit)| bit)
        .sum()
}

/// The start of the error when Spotlight holds the key (Settings offers to
/// open Keyboard Shortcuts).
pub const SPOTLIGHT_ERROR: &str = "Spotlight uses it";

pub fn spotlight_conflict(intent: &Intent, cx: &App) -> bool {
    cx.try_global::<Hotkeys>().and_then(|h| h.errors.get(intent)).is_some_and(|e| e.starts_with(SPOTLIGHT_ERROR))
}

/// Try again the hotkeys that failed: a key another app held (Spotlight,
/// before its shortcut is turned off) works as soon as it is free. Returns
/// whether any came free.
pub fn retry(cx: &mut App) -> bool {
    let Some(hk) = cx.try_global::<Hotkeys>() else { return false };
    if hk.errors.is_empty() {
        return false;
    }
    let before = hk.errors.len();
    let config = crate::live::current(cx);
    apply(wanted(&config), cx);
    cx.global::<Hotkeys>().errors.len() < before
}

/// The search panel's key while the wanted one can't be had.
const FALLBACK_SEARCH: &str = "cmd+shift+space";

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
        let result = spec.parse::<HotKey>().map_err(|e| format!("not a hotkey: {e}")).and_then(|h| {
            hk.manager.register(h).map(|_| h).map_err(|e| match e {
                global_hotkey::Error::AlreadyRegistered(_) => match spotlight_uses(&h) {
                    Some((who, true)) => format!("{SPOTLIGHT_ERROR}: {who}'s shortcut is on"),
                    Some((who, false)) => format!(
                        "{SPOTLIGHT_ERROR}: {who}'s shortcut is off but still set to this key, and Spotlight takes \
                         it anyway"
                    ),
                    None => "another app already uses it".to_string(),
                },
                e => e.to_string(),
            })
        });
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
            Err(e) if intent == Intent::Search && !hk.registered.contains_key(&intent) && spec != FALLBACK_SEARCH => {
                // The panel must always have a key: until the wanted one is
                // free (retried every few seconds), use the default.
                let fallback = FALLBACK_SEARCH.parse::<HotKey>().ok().filter(|h| hk.manager.register(*h).is_ok());
                if hk.errors.get(&intent) != Some(&e) {
                    crate::log!("could not register hotkey {spec} for Search: {e}");
                }
                if let Some(hotkey) = fallback {
                    hk.ids.lock().unwrap().insert(hotkey.id(), intent.clone());
                    crate::log!("hotkey {FALLBACK_SEARCH} registered for Search until {spec} is free");
                    hk.registered.insert(intent.clone(), Registered { spec: FALLBACK_SEARCH.into(), hotkey });
                }
                hk.errors.insert(intent, e);
            }
            Err(e) => {
                // Retried every few seconds: logged only when it changes.
                if hk.errors.get(&intent) != Some(&e) {
                    let keeping = hk.registered.get(&intent).map(|r| r.spec.clone());
                    crate::log!("could not register hotkey {spec} for {intent:?}: {e} (keeping {keeping:?})");
                }
                hk.errors.insert(intent, e);
            }
        }
    }
}

/// The key that is actually active for `intent`, if any.
pub fn active(intent: &Intent, cx: &App) -> Option<String> {
    cx.try_global::<Hotkeys>()?.registered.get(intent).map(|r| r.spec.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_masks_match_macos() {
        // Spotlight's defaults: ⌘Space is 1048576, ⌘⌥Space 1572864.
        let mask = |s: &str| modifier_mask(s.parse::<HotKey>().unwrap().mods);
        assert_eq!(mask("cmd+space"), 1_048_576);
        assert_eq!(mask("cmd+alt+space"), 1_572_864);
        assert_eq!(mask("ctrl+shift+space"), (1 << 18) | (1 << 17));
    }

    #[test]
    fn reads_spotlights_shortcut() {
        let prefs = |enabled: bool| {
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>AppleSymbolicHotKeys</key><dict>
                <key>64</key><dict><key>enabled</key><{enabled}/><key>value</key><dict><key>parameters</key>
                <array><integer>65535</integer><integer>49</integer><integer>1048576</integer></array>
                <key>type</key><string>standard</string></dict></dict></dict></dict></plist>"#
            );
            plist::Value::from_reader_xml(xml.as_bytes()).unwrap()
        };
        assert_eq!(spotlight_in(&prefs(true), 1_048_576), Some(("Spotlight", true)));
        // Turned off but still set to ⌘Space: Spotlight still takes it.
        assert_eq!(spotlight_in(&prefs(false), 1_048_576), Some(("Spotlight", false)));
        assert_eq!(spotlight_in(&prefs(true), 1_572_864), None);
    }
}
