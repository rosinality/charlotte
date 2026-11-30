//! Finished results, newest first, in
//! `~/Library/Application Support/charlotte/history.json`, in outil's format
//! (outil's history is imported on first run). Selecting text that already
//! has a saved result in the same mode shows that result instead of asking
//! the model again; ⌘↩ asks anyway.

use crate::matcher::nfc;
use crate::source::{Action, Icon, Item, Source};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// UUID, upper case as outil writes it.
    pub id: String,
    /// ISO 8601, UTC ("2026-11-30T01:02:03Z").
    pub date: String,
    pub mode: String,
    pub model: String,
    pub input: String,
    pub output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

pub struct History {
    path: PathBuf,
    /// Shared with the search source (src/history.rs `Saved`).
    entries: Arc<RwLock<Vec<Entry>>>,
}

fn outil_path() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join("Library/Application Support/Outil/history.json")
}

impl History {
    pub fn load() -> Self {
        Self::load_from(crate::config::dir().join("history.json"), Some(outil_path()))
    }

    fn load_from(path: PathBuf, import: Option<PathBuf>) -> Self {
        let read = |p: &PathBuf| -> Option<Vec<Entry>> {
            let bytes = std::fs::read(p).ok()?;
            match serde_json::from_slice(&bytes) {
                Ok(entries) => Some(entries),
                Err(e) => {
                    crate::log!("could not read history {}: {e}", p.display());
                    None
                }
            }
        };
        let entries = match read(&path) {
            Some(entries) => entries,
            None => match import.as_ref().and_then(read) {
                Some(entries) => {
                    crate::log!("imported {} results from outil's history", entries.len());
                    let history = Self { path: path.clone(), entries: Arc::new(RwLock::new(entries)) };
                    history.save();
                    return history;
                }
                None => vec![],
            },
        };
        Self { path, entries: Arc::new(RwLock::new(entries)) }
    }

    pub fn shared(&self) -> Arc<RwLock<Vec<Entry>>> {
        self.entries.clone()
    }

    /// The newest saved result for this text in this mode, ignoring
    /// surrounding whitespace.
    pub fn latest(&self, mode: &str, input: &str) -> Option<Entry> {
        let input = input.trim();
        self.entries.read().ok()?.iter().find(|e| e.mode == mode && e.input.trim() == input).cloned()
    }

    pub fn add(&mut self, mode: &str, model: &str, input: &str, output: &str, notes: Option<&str>) {
        let Ok(mut entries) = self.entries.write() else { return };
        entries.insert(
            0,
            Entry {
                id: uuid::Uuid::new_v4().to_string().to_uppercase(),
                date: now_iso8601(),
                mode: mode.into(),
                model: model.into(),
                input: input.into(),
                output: output.into(),
                notes: notes.map(str::to_string),
            },
        );
        drop(entries);
        self.save();
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.entries.read().map(|e| e.clone()).unwrap_or_default()
    }

    pub fn delete(&mut self, id: &str) {
        if let Ok(mut entries) = self.entries.write() {
            entries.retain(|e| e.id != id);
        }
        self.save();
    }

    pub fn clear(&mut self) {
        if let Ok(mut entries) = self.entries.write() {
            entries.clear();
        }
        self.save();
    }

    fn save(&self) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = self.path.with_extension("json.tmp");
        let Ok(entries) = self.entries.read() else { return };
        match serde_json::to_vec_pretty(&*entries) {
            Ok(bytes) => {
                if std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, &self.path)).is_err() {
                    crate::log!("could not save history to {}", self.path.display());
                }
            }
            Err(e) => crate::log!("could not encode history: {e}"),
        }
    }
}

fn now_iso8601() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::gmtime_r(&secs, &mut tm) };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// Saved results as a search source: entries whose text or result contains
/// the query, newest first, listed below apps and commands.
pub struct Saved {
    entries: Arc<RwLock<Vec<Entry>>>,
    /// Mode id -> (title, icon).
    modes: Vec<(String, String, String)>,
}

const SAVED_MAX: usize = 5;
const SAVED_MIN_CHARS: usize = 2;

impl Saved {
    pub fn new(entries: Arc<RwLock<Vec<Entry>>>, config: &crate::config::Config) -> Self {
        let modes = config.modes.iter().map(|m| (m.id.clone(), m.title.clone(), m.icon_name().to_string())).collect();
        Self { entries, modes }
    }
}

fn first_line(s: &str, max: usize) -> String {
    let line = s.trim().lines().next().unwrap_or("").trim();
    if line.chars().count() > max {
        format!("{}…", line.chars().take(max).collect::<String>())
    } else if s.trim().lines().nth(1).is_some() {
        format!("{line} …")
    } else {
        line.to_string()
    }
}

