//! Clipboard history, kept small in memory.
//!
//! In memory there is only an index: per entry its kind, a short preview,
//! size, source app and time (a few hundred bytes). Full text and images live
//! on disk under `~/Library/Application Support/charlotte/clipboard/`. Images
//! are stored as PNG with a 256 px thumbnail; the list shows only the
//! thumbnail, so a large screenshot never sits decoded in memory.
//!
//! Not recorded:
//! - Anything marked concealed or transient (the nspasteboard.org markers that
//!   password managers, lisette included, set).
//! - charlotte's own writes: its ⌘C fallback when reading a selection, and
//!   putting the clipboard back afterwards.
//! - Apps in `clipboard_ignore_apps`.
//!
//! The pasteboard is checked twice a second (its change count is one cheap
//! call). The history keeps `clipboard_max` entries for `clipboard_days` days.

use crate::matcher::nfc;
use crate::source::{Action, Icon, Item, Tier};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Text,
    Image,
    /// File paths (copied in Finder), one per line in the text file.
    Files,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub kind: Kind,
    /// The first 200 characters, on one line (images: their size).
    pub preview: String,
    /// Characters (text) or bytes (image).
    pub size: usize,
    /// The app that was frontmost when it was copied.
    pub app: Option<String>,
    /// Unix seconds; updated when copied again or pasted from history.
    pub time: u64,
    /// FNV-1a of the content, to merge duplicates.
    pub hash: u64,
    /// Image width and height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dims: Option<(u32, u32)>,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3))
}

pub struct Store {
    dir: PathBuf,
    entries: Arc<RwLock<Vec<Entry>>>,
    /// Limits, changeable while running (Settings).
    max: std::sync::atomic::AtomicUsize,
    days: std::sync::atomic::AtomicU64,
}

const PREVIEW_CHARS: usize = 200;
/// Larger images aren't kept (an uncompressed TIFF of a 5K screen is ~60 MB).
const MAX_IMAGE_BYTES: usize = 64 << 20;
/// Larger text is kept, but only its first part.
const MAX_TEXT_BYTES: usize = 4 << 20;

impl Store {
    pub fn open(max: usize, days: u64) -> Self {
        let dir = crate::config::dir().join("clipboard");
        Self::open_in(dir, max, days)
    }

    fn open_in(dir: PathBuf, max: usize, days: u64) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        let entries: Vec<Entry> = std::fs::read(dir.join("index.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let store = Self {
            dir,
            entries: Arc::new(RwLock::new(entries)),
            max: std::sync::atomic::AtomicUsize::new(max),
            days: std::sync::atomic::AtomicU64::new(days),
        };
        store.prune();
        store
    }

    /// New limits from Settings; entries past them go at once.
    pub fn set_limits(&self, max: usize, days: u64) {
        use std::sync::atomic::Ordering::Relaxed;
        if self.max.swap(max.max(1), Relaxed) != max.max(1) || self.days.swap(days.max(1), Relaxed) != days.max(1) {
            self.prune();
            self.save_index();
        }
    }

    pub fn shared(&self) -> Arc<RwLock<Vec<Entry>>> {
        self.entries.clone()
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.entries.read().map(|e| e.clone()).unwrap_or_default()
    }

    fn file(&self, id: &str, ext: &str) -> PathBuf {
        self.dir.join(format!("{id}.{ext}"))
    }

