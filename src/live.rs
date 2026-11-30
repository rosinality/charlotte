//! The live config: one place that changes it, applies what changed, and
//! saves it; plus a watcher that picks up hand edits to config.toml.
//!
//! What applies when:
//! - at once: appearance (every window), hotkeys (re-registered), modes,
//!   titles and icons in search (sources rebuilt), languages and models
//!   (next request), saving history.
//! - next time the panel opens: opacity and blur (they are window options),
//!   and a mode view that is already open keeps the settings it opened with.
//!
//! Saving writes the whole file (comments in it are not kept), half a second
//! after the last change, atomically. If config.toml doesn't parse (a hand
//! edit in progress), nothing is saved over it until it does: the last good
//! settings stay in use.

use crate::command::ConfigStore;
use crate::config::{self, Config};
use crate::log;
use gpui::{App, Global};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

const SAVE_DELAY: Duration = Duration::from_millis(500);
const WATCH_EVERY: Duration = Duration::from_millis(1500);

struct FileState {
    /// config.toml parsed last time it was read (or was written by us).
    ok: bool,
    /// Its modification time when last read or written.
    seen: Option<SystemTime>,
    /// Bumped by each change; a pending save only runs if still current.
    generation: u64,
    pending: bool,
}
impl Global for FileState {}

fn mtime() -> Option<SystemTime> {
    std::fs::metadata(config::path()).and_then(|m| m.modified()).ok()
}

/// Install the loaded config and start watching the file.
pub fn install(config: Config, file_ok: bool, cx: &mut App) {
    cx.set_global(ConfigStore(Arc::new(config)));
    cx.set_global(FileState { ok: file_ok, seen: mtime(), generation: 0, pending: false });
    cx.spawn(async move |cx| loop {
        cx.background_executor().timer(WATCH_EVERY).await;
        let _ = cx.update(check_file);
    })
    .detach();
    cx.on_app_quit(|cx| {
        if cx.global::<FileState>().pending {
            save_now(cx);
        }
        async {}
    })
    .detach();
}

pub fn current(cx: &App) -> Arc<Config> {
    cx.global::<ConfigStore>().0.clone()
}

/// Whether config.toml can be saved (it parsed); Settings says when not.
pub fn file_ok(cx: &App) -> bool {
    cx.global::<FileState>().ok
}

/// Change the settings: apply what changed, and save shortly after.
pub fn update(cx: &mut App, f: impl FnOnce(&mut Config)) {
    let mut new = (*current(cx)).clone();
    f(&mut new);
    if new == *current(cx) {
        return;
    }
    set(new, cx);
    schedule_save(cx);
}

/// Install `new` and apply the differences (no saving).
fn set(new: Config, cx: &mut App) {
    let old = current(cx);
    cx.set_global(ConfigStore(Arc::new(new.clone())));
    if old.appearance != new.appearance {
        apply_theme(cx);
    }
    let keys = crate::hotkeys::wanted(&new);
    if keys != crate::hotkeys::wanted(&old) {
        crate::hotkeys::apply(keys, cx);
    }
    if old.modes != new.modes || old.quicklinks != new.quicklinks {
        crate::rebuild_sources(cx);
    }
    cx.refresh_windows();
}

fn schedule_save(cx: &mut App) {
    let state = cx.global_mut::<FileState>();
    if !state.ok {
        log!("config.toml doesn't parse; not saving over it until it does");
        return;
    }
    state.generation += 1;
    state.pending = true;
    let generation = state.generation;
    cx.spawn(async move |cx| {
        cx.background_executor().timer(SAVE_DELAY).await;
        let _ = cx.update(|cx| {
            if cx.global::<FileState>().generation == generation {
                save_now(cx);
            }
        });
    })
    .detach();
}

/// Write the whole config now (atomically).
pub fn save_now(cx: &mut App) {
    let config = current(cx);
    let path = config::path();
    let result = toml::to_string_pretty(&*config).map_err(|e| e.to_string()).and_then(|text| {
        let tmp = path.with_extension("toml.tmp");
        std::fs::create_dir_all(config::dir())
            .and_then(|_| std::fs::write(&tmp, text))
            .and_then(|_| std::fs::rename(&tmp, &path))
            .map_err(|e| e.to_string())
    });
    let state = cx.global_mut::<FileState>();
    state.pending = false;
    match result {
        Ok(()) => {
            state.seen = mtime();
            state.ok = true;
            log!("config saved");
        }
        Err(e) => log!("could not save config: {e}"),
    }
}

/// The watcher: config.toml changed on disk (a hand edit).
fn check_file(cx: &mut App) {
    let now = mtime();
    if now == cx.global::<FileState>().seen {
        return;
    }
    cx.global_mut::<FileState>().seen = now;
    let Ok(text) = std::fs::read_to_string(config::path()) else { return };
    match config::parse(&text) {
        Ok(new) => {
            let was_ok = std::mem::replace(&mut cx.global_mut::<FileState>().ok, true);
            if !was_ok {
                log!("config.toml parses again");
            }
            if new != *current(cx) {
                log!("config.toml changed on disk; applied");
                set(new, cx);
            }
        }
        Err(e) => {
            if std::mem::replace(&mut cx.global_mut::<FileState>().ok, false) {
                log!("config.toml doesn't parse ({e}); keeping the last good settings");
            }
        }
    }
}

/// Light or dark for every window, as configured.
pub fn apply_theme(cx: &mut App) {
    use gpui_kit::component::{Theme, ThemeMode};
    match current(cx).appearance.as_str() {
        "light" => Theme::change(ThemeMode::Light, None, cx),
        "dark" => Theme::change(ThemeMode::Dark, None, cx),
        _ => Theme::sync_system_appearance(None, cx),
    }
}
