//! App icons for the result list: what Finder shows (NSWorkspace
//! iconForFile), drawn at 64 pt @2x into a PNG. They are made on a worker
//! thread at launch and kept in memory, and on disk under
//! `~/Library/Caches/charlotte/icons` (keyed by path and modification time),
//! so later launches only read files.

use gpui::{Image, ImageFormat};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const POINTS: f64 = 64.;

fn cache() -> &'static Mutex<HashMap<PathBuf, Arc<Image>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<Image>>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn type_cache() -> &'static Mutex<HashMap<String, Arc<Image>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Image>>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// The icon for a kind of file ("pdf", "folder"), if made.
pub fn get_type(key: &str) -> Option<Arc<Image>> {
    type_cache().lock().ok()?.get(key).cloned()
}

/// Make the icon for a kind of file if it isn't made yet (blocking; call it
/// off the main thread). One icon per extension, not per file: no file is
/// read for its icon.
pub fn ensure_type(key: &str) {
    if type_cache().lock().is_ok_and(|c| c.contains_key(key)) {
        return;
    }
    if let Some(png) = render_type_png(key) {
        if let Ok(mut cache) = type_cache().lock() {
            cache.insert(key.to_string(), Arc::new(Image::from_bytes(ImageFormat::Png, png)));
        }
    }
}

/// The icon for an app, if it has been made yet.
pub fn get(path: &Path) -> Option<Arc<Image>> {
    cache().lock().ok()?.get(path).cloned()
}

fn disk_path(path: &Path) -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    modified.hash(&mut h);
    Some(dirs::home_dir()?.join(format!("Library/Caches/charlotte/icons/{:016x}.png", h.finish())))
}

/// Make (or read) the icons for these apps on a worker thread.
pub fn prefetch(paths: Vec<PathBuf>) {
    std::thread::spawn(move || {
        let t = std::time::Instant::now();
        let (mut made, mut read) = (0, 0);
        for path in paths {
            let disk = disk_path(&path);
            let png = match disk.as_ref().and_then(|d| std::fs::read(d).ok()) {
                Some(png) => {
                    read += 1;
                    png
                }
                None => {
                    let Some(png) = render_png(&path) else { continue };
                    made += 1;
                    if let Some(d) = &disk {
                        if let Some(dir) = d.parent() {
                            let _ = std::fs::create_dir_all(dir);
                        }
                        let _ = std::fs::write(d, &png);
                    }
                    png
                }
            };
            if let Ok(mut cache) = cache().lock() {
                cache.insert(path, Arc::new(Image::from_bytes(ImageFormat::Png, png)));
            }
        }
        crate::log!("icons: {made} made, {read} from cache in {} ms", t.elapsed().as_millis());
    });
}

/// Finder's icon for a kind of file (an extension, or "folder").
#[cfg(target_os = "macos")]
fn render_type_png(key: &str) -> Option<Vec<u8>> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSString;
    // "public.folder" is a type the deprecated iconForFileType: still knows.
    let ty = if key == "folder" { "public.folder".to_string() } else { key.to_string() };
    #[allow(deprecated)]
    let image = NSWorkspace::sharedWorkspace().iconForFileType(&NSString::from_str(&ty));
    draw_png(&image)
}

#[cfg(not(target_os = "macos"))]
fn render_type_png(_: &str) -> Option<Vec<u8>> {
    None
}

/// Finder's icon for `path` as a 128 px PNG.
#[cfg(target_os = "macos")]
fn render_png(path: &Path) -> Option<Vec<u8>> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSString;
    let image = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(&path.to_string_lossy()));
    draw_png(&image)
}

/// An NSImage drawn at 64 pt @2x into a PNG.
#[cfg(target_os = "macos")]
fn draw_png(image: &objc2_app_kit::NSImage) -> Option<Vec<u8>> {
    draw_png_sized(image, POINTS)
}

/// An NSImage drawn into a `points` square (@2x) PNG, aspect kept.
#[cfg(target_os = "macos")]
pub fn draw_png_sized(image: &objc2_app_kit::NSImage, points: f64) -> Option<Vec<u8>> {
    let pixels = (points * 2.) as isize;
    use objc2::AllocAnyThread as _;
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace, NSGraphicsContext,
    };
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize};

    objc2::rc::autoreleasepool(|_| unsafe {
        let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            pixels,
            pixels,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )?;
        rep.setSize(NSSize::new(points, points));
        // Fit, keeping the aspect ratio, centred.
        let size = image.size();
        let scale =
            if size.width > 0. && size.height > 0. { (points / size.width).min(points / size.height) } else { 1. };
        let (w, h) = (size.width * scale, size.height * scale);
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        image.drawInRect_fromRect_operation_fraction(
            NSRect::new(NSPoint::new((points - w) / 2., (points - h) / 2.), NSSize::new(w, h)),
            NSRect::ZERO,
            NSCompositingOperation::Copy,
            1.0,
        );
        context.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        let data = rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())?;
        Some(data.to_vec())
    })
}

#[cfg(not(target_os = "macos"))]
fn render_png(_: &Path) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn renders_a_png() {
        let png = super::render_png(std::path::Path::new("/System/Applications/Calculator.app")).expect("png");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        // 128 x 128 in the IHDR chunk.
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 128);
        assert!(png.len() > 2000, "{} bytes: probably blank", png.len());
    }

    #[test]
    fn renders_type_icons() {
        for key in ["pdf", "folder", "txt"] {
            let png = super::render_type_png(key).expect(key);
            assert!(png.len() > 2000, "{key}: {} bytes", png.len());
        }
    }
}
