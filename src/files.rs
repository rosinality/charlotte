//! File and folder search through Spotlight's index (`mdfind`).
//!
//! Each word of the query must match the file's display name. English words
//! match the start of a word (`repo` finds "Quarterly report.pdf"); Hangul
//! words match anywhere, because Spotlight's word matching misses a partial
//! Hangul word (`보고` doesn't find "보고서") and file-system names are stored
//! decomposed (NFD). The display name is composed (NFC).
//!
//! Name, type and last-used date come back with the results (`-attr`), so no
//! file is opened. Results are ranked by name match plus how recently the
//! file was used, and limited to the home folder outside ~/Library, hidden
//! folders and build output. Each new query kills the previous `mdfind`.
//! Result paths are never logged.

use crate::matcher::{nfc, Query};
use crate::source::{Action, Icon, Item, Tier};
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LINES: usize = 400;
const MAX_RESULTS: usize = 8;
pub const MIN_CHARS: usize = 2;

/// The mdfind being read, so the next query can stop it.
static RUNNING: Mutex<Option<u32>> = Mutex::new(None);

/// Where to search: the home folder, or CHARLOTTE_FILES_ROOT (tests).
fn root() -> PathBuf {
    std::env::var_os("CHARLOTTE_FILES_ROOT").map(PathBuf::from).unwrap_or_else(|| dirs::home_dir().unwrap_or_default())
}

fn has_hangul(s: &str) -> bool {
    s.chars().any(|c| matches!(c as u32, 0xAC00..=0xD7A3 | 0x1100..=0x11FF | 0x3130..=0x318F))
}

/// The Spotlight query for `query`, or None when it is too short.
pub fn spotlight_query(query: &str) -> Option<String> {
    let q = nfc(query.trim());
    if q.chars().count() < MIN_CHARS {
        return None;
    }
    let escape = |w: &str| w.replace('\\', "\\\\").replace('"', "\\\"").replace('*', "\\*");
    let terms: Vec<String> = q
        .split_whitespace()
        .map(|w| {
            if has_hangul(w) {
                format!("kMDItemDisplayName == \"*{}*\"c", escape(w))
            } else {
                format!("kMDItemDisplayName == \"{}*\"cdw", escape(w))
            }
        })
        .collect();
    Some(format!("({}) && kMDItemContentType != \"com.apple.application-bundle\"", terms.join(" && ")))
}

#[derive(Debug, PartialEq)]
pub struct Hit {
    pub path: PathBuf,
    pub content_type: String,
    /// Unix seconds.
    pub last_used: Option<i64>,
    pub modified: Option<i64>,
}

