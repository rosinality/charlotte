//! Reading the selected text in the frontmost app, and pasting a result back
//! over it (ported from outil's SelectionService).
//!
//! Reading tries Accessibility first (the focused element's selected text),
//! which is instant and leaves the clipboard alone. Apps that don't expose it
//! (Chrome, Electron) get ⌘C instead, with the clipboard put back afterwards.
//! Both must happen before charlotte activates, while the app is frontmost.
//!
//! Needs Accessibility permission for charlotte (System Settings › Privacy &
//! Security › Accessibility). Granted to the signed Charlotte.app, it lasts
//! across rebuilds; a bare cargo binary is attributed to its terminal.

use objc2::rc::Retained;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeString};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSNumber, NSString};
use std::ffi::c_void;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    fn AXUIElementCreateSystemWide() -> *mut c_void;
    fn AXUIElementCopyAttributeValue(element: *mut c_void, attribute: *const c_void, value: *mut *mut c_void) -> i32;
    fn AXUIElementSetMessagingTimeout(element: *mut c_void, seconds: f32) -> i32;
    fn AXUIElementGetTypeID() -> usize;
    static kAXTrustedCheckOptionPrompt: *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceCreate(state: i32) -> *mut c_void;
    fn CGEventCreateKeyboardEvent(source: *mut c_void, key: u16, down: bool) -> *mut c_void;
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventPost(tap: u32, event: *mut c_void);
}

const KEY_C: u16 = 8;
const KEY_V: u16 = 9;
const FLAG_COMMAND: u64 = 0x0010_0000;

pub fn is_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Show macOS's prompt that leads to the Accessibility settings.
pub fn request_access() {
    unsafe {
        let key: &NSString = &*(kAXTrustedCheckOptionPrompt as *const NSString);
        let value = NSNumber::new_bool(true);
        let options = NSDictionary::from_slices(&[key], &[&*value]);
        AXIsProcessTrustedWithOptions(Retained::as_ptr(&options).cast());
    }
}

pub enum AxSelection {
    Text(String),
    Empty,
    Unsupported,
}

/// The focused element's selected text, through Accessibility.
pub fn accessibility_selection() -> AxSelection {
    unsafe {
        let system = AXUIElementCreateSystemWide();
        if system.is_null() {
            return AxSelection::Unsupported;
        }
        // A hung app must not hang charlotte.
        AXUIElementSetMessagingTimeout(system, 0.25);
        let focused_attr = NSString::from_str("AXFocusedUIElement");
        let mut focused: *mut c_void = std::ptr::null_mut();
        let ok = AXUIElementCopyAttributeValue(system, Retained::as_ptr(&focused_attr).cast(), &mut focused) == 0;
        CFRelease(system);
        if !ok || focused.is_null() {
            return AxSelection::Unsupported;
        }
        if CFGetTypeID(focused) != AXUIElementGetTypeID() {
            CFRelease(focused);
            return AxSelection::Unsupported;
        }
        let selected_attr = NSString::from_str("AXSelectedText");
        let mut selected: *mut c_void = std::ptr::null_mut();
        let ok = AXUIElementCopyAttributeValue(focused, Retained::as_ptr(&selected_attr).cast(), &mut selected) == 0;
        CFRelease(focused);
        if !ok || selected.is_null() {
            return AxSelection::Unsupported;
        }
        if CFGetTypeID(selected) != CFStringGetTypeID() {
            CFRelease(selected);
            return AxSelection::Unsupported;
        }
        // Owned (Copy rule); toll-free bridged to NSString.
        let text: Retained<NSString> = Retained::from_raw(selected.cast()).expect("non-null");
        let text = text.to_string();
        if text.is_empty() {
            AxSelection::Empty
        } else {
            AxSelection::Text(text)
        }
    }
}

fn press(key: u16, flags: u64) {
    unsafe {
        let source = CGEventSourceCreate(0); // combined session state
        for down in [true, false] {
            let event = CGEventCreateKeyboardEvent(source, key, down);
            if !event.is_null() {
                CGEventSetFlags(event, flags);
                CGEventPost(0, event); // HID event tap
                CFRelease(event);
            }
        }
        if !source.is_null() {
            CFRelease(source);
        }
    }
}

/// Everything on the general pasteboard, to put back after borrowing it.
pub struct Snapshot(Vec<Vec<(Retained<NSString>, Retained<NSData>)>>);

impl Snapshot {
    pub fn take() -> Self {
        let pasteboard = NSPasteboard::generalPasteboard();
        let mut items = Vec::new();
        if let Some(list) = pasteboard.pasteboardItems() {
            for item in list.iter() {
                let mut contents = Vec::new();
                for ty in item.types().iter() {
                    if let Some(data) = item.dataForType(&ty) {
                        contents.push((ty.clone(), data));
                    }
                }
                items.push(contents);
            }
        }
        Snapshot(items)
    }

    pub fn restore(self) {
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        let items: Vec<Retained<NSPasteboardItem>> = self
            .0
            .iter()
            .map(|contents| {
                let item = NSPasteboardItem::new();
                for (ty, data) in contents {
                    item.setData_forType(data, ty);
                }
                item
            })
            .collect();
        if !items.is_empty() {
            let objects: Vec<Retained<objc2::runtime::ProtocolObject<dyn objc2_app_kit::NSPasteboardWriting>>> =
                items.into_iter().map(objc2::runtime::ProtocolObject::from_retained).collect();
            pasteboard.writeObjects(&NSArray::from_retained_slice(&objects));
        }
    }
}

pub fn change_count() -> isize {
    NSPasteboard::generalPasteboard().changeCount()
}

pub fn clipboard_text() -> Option<String> {
    let pasteboard = NSPasteboard::generalPasteboard();
    unsafe { pasteboard.stringForType(NSPasteboardTypeString) }.map(|s| s.to_string())
}

pub fn set_clipboard_text(text: &str) {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    unsafe { pasteboard.setString_forType(&NSString::from_str(text), NSPasteboardTypeString) };
}

/// Send ⌘C to the frontmost app (the ⌘C fallback; the caller polls the
/// change count and restores the snapshot).
pub fn send_copy() {
    press(KEY_C, FLAG_COMMAND);
}

/// Send ⌘V to the frontmost app.
pub fn send_paste() {
    press(KEY_V, FLAG_COMMAND);
}
