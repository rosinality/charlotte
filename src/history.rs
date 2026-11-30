//! Finished results, newest first, in
//! `~/Library/Application Support/charlotte/history.json`, in outil's format
//! (outil's history is imported on first run). Selecting text that already
//! has a saved result in the same mode shows that result instead of asking
//! the model again; ⌘↩ asks anyway.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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
    entries: Vec<Entry>,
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
                    let history = Self { path: path.clone(), entries };
                    history.save();
                    return history;
                }
                None => vec![],
            },
        };
        Self { path, entries }
    }

    /// The newest saved result for this text in this mode, ignoring
    /// surrounding whitespace.
    pub fn latest(&self, mode: &str, input: &str) -> Option<&Entry> {
        let input = input.trim();
        self.entries.iter().find(|e| e.mode == mode && e.input.trim() == input)
    }

    pub fn add(&mut self, mode: &str, model: &str, input: &str, output: &str, notes: Option<&str>) {
        self.entries.insert(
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
        self.save();
    }

    fn save(&self) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = self.path.with_extension("json.tmp");
        match serde_json::to_vec_pretty(&self.entries) {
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

/// "2026-11-30 10:02 UTC", for "saved result from …".
pub fn label(iso: &str) -> String {
    iso.get(..16).map(|s| format!("{} UTC", s.replace('T', " "))).unwrap_or_else(|| iso.to_string())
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
        assert!(again.entries[0].date.ends_with('Z') && again.entries[0].date.len() == 20);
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
