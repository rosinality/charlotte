//! A plain debug log: `~/Library/Logs/charlotte/charlotte.log`, one line per
//! event with a millisecond timestamp, also printed to stderr. While the panel
//! is young it records focus changes, input changes and timings, so one manual
//! pass leaves evidence behind.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

pub fn path() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join("Library/Logs/charlotte/charlotte.log")
}

pub fn init() {
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok();
    *FILE.lock().unwrap() = file;
}

pub fn line(msg: impl AsRef<str>) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let line = format!("{}.{:03} {}\n", now.as_secs(), now.subsec_millis(), msg.as_ref());
    eprint!("{line}");
    if let Some(file) = FILE.lock().unwrap().as_mut() {
        let _ = file.write_all(line.as_bytes());
    }
}

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::log::line(format!($($arg)*)) };
}
