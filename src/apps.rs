//! The applications source: every `.app` in the usual folders, matched by its
//! file name and by the name Finder shows (localized, e.g. 계산기 for
//! Calculator when the system language is Korean).

use crate::matcher::{nfc, Query};
use crate::source::{Action, Icon, Item, Source};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct App {
    pub path: PathBuf,
    /// What is shown: Finder's display name without ".app".
    pub name: String,
    /// Other names it can be found by (the file name when it differs).
    pub aliases: Vec<String>,
}

impl App {
    fn item(&self) -> Item {
        Item {
            tier: crate::source::Tier::Main,
            title: self.name.clone(),
            subtitle: self.path.to_string_lossy().into_owned(),
            score: 0,
            action: Action::Open(self.path.clone()),
            icon: Some(Icon::App(self.path.clone())),
        }
    }
}

pub struct Apps {
    apps: Vec<App>,
}

/// Where apps live. Folders inside them (Utilities, vendor folders) are
/// searched too, but never the inside of an `.app`.
pub fn roots() -> Vec<PathBuf> {
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Library/CoreServices/Applications"),
        // Safari and friends live in the Safari cryptex on recent macOS;
        // /Applications/Safari.app is a link there.
        PathBuf::from("/System/Cryptexes/App/System/Applications"),
    ];
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join("Applications"));
    }
    roots
}

const MAX_DEPTH: usize = 3;

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_app = path.extension().is_some_and(|e| e == "app");
        if is_app {
            out.push(path);
        } else if depth < MAX_DEPTH && entry.file_type().is_ok_and(|t| t.is_dir()) {
            walk(&path, depth + 1, out);
        }
    }
}