    fn save_index(&self) {
        let Ok(entries) = self.entries.read() else { return };
        if let Ok(bytes) = serde_json::to_vec(&*entries) {
            let tmp = self.dir.join("index.json.tmp");
            if std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, self.dir.join("index.json"))).is_err() {
                crate::log!("clipboard: could not save the index");
            }
        }
    }

    /// Put an entry first: an existing one with the same content moves up.
    fn insert(&self, mut entry: Entry, write: impl FnOnce(&Self, &str) -> std::io::Result<()>) {
        {
            let Ok(mut entries) = self.entries.write() else { return };
            if let Some(i) = entries.iter().position(|e| e.hash == entry.hash && e.kind == entry.kind) {
                let mut existing = entries.remove(i);
                existing.time = entry.time;
                existing.app = entry.app.take().or(existing.app);
                entries.insert(0, existing);
                drop(entries);
                self.save_index();
                return;
            }
        }
        if let Err(e) = write(self, &entry.id) {
            crate::log!("clipboard: could not store an entry: {e}");
            return;
        }
        if let Ok(mut entries) = self.entries.write() {
            entries.insert(0, entry);
        }
        self.prune();
        self.save_index();
    }

    pub fn add_text(&self, text: &str, app: Option<String>) {
        let text = if text.len() > MAX_TEXT_BYTES {
            let mut end = MAX_TEXT_BYTES;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            &text[..end]
        } else {
            text
        };
        if text.trim().is_empty() {
            return;
        }
        let preview: String =
            nfc(&text.split_whitespace().collect::<Vec<_>>().join(" ")).chars().take(PREVIEW_CHARS).collect();
        let entry = Entry {
            id: uuid::Uuid::new_v4().simple().to_string(),
            kind: Kind::Text,
            preview,
            size: text.chars().count(),
            app,
            time: now(),
            hash: fnv(text.as_bytes()),
            dims: None,
        };
        let content = text.to_string();
        self.insert(entry, move |store, id| std::fs::write(store.file(id, "txt"), content));
    }

    pub fn add_files(&self, paths: &[String], app: Option<String>) {
        if paths.is_empty() {
            return;
        }
        let joined = paths.join("\n");
        let names: Vec<String> = paths
            .iter()
            .map(|p| {
                nfc(&std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
            })
            .collect();
        let entry = Entry {
            id: uuid::Uuid::new_v4().simple().to_string(),
            kind: Kind::Files,
            preview: names.join(", ").chars().take(PREVIEW_CHARS).collect(),
            size: paths.len(),
            app,
            time: now(),
            hash: fnv(joined.as_bytes()),
            dims: None,
        };
        self.insert(entry, move |store, id| std::fs::write(store.file(id, "txt"), joined));
    }

    /// An image the helper process already stored as `<id>.png` and
    /// `<id>.thumb.png`.
    pub fn add_stored_image(&self, saved: SavedImage, app: Option<String>) {
        let entry = Entry {
            id: saved.id.clone(),
            kind: Kind::Image,
            preview: format!("Image, {} × {}", saved.width, saved.height),
            size: saved.bytes,
            app,
            time: now(),
            hash: saved.hash,
            dims: Some((saved.width, saved.height)),
        };
        // A duplicate moves the old entry up; the new files aren't needed.
        let duplicate = self.entries().iter().any(|e| e.kind == Kind::Image && e.hash == saved.hash);
        if duplicate {
            for ext in ["png", "thumb.png"] {
                let _ = std::fs::remove_file(self.file(&saved.id, ext));
            }
        }
        self.insert(entry, |_, _| Ok(()));
    }

    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    pub fn text(&self, id: &str) -> Option<String> {
        std::fs::read_to_string(self.file(id, "txt")).ok()
    }

    pub fn image(&self, id: &str) -> Option<Vec<u8>> {
        std::fs::read(self.file(id, "png")).ok()
    }

    pub fn thumbnail_path(&self, id: &str) -> PathBuf {
        self.file(id, "thumb.png")
    }

    /// Mark an entry as just used (it moves to the top).
    pub fn touch(&self, id: &str) {
        if let Ok(mut entries) = self.entries.write() {
            if let Some(i) = entries.iter().position(|e| e.id == id) {
                let mut e = entries.remove(i);
                e.time = now();
                entries.insert(0, e);
            }
        }
        self.save_index();
    }

    pub fn delete(&self, id: &str) {
        if let Ok(mut entries) = self.entries.write() {
            entries.retain(|e| e.id != id);
        }
        for ext in ["txt", "png", "thumb.png"] {
            let _ = std::fs::remove_file(self.file(id, ext));
        }
        self.save_index();
    }

    pub fn clear(&self) {
        let ids: Vec<String> = self.entries().into_iter().map(|e| e.id).collect();
        for id in ids {
            self.delete(&id);
        }
    }

    /// Drop entries past the count or the age limit (and their files).
    fn prune(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        let (max, days) = (self.max.load(Relaxed), self.days.load(Relaxed));
        let cutoff = now().saturating_sub(days * 86_400);
        let gone: Vec<String> = {
            let Ok(entries) = self.entries.read() else { return };
            entries
                .iter()
                .enumerate()
                .filter(|(i, e)| *i >= max || e.time < cutoff)
                .map(|(_, e)| e.id.clone())
                .collect()
        };
        if gone.is_empty() {
            return;
        }
        if let Ok(mut entries) = self.entries.write() {
            entries.retain(|e| !gone.contains(&e.id));
        }
        for id in &gone {
            for ext in ["txt", "png", "thumb.png"] {
                let _ = std::fs::remove_file(self.file(id, ext));
            }
        }
    }
}