impl Source for Saved {
    fn query(&self, query: &str) -> Vec<Item> {
        let needle = nfc(query.trim()).to_lowercase();
        if needle.chars().count() < SAVED_MIN_CHARS {
            return vec![];
        }
        let Ok(entries) = self.entries.read() else { return vec![] };
        entries
            .iter()
            .filter(|e| {
                nfc(&e.input).to_lowercase().contains(&needle) || nfc(&e.output).to_lowercase().contains(&needle)
            })
            .take(SAVED_MAX)
            .enumerate()
            .map(|(i, e)| {
                let (title, icon) = self
                    .modes
                    .iter()
                    .find(|(id, ..)| *id == e.mode)
                    .map(|(_, t, icon)| (t.clone(), icon.clone()))
                    .unwrap_or_else(|| (e.mode.clone(), "file-clock".into()));
                Item {
                    tier: crate::source::Tier::Saved,
                    title: first_line(&e.output, 80),
                    subtitle: format!("{title} · {}", first_line(&e.input, 60)),
                    // Below apps and commands, newest first.
                    score: (SAVED_MAX - i) as u32,
                    action: Action::Saved { mode: e.mode.clone(), input: e.input.clone() },
                    icon: Some(Icon::Symbol(icon)),
                }
            })
            .collect()
    }
}

/// "2026-11-30 19:02" in local time, from a stored UTC date.
pub fn label(iso: &str) -> String {
    let parse = || -> Option<libc::time_t> {
        let n = |r: std::ops::Range<usize>| iso.get(r)?.parse::<i32>().ok();
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        tm.tm_year = n(0..4)? - 1900;
        tm.tm_mon = n(5..7)? - 1;
        tm.tm_mday = n(8..10)?;
        tm.tm_hour = n(11..13)?;
        tm.tm_min = n(14..16)?;
        tm.tm_sec = n(17..19).unwrap_or(0);
        Some(unsafe { libc::timegm(&mut tm) })
    };
    let Some(secs) = parse() else { return iso.to_string() };
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut local) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.tm_year + 1900,
        local.tm_mon + 1,
        local.tm_mday,
        local.tm_hour,
        local.tm_min
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_outil_format_and_finds_latest() {
        let dir = std::env::temp_dir().join(format!("charlotte-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let outil = dir.join("outil.json");
        std::fs::write(
            &outil,
            r#"[{"date":"2026-11-29T10:00:00Z","id":"A1","input":"hello ","mode":"translate","model":"m","output":"안녕"}]"#,
        )
        .unwrap();
        let mut h = History::load_from(dir.join("history.json"), Some(outil));
        assert_eq!(h.latest("translate", " hello").unwrap().output, "안녕");
        assert!(h.latest("grammar", "hello").is_none());
        h.add("translate", "m2", "hello", "안녕하세요", None);
        let again = History::load_from(dir.join("history.json"), None);
        assert_eq!(again.latest("translate", "hello").unwrap().output, "안녕하세요");
        let date = again.entries.read().unwrap()[0].date.clone();
        assert!(date.ends_with('Z') && date.len() == 20);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_results_are_searchable() {
        let entry = |input: &str, output: &str| Entry {
            id: "x".into(),
            date: "2026-11-30T00:00:00Z".into(),
            mode: "translate".into(),
            model: "m".into(),
            input: input.into(),
            output: output.into(),
            notes: None,
        };
        let entries = Arc::new(RwLock::new(vec![entry("Good morning", "좋은 아침"), entry("Bye", "안녕")]));
        let saved = Saved::new(entries, &crate::config::Config::default());
        let hits = saved.query("아침");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "좋은 아침");
        assert_eq!(hits[0].subtitle, "Translate · Good morning");
        assert!(saved.query("morn").len() == 1 && saved.query("x").is_empty());
    }

    #[test]
    fn local_label_round_trips_utc() {
        let label = label("2026-11-30T10:02:00Z");
        assert_eq!(label.len(), 16, "{label}");
        // Same minute in any whole-hour zone.
        assert!(label.ends_with(":02"), "{label}");
        assert_eq!(super::label("garbage"), "garbage");
    }

    #[test]
    fn delete_and_clear() {
        let dir = std::env::temp_dir().join(format!("charlotte-del-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut h = History::load_from(dir.join("history.json"), None);
        h.add("translate", "m", "a", "A", None);
        h.add("translate", "m", "b", "B", None);
        let id = h.entries()[0].id.clone();
        h.delete(&id);
        assert_eq!(h.entries().len(), 1);
        h.clear();
        assert!(History::load_from(dir.join("history.json"), None).entries().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// outil's real history file, if this machine has one (read-only).
    #[test]
    fn reads_outils_real_history() {
        let path = outil_path();
        let Ok(bytes) = std::fs::read(&path) else { return };
        let entries: Vec<Entry> = serde_json::from_slice(&bytes).expect("outil's history parses");
        eprintln!("outil history: {} entries", entries.len());
        assert!(!entries.is_empty());
    }
}