/// "2026-11-30 12:02:33 +0000" to Unix seconds.
fn parse_date(s: &str) -> Option<i64> {
    let s = s.trim();
    if s == "(null)" {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i32>().ok();
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = n(0..4)? - 1900;
    tm.tm_mon = n(5..7)? - 1;
    tm.tm_mday = n(8..10)?;
    tm.tm_hour = n(11..13)?;
    tm.tm_min = n(14..16)?;
    tm.tm_sec = n(17..19)?;
    Some(unsafe { libc::timegm(&mut tm) } as i64)
}

const ATTRS: [&str; 3] = ["kMDItemLastUsedDate", "kMDItemContentType", "kMDItemFSContentChangeDate"];

/// One line of `mdfind -attr …` output: the path, then `   key = value` for
/// each attribute, in the order asked.
pub fn parse_line(line: &str) -> Option<Hit> {
    let first = format!("   {} = ", ATTRS[0]);
    let at = line.find(&first)?;
    let path = PathBuf::from(&line[..at]);
    let mut rest = &line[at..];
    let mut values = Vec::new();
    for (i, key) in ATTRS.iter().enumerate() {
        let marker = format!("   {key} = ");
        rest = rest.strip_prefix(&marker)?;
        let end = ATTRS.get(i + 1).and_then(|next| rest.find(&format!("   {next} = "))).unwrap_or(rest.len());
        values.push(rest[..end].to_string());
        rest = &rest[end..];
    }
    Some(Hit {
        path,
        last_used: parse_date(&values[0]),
        content_type: values[1].trim().to_string(),
        modified: parse_date(&values[2]),
    })
}

/// Paths a launcher shouldn't offer: inside Library, hidden folders, app
/// bundles and build or dependency folders.
pub fn skipped(path: &Path, root: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else { return true };
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    // ~/Library is noise, except where cloud drives keep their files:
    // iCloud Drive (Mobile Documents) and Dropbox/Google Drive/OneDrive
    // (CloudStorage).
    if parts.first().is_some_and(|p| p == "Library")
        && !parts.get(1).is_some_and(|p| p == "Mobile Documents" || p == "CloudStorage")
    {
        return true;
    }
    parts.iter().enumerate().any(|(i, p)| {
        let last = i + 1 == parts.len();
        p.starts_with('.')
            || (!last && p.ends_with(".app"))
            || ["node_modules", "target", "__pycache__", "build", "dist", "DerivedData"].contains(&p.as_str()) && !last
    })
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Rank hits: name match, plus recency of use (or of change).
pub fn rank(hits: Vec<Hit>, query: &str) -> Vec<Item> {
    let mut q = Query::new(query);
    let now = now();
    let mut scored: Vec<(u32, Hit)> = hits
        .into_iter()
        .filter_map(|hit| {
            let name = nfc(&hit.path.file_name()?.to_string_lossy());
            let base = q.score(&name).unwrap_or(10);
            let used = hit.last_used.or(hit.modified.map(|m| m - 30 * 86_400)).unwrap_or(0);
            let days = (now - used).max(0) as f64 / 86_400.;
            let recency = (120. * 0.5f64.powf(days / 14.)) as u32;
            Some((base + recency, hit))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.into_iter().take(MAX_RESULTS).map(|(score, hit)| item(&hit.path, &hit.content_type, score)).collect()
}

fn item(path: &Path, content_type: &str, score: u32) -> Item {
    let name = nfc(&path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    let parent = path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let home = dirs::home_dir().map(|h| h.to_string_lossy().into_owned()).unwrap_or_default();
    let parent = match parent.strip_prefix(&home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => parent,
    };
    Item {
        title: name,
        subtitle: nfc(&parent),
        score,
        action: Action::Open(path.to_path_buf()),
        icon: Some(Icon::FileType(icon_key(path, content_type))),
        tier: Tier::Files,
    }
}

/// One icon per kind of file: its extension, or "folder". From Spotlight's
/// type and the name only: touching files in Documents, Desktop or Downloads
/// would make macOS ask the user for folder access.
fn icon_key(path: &Path, content_type: &str) -> String {
    if content_type == "public.folder" || (content_type.is_empty() && path.extension().is_none()) {
        return "folder".into();
    }
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_else(|| "file".into())
}

/// Search (blocking; run it off the main thread). Stops an older search.
pub fn search(query: &str) -> Vec<Item> {
    let Some(spotlight) = spotlight_query(query) else { return vec![] };
    let root = root();
    let t = std::time::Instant::now();
    // mdfind's output is in no particular order, and a short query can match
    // tens of thousands of files, so the first lines are an arbitrary slice.
    // Ask first for files used in the last 30 days (what is most likely
    // wanted), then fill up from everything.
    let recent = format!("({spotlight}) && kMDItemLastUsedDate >= $time.today(-30)");
    let mut hits = run_mdfind(&recent, &root, MAX_LINES / 2);
    let more = run_mdfind(&spotlight, &root, MAX_LINES);
    for hit in more {
        if !hits.iter().any(|h| h.path == hit.path) {
            hits.push(hit);
        }
    }
    let found = hits.len();
    let items = rank(hits, query);
    // Counts only: file names stay out of the log.
    crate::log!("files: {found} found, {} shown in {} ms", items.len(), t.elapsed().as_millis());
    for item in &items {
        if let Some(Icon::FileType(key)) = &item.icon {
            crate::icons::ensure_type(key);
        }
    }
    items
}

/// One mdfind run, at most `limit` lines, outside the skipped folders.
fn run_mdfind(query: &str, root: &Path, limit: usize) -> Vec<Hit> {
    let mut cmd = std::process::Command::new("/usr/bin/mdfind");
    cmd.arg("-onlyin").arg(root).arg(query);
    for attr in ATTRS {
        cmd.arg("-attr").arg(attr);
    }
    let Ok(mut child) = cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn() else {
        return vec![];
    };
    if let Ok(mut running) = RUNNING.lock() {
        if let Some(old) = running.replace(child.id()) {
            unsafe { libc::kill(old as i32, libc::SIGTERM) };
        }
    }
    let mut hits = Vec::new();
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok).take(limit) {
            if let Some(hit) = parse_line(&line) {
                if !skipped(&hit.path, root) {
                    hits.push(hit);
                }
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    if let Ok(mut running) = RUNNING.lock() {
        if *running == Some(child.id()) {
            *running = None;
        }
    }
    hits
}

/// Stop a running search (the panel closed).
pub fn cancel() {
    if let Ok(mut running) = RUNNING.lock() {
        if let Some(pid) = running.take() {
            unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        }
    }
}

/// A recently opened file for the empty-query list (from its usage key).
pub fn recent_item(key: &str) -> Option<Item> {
    let path = Path::new(key.strip_prefix("open:")?);
    // Not checked for existence: that would touch protected folders (see
    // icon_key). A file since deleted just fails to open.
    if path.extension().is_some_and(|e| e == "app") {
        return None;
    }
    let item = item(path, "", 0);
    if let Some(Icon::FileType(key)) = &item.icon {
        crate::icons::ensure_type(key);
    }
    Some(item)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_forms() {
        assert_eq!(spotlight_query("a"), None);
        let q = spotlight_query("quart report").unwrap();
        assert!(q.contains(r#"kMDItemDisplayName == "quart*"cdw && kMDItemDisplayName == "report*"cdw"#), "{q}");
        let k = spotlight_query("보고 draft").unwrap();
        assert!(k.contains(r#"kMDItemDisplayName == "*보고*"c"#), "{k}");
        assert!(spotlight_query(r#"a"b*"#).unwrap().contains(r#"a\"b\*"#));
    }

    #[test]
    fn parses_mdfind_lines() {
        let line = "/Users/x/My Docs/보고서 초안.txt   kMDItemLastUsedDate = (null)   kMDItemContentType = public.plain-text   kMDItemFSContentChangeDate = 2026-11-30 12:14:06 +0000";
        let hit = parse_line(line).unwrap();
        assert_eq!(hit.path, PathBuf::from("/Users/x/My Docs/보고서 초안.txt"));
        assert_eq!(hit.content_type, "public.plain-text");
        assert_eq!(hit.last_used, None);
        assert_eq!(hit.modified, Some(1796040846));
        assert!(parse_line("garbage").is_none());
    }

    #[test]
    fn skips_noise() {
        let root = Path::new("/Users/x");
        assert!(skipped(Path::new("/Users/x/Library/Caches/a.txt"), root));
        assert!(skipped(Path::new("/Users/x/.config/a.txt"), root));
        assert!(skipped(Path::new("/Users/x/p/node_modules/a/readme.md"), root));
        assert!(skipped(Path::new("/Users/x/p/target/debug/a"), root));
        assert!(skipped(Path::new("/Users/x/Foo.app/Contents/x.plist"), root));
        assert!(!skipped(Path::new("/Users/x/Documents/report.pdf"), root));
        assert!(!skipped(Path::new("/Users/x/Library/Mobile Documents/com~apple~CloudDocs/a.pdf"), root));
        assert!(!skipped(Path::new("/Users/x/Library/CloudStorage/Dropbox/a.pdf"), root));
        assert!(!skipped(Path::new("/Users/x/Documents/target"), root));
        assert!(skipped(Path::new("/elsewhere/a"), root));
    }

    #[test]
    fn recent_use_ranks_higher() {
        let now = now();
        let hit = |name: &str, used: Option<i64>| Hit {
            path: PathBuf::from(format!("/Users/x/{name}")),
            content_type: "public.plain-text".into(),
            last_used: used,
            modified: None,
        };
        let items = rank(
            vec![hit("report old.txt", Some(now - 200 * 86_400)), hit("report new.txt", Some(now - 3600))],
            "report",
        );
        assert_eq!(items[0].title, "report new.txt");
        assert_eq!(items[0].subtitle, "/Users/x");
    }
}

#[cfg(test)]
mod live_tests {
    /// Needs CHARLOTTE_FILES_ROOT pointing at an indexed folder of test files.
    #[test]
    #[ignore]
    fn search_test_root() {
        for q in ["report", "보고"] {
            let items = super::search(q);
            eprintln!("{q}: {:?}", items.iter().map(|i| (&i.title, i.tier)).collect::<Vec<_>>());
        }
    }
}