/// A thumbnail's file (for the list), by entry id.
pub fn thumbnail_path(id: &str) -> PathBuf {
    crate::config::dir().join("clipboard").join(format!("{id}.thumb.png"))
}

/// "3 min ago", "yesterday", …
pub fn ago(time: u64) -> String {
    let secs = now().saturating_sub(time);
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        86_400..=172_799 => "yesterday".into(),
        _ => format!("{} days ago", secs / 86_400),
    }
}

/// The history as list rows, filtered by `query` (preview text and app).
pub fn items(entries: &[Entry], query: &str) -> Vec<Item> {
    let needle = nfc(query.trim()).to_lowercase();
    entries
        .iter()
        .filter(|e| {
            needle.is_empty()
                || e.preview.to_lowercase().contains(&needle)
                || e.app.as_ref().is_some_and(|a| a.to_lowercase().contains(&needle))
        })
        .map(|e| {
            let what = match e.kind {
                Kind::Text => format!("{} chars", e.size),
                Kind::Image => format!("{} KB", e.size / 1024),
                Kind::Files if e.size == 1 => "1 file".into(),
                Kind::Files => format!("{} files", e.size),
            };
            let from = e.app.as_ref().map(|a| format!("{a} · ")).unwrap_or_default();
            Item {
                title: e.preview.clone(),
                subtitle: format!("{from}{} · {what}", ago(e.time)),
                score: 0,
                action: Action::Clip(e.id.clone()),
                icon: Some(match e.kind {
                    Kind::Image => Icon::Thumbnail(e.id.clone()),
                    Kind::Files => Icon::Symbol("files".into()),
                    Kind::Text => Icon::Symbol("clipboard".into()),
                }),
                tier: Tier::Main,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(name: &str, max: usize) -> (Store, PathBuf) {
        let dir = std::env::temp_dir().join(format!("charlotte-clip-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (Store::open_in(dir.clone(), max, 30), dir)
    }

    #[test]
    fn text_is_kept_on_disk_and_deduplicated() {
        let (s, dir) = store("text", 10);
        s.add_text("hello\nworld", Some("Notes".into()));
        s.add_text("second", None);
        s.add_text("hello\nworld", Some("Safari".into()));
        let entries = s.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].preview, "hello world");
        assert_eq!(entries[0].app.as_deref(), Some("Safari"));
        assert_eq!(s.text(&entries[0].id).as_deref(), Some("hello\nworld"));
        // Reopened from disk.
        let again = Store::open_in(dir.clone(), 10, 30);
        assert_eq!(again.entries().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn limits_and_delete() {
        let (s, dir) = store("limits", 3);
        for i in 0..5 {
            s.add_text(&format!("entry {i}"), None);
        }
        let entries = s.entries();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].preview, "entry 4");
        // The pruned ones' files are gone too.
        assert_eq!(
            std::fs::read_dir(&dir)
                .unwrap()
                .filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "txt"))
                .count(),
            3
        );
        s.delete(&entries[0].id);
        assert_eq!(s.entries().len(), 2);
        s.clear();
        assert!(s.entries().is_empty());
        s.add_text("   ", None);
        assert!(s.entries().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rows_filter_by_text_and_app() {
        let (s, dir) = store("rows", 10);
        s.add_text("meeting notes", Some("Notes".into()));
        s.add_text("https://example.com", Some("Safari".into()));
        let entries = s.entries();
        assert_eq!(items(&entries, "").len(), 2);
        assert_eq!(items(&entries, "safari")[0].title, "https://example.com");
        assert_eq!(items(&entries, "meet").len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// What the helper process reports on stdout (one JSON line).
#[derive(Debug, Serialize, Deserialize)]
pub struct SavedImage {
    pub id: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub hash: u64,
}

/// The helper (`charlotte --clip-image <change count> <dir>`): read the
/// image on the pasteboard, if it is still the one the watcher saw, convert
/// it, write `<id>.png` and `<id>.thumb.png` into `dir`, print a SavedImage.
/// Its memory goes back to the system when it exits: a large image costs
/// the long-running app nothing.
#[cfg(target_os = "macos")]
pub fn save_image_child(args: &[String]) -> i32 {
    use objc2_foundation::NSString;
    let (Some(expected), Some(dir)) = (args.first().and_then(|c| c.parse::<isize>().ok()), args.get(1)) else {
        return 2;
    };
    let pasteboard = watched();
    if pasteboard.changeCount() != expected {
        return 3; // Changed again meanwhile.
    }
    let data = ["public.png", "public.tiff"].iter().find_map(|t| pasteboard.dataForType(&NSString::from_str(t)));
    let Some(data) = data else { return 4 };
    if data.length() > MAX_IMAGE_BYTES {
        eprintln!("image too large");
        return 5;
    }
    let bytes = data.to_vec();
    drop(data);
    let Some((png, thumb, (width, height))) = convert_image(&bytes) else { return 6 };
    let id = uuid::Uuid::new_v4().simple().to_string();
    let dir = PathBuf::from(dir);
    let ok = std::fs::write(dir.join(format!("{id}.png")), &png).is_ok()
        && std::fs::write(dir.join(format!("{id}.thumb.png")), &thumb).is_ok();
    if !ok {
        return 7;
    }
    let saved = SavedImage { id, width, height, bytes: png.len(), hash: fnv(&png) };
    println!("{}", serde_json::to_string(&saved).unwrap_or_default());
    0
}

/// Run the helper for the image the watcher just saw (blocking; call it off
/// the main thread).
pub fn save_image(expected: isize, dir: &std::path::Path) -> Option<SavedImage> {
    let exe = std::env::current_exe().ok()?;
    let out = std::process::Command::new(exe)
        .arg("--clip-image")
        .arg(expected.to_string())
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        crate::log!("clipboard: image not kept (helper exit {:?})", out.status.code());
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

// ---- Watching the pasteboard (main thread) --------------------------------

use std::sync::atomic::{AtomicUsize, Ordering};

/// While above zero, pasteboard changes are charlotte's own (reading a
/// selection with ⌘C and putting the clipboard back, pasting a result):
/// they are skipped, not recorded.
static QUIET: AtomicUsize = AtomicUsize::new(0);

/// Hold while charlotte borrows the pasteboard; drop when done.
pub struct Quiet;

impl Quiet {
    pub fn start() -> Self {
        QUIET.fetch_add(1, Ordering::SeqCst);
        Quiet
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        QUIET.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn is_quiet() -> bool {
    QUIET.load(Ordering::SeqCst) > 0
}

/// Types that mean "don't keep this" (nspasteboard.org; 1Password's own).
const SKIP_TYPES: [&str; 4] = [
    "org.nspasteboard.ConcealedType",
    "org.nspasteboard.TransientType",
    "org.nspasteboard.AutoGeneratedType",
    "com.agilebits.onepassword",
];

/// What the pasteboard holds now, read on the main thread.
pub enum Copied {
    Text(String),
    Files(Vec<String>),
    /// An image: a helper process reads and stores it (see `save_image_child`),
    /// so its data never enters this process.
    Image,
    Skip(&'static str),
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The pasteboard to watch: the general one, or a private named one
/// (CHARLOTTE_PASTEBOARD) so tests never touch the user's clipboard.
#[cfg(target_os = "macos")]
fn watched() -> objc2::rc::Retained<objc2_app_kit::NSPasteboard> {
    use objc2_app_kit::NSPasteboard;
    match std::env::var("CHARLOTTE_PASTEBOARD") {
        Ok(name) => NSPasteboard::pasteboardWithName(&objc2_foundation::NSString::from_str(&name)),
        Err(_) => NSPasteboard::generalPasteboard(),
    }
}

/// The watched pasteboard's change count.
pub fn change_count() -> isize {
    watched().changeCount()
}

/// Read what was copied. In its own autorelease pool: the main thread's task
/// loop drains none, and a 50 MB image's NSData would otherwise stay around.
#[cfg(target_os = "macos")]
pub fn read_pasteboard(ignore_apps: &[String]) -> Copied {
    objc2::rc::autoreleasepool(|_| read_pasteboard_inner(ignore_apps))
}

#[cfg(target_os = "macos")]
fn read_pasteboard_inner(ignore_apps: &[String]) -> Copied {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSString;
    let pasteboard = watched();
    let types: Vec<String> = pasteboard.types().map(|t| t.iter().map(|s| s.to_string()).collect()).unwrap_or_default();
    if types.iter().any(|t| SKIP_TYPES.contains(&t.as_str())) {
        return Copied::Skip("concealed or transient");
    }
    let front = NSWorkspace::sharedWorkspace().frontmostApplication();
    if let Some(id) = front.and_then(|a| a.bundleIdentifier()).map(|s| s.to_string()) {
        if ignore_apps.iter().any(|a| a == &id) {
            return Copied::Skip("ignored app");
        }
    }
    let has = |t: &str| types.iter().any(|x| x == t);
    if has("public.file-url") {
        let mut paths = Vec::new();
        if let Some(items) = pasteboard.pasteboardItems() {
            for item in items.iter() {
                if let Some(url) = item.stringForType(&NSString::from_str("public.file-url")) {
                    let url = url.to_string();
                    if let Some(path) = url.strip_prefix("file://") {
                        paths.push(percent_decode(path).trim_end_matches('/').to_string());
                    }
                }
            }
        }
        if !paths.is_empty() {
            return Copied::Files(paths);
        }
    }
    let text_type = "public.utf8-plain-text";
    if !has(text_type) && (has("public.png") || has("public.tiff")) {
        return Copied::Image;
    }
    match pasteboard.stringForType(&NSString::from_str(text_type)) {
        Some(text) => Copied::Text(text.to_string()),
        None => Copied::Skip("nothing kept"),
    }
}

/// Raw image data (PNG or TIFF) to (PNG, thumbnail PNG of at most 256 px,
/// pixel size). Off the main thread. A PNG is kept as it is; only TIFF is
/// re-encoded. Pure Rust: AppKit's PNG encoder (`representationUsingType`)
/// leaked about 60 MB per 48 MB image (measured 2026-11-30).
pub fn convert_image(data: &[u8]) -> Option<(Vec<u8>, Vec<u8>, (u32, u32))> {
    let is_png = data.starts_with(b"\x89PNG");
    // What the image crate can't read (AppKit's 16-bit float TIFFs, say):
    // let AppKit draw it into a plain 8-bit buffer.
    let image = match image::load_from_memory(data) {
        Ok(image) => image,
        Err(_) => image::DynamicImage::ImageRgba8(appkit_rgba(data)?),
    };
    let dims = (image.width(), image.height());
    let encode = |img: &image::DynamicImage| -> Option<Vec<u8>> {
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).ok()?;
        Some(out.into_inner())
    };
    let png = if is_png { data.to_vec() } else { encode(&image)? };
    let thumb = encode(&image.thumbnail(256, 256))?;
    Some((png, thumb, dims))
}

/// Any image AppKit reads, drawn at its pixel size into 8-bit RGBA
/// (un-premultiplied). Only drawing: no AppKit encoder.
#[cfg(target_os = "macos")]
fn appkit_rgba(data: &[u8]) -> Option<image::RgbaImage> {
    use objc2::AllocAnyThread as _;
    use objc2_app_kit::{NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage};
    use objc2_foundation::{NSData, NSPoint, NSRect, NSSize};
    objc2::rc::autoreleasepool(|_| unsafe {
        let ns = NSData::with_bytes(data);
        let source = NSBitmapImageRep::imageRepWithData(&ns)?;
        let (w, h) = (source.pixelsWide(), source.pixelsHigh());
        if w <= 0 || h <= 0 || w * h > 100_000_000 {
            return None;
        }
        let image = NSImage::initWithData(NSImage::alloc(), &ns)?;
        let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(), std::ptr::null_mut(), w, h, 8, 4, true, false, NSDeviceRGBColorSpace, 0, 0,
        )?;
        rep.setSize(NSSize::new(w as f64, h as f64));
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        image.drawInRect_fromRect_operation_fraction(
            NSRect::new(NSPoint::new(0., 0.), NSSize::new(w as f64, h as f64)),
            NSRect::ZERO,
            NSCompositingOperation::Copy,
            1.0,
        );
        context.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        let stride = rep.bytesPerRow() as usize;
        let base = rep.bitmapData();
        if base.is_null() {
            return None;
        }
        let (w, h) = (w as usize, h as usize);
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            let row = std::slice::from_raw_parts(base.add(y * stride), w * 4);
            out[y * w * 4..(y + 1) * w * 4].copy_from_slice(row);
        }
        // CoreGraphics draws premultiplied; PNG wants straight alpha.
        for px in out.chunks_exact_mut(4) {
            let a = px[3] as u32;
            if a > 0 && a < 255 {
                for c in &mut px[..3] {
                    *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        image::RgbaImage::from_raw(w as u32, h as u32, out)
    })
}

#[cfg(target_os = "macos")]
pub fn write_pasteboard_files(paths: &[String]) {
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboard, NSPasteboardWriting};
    use objc2_foundation::{NSArray, NSString, NSURL};
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    let urls: Vec<objc2::rc::Retained<ProtocolObject<dyn NSPasteboardWriting>>> =
        paths.iter().map(|p| ProtocolObject::from_retained(NSURL::fileURLWithPath(&NSString::from_str(p)))).collect();
    pasteboard.writeObjects(&NSArray::from_retained_slice(&urls));
}

#[cfg(target_os = "macos")]
pub fn write_pasteboard_png(png: &[u8]) {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::{NSData, NSString};
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    let data = NSData::with_bytes(png);
    pasteboard.setData_forType(Some(&data), &NSString::from_str("public.png"));
}

#[cfg(test)]
mod decode_tests {
    #[test]
    fn decodes_file_urls() {
        assert_eq!(super::percent_decode("/Users/x/My%20File%EB%B3%B4.txt"), "/Users/x/My File보.txt");
        assert_eq!(super::percent_decode("/a%2"), "/a%2");
    }
}

#[cfg(test)]
mod memory_tests {
    fn footprint_mb() -> f64 {
        let out =
            std::process::Command::new("/usr/bin/footprint").arg(std::process::id().to_string()).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let line = text.lines().find(|l| l.contains("phys_footprint:")).unwrap_or("").to_string();
        let mut parts = line.split_whitespace().skip(1);
        let n: f64 = parts.next().unwrap_or("0").parse().unwrap_or(0.0);
        if parts.next() == Some("GB") {
            n * 1024.0
        } else {
            n
        }
    }

    /// CHARLOTTE_TEST_TIFF: a large TIFF; converting it many times must not grow memory.
    #[test]
    #[ignore]
    fn convert_does_not_leak() {
        let path = std::env::var("CHARLOTTE_TEST_TIFF").unwrap();
        let data = std::fs::read(path).unwrap();
        eprintln!("start {:.0} MB", footprint_mb());
        for i in 0..20 {
            let r = super::convert_image(&data);
            assert!(r.is_some());
            drop(r);
            if i % 5 == 4 {
                eprintln!("after {} conversions: {:.0} MB", i + 1, footprint_mb());
            }
        }
    }
}

#[cfg(test)]
fn memory_tests_footprint() -> f64 {
    let out = std::process::Command::new("/usr/bin/footprint").arg(std::process::id().to_string()).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let line = text.lines().find(|l| l.contains("phys_footprint:")).unwrap_or("").to_string();
    let mut parts = line.split_whitespace().skip(1);
    let n: f64 = parts.next().unwrap_or("0").parse().unwrap_or(0.0);
    if parts.next() == Some("GB") {
        n * 1024.0
    } else {
        n
    }
}