/// The app folders and their modification times, hashed: adding, removing
/// or replacing an app changes its folder's time. Cheap (no app is opened),
/// so it can be checked every few seconds.
pub fn fingerprint() -> u64 {
    use std::hash::{Hash, Hasher};
    fn visit(dir: &Path, depth: usize, h: &mut std::collections::hash_map::DefaultHasher) {
        let Ok(meta) = std::fs::metadata(dir) else { return };
        dir.hash(h);
        meta.modified().ok().hash(h);
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if depth < MAX_DEPTH
                && path.extension().is_none_or(|e| e != "app")
                && entry.file_type().is_ok_and(|t| t.is_dir())
            {
                visit(&path, depth + 1, h);
            }
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for root in roots() {
        visit(&root, 0, &mut h);
    }
    h.finish()
}

fn file_stem(path: &Path) -> String {
    nfc(&path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
}

/// The name to show and the other names to match, from Spotlight's metadata:
/// the localized display name (계산기 for Calculator on a Korean system) and
/// its alternate names (사파리 and "browser" for Safari). Falls back to
/// Finder's display name when Spotlight has nothing (indexing off).
#[cfg(target_os = "macos")]
fn names(path: &Path) -> (Option<String>, Vec<String>) {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSArray, NSFileManager, NSString};
    use std::ffi::c_void;

    #[link(name = "CoreServices", kind = "framework")]
    extern "C" {
        fn MDItemCreate(allocator: *const c_void, path: *const c_void) -> *mut c_void;
        fn MDItemCopyAttribute(item: *mut c_void, name: *const c_void) -> *mut AnyObject;
        static kMDItemDisplayName: *const c_void;
        static kMDItemAlternateNames: *const c_void;
    }
    extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    let clean = |s: String| {
        let s = nfc(&s);
        let s = s.strip_suffix(".app").map(str::to_string).unwrap_or(s);
        (!s.is_empty()).then_some(s)
    };
    let ns_path = NSString::from_str(&path.to_string_lossy());
    let mut display = None;
    let mut alternates = Vec::new();
    // SAFETY: NSString is toll-free bridged to CFString; MDItemCopyAttribute
    // follows the Create rule, so its result is owned (Retained::from_raw).
    unsafe {
        let item = MDItemCreate(std::ptr::null(), Retained::as_ptr(&ns_path).cast());
        if !item.is_null() {
            if let Some(obj) = Retained::from_raw(MDItemCopyAttribute(item, kMDItemDisplayName)) {
                if let Ok(s) = obj.downcast::<NSString>() {
                    display = clean(s.to_string());
                }
            }
            if let Some(obj) = Retained::from_raw(MDItemCopyAttribute(item, kMDItemAlternateNames)) {
                if let Ok(list) = obj.downcast::<NSArray>() {
                    for any in list.iter() {
                        if let Ok(s) = any.downcast::<NSString>() {
                            alternates.extend(clean(s.to_string()));
                        }
                    }
                }
            }
            CFRelease(item);
        }
    }
    if display.is_none() {
        display = clean(NSFileManager::defaultManager().displayNameAtPath(&ns_path).to_string());
    }
    (display, alternates)
}

#[cfg(not(target_os = "macos"))]
fn names(_: &Path) -> (Option<String>, Vec<String>) {
    (None, vec![])
}

impl Apps {
    pub fn scan() -> Self {
        let mut paths = Vec::new();
        for root in roots() {
            walk(&root, 0, &mut paths);
        }
        // Finder lives among the system's core services, not in an apps folder.
        let finder = PathBuf::from("/System/Library/CoreServices/Finder.app");
        if finder.exists() {
            paths.push(finder);
        }
        // The same app reached twice (a link, or the cryptex and /Applications).
        let mut seen = HashSet::new();
        let mut apps = Vec::new();
        for path in paths {
            let key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen.insert(key) {
                continue;
            }
            let stem = file_stem(&path);
            let (display, alternates) = names(&path);
            let name = display.unwrap_or_else(|| stem.clone());
            let mut aliases: Vec<String> = Vec::new();
            for alias in std::iter::once(stem).chain(alternates) {
                if alias != name && !aliases.contains(&alias) {
                    aliases.push(alias);
                }
            }
            apps.push(App { path, name, aliases });
        }
        apps.sort_by(|a, b| a.name.cmp(&b.name));
        Self { apps }
    }

    pub fn all(&self) -> &[App] {
        &self.apps
    }
}

impl Source for Apps {
    fn query(&self, query: &str) -> Vec<Item> {
        let mut q = Query::new(query);
        if q.is_empty() {
            return vec![];
        }
        self.apps
            .iter()
            .filter_map(|app| {
                let score = std::iter::once(&app.name).chain(app.aliases.iter()).filter_map(|n| q.score(n)).max()?;
                Some(Item { score, ..app.item() })
            })
            .collect()
    }

    fn item(&self, key: &str) -> Option<Item> {
        let path = key.strip_prefix("open:")?;
        self.apps.iter().find(|a| a.path.as_os_str() == path).map(App::item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find<'a>(apps: &'a Apps, file: &str) -> Option<&'a App> {
        apps.all().iter().find(|a| a.path.file_name().is_some_and(|f| f == file))
    }

    #[test]
    fn index_covers_the_usual_places() {
        let apps = Apps::scan();
        assert!(apps.all().len() > 20, "only {} apps", apps.all().len());
        for file in ["Safari.app", "Calculator.app", "Terminal.app", "Finder.app"] {
            assert!(find(&apps, file).is_some(), "{file} missing");
        }
        // Terminal is in /System/Applications/Utilities: one folder down.
        assert!(find(&apps, "Terminal.app").unwrap().path.to_string_lossy().contains("Utilities"));
        // Nothing from inside a bundle.
        assert!(apps.all().iter().all(|a| !a.path.to_string_lossy().contains(".app/")));
    }

    #[test]
    fn found_by_file_name_and_shown_first() {
        let apps = Apps::scan();
        let hits = crate::source::search(
            &[std::sync::Arc::new(apps) as std::sync::Arc<dyn Source>],
            "safari",
            5,
            &Default::default(),
        );
        assert!(hits[0].subtitle.ends_with("Safari.app"), "{:?}", hits[0]);
        let apps = Apps::scan();
        let hits = crate::source::search(
            &[std::sync::Arc::new(apps) as std::sync::Arc<dyn Source>],
            "calculator",
            5,
            &Default::default(),
        );
        assert!(hits[0].subtitle.ends_with("Calculator.app"), "{:?}", hits[0]);
    }

    #[test]
    fn found_by_localized_and_alternate_names() {
        let sources = [std::sync::Arc::new(Apps::scan()) as std::sync::Arc<dyn Source>];
        // English name on any system, Korean via Spotlight's alternate names
        // on an English one or its display name on a Korean one.
        for (query, file) in [("계산기", "Calculator.app"), ("사파리", "Safari.app"), ("browser", "Safari.app")] {
            let hits = crate::source::search(&sources, query, 3, &Default::default());
            assert!(hits.first().is_some_and(|h| h.subtitle.ends_with(file)), "{query}: {hits:?}");
        }
    }

    #[test]
    fn scan_is_fast() {
        let t = std::time::Instant::now();
        let apps = Apps::scan();
        let ms = t.elapsed().as_millis();
        eprintln!("scanned {} apps in {ms} ms", apps.all().len());
        assert!(ms < 2000);
    }
}

#[cfg(test)]
mod print {
    #[test]
    #[ignore]
    fn print_names() {
        for a in super::Apps::scan().all() {
            println!("{} | {:?} | {}", a.name, a.aliases, a.path.display());
        }
    }
}
