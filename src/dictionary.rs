//! Definitions from macOS's Dictionary (the dictionaries enabled in
//! Dictionary.app; here Korean–English both ways). ↩ opens the word in
//! Dictionary.app.

use crate::source::{Action, Icon, Item, Tier};
use std::ffi::c_void;

#[repr(C)]
struct CFRange {
    location: isize,
    length: isize,
}

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn DCSCopyTextDefinition(dictionary: *const c_void, text: *const c_void, range: CFRange) -> *mut c_void;
}

/// The definition of `word` as one plain-text block, if any.
pub fn define(word: &str) -> Option<String> {
    use objc2::rc::Retained;
    use objc2_foundation::NSString;
    let ns = NSString::from_str(word);
    let len = word.encode_utf16().count() as isize;
    // SAFETY: NSString is toll-free bridged to CFString; the result follows
    // the Create rule (Retained::from_raw takes ownership).
    let result = unsafe {
        DCSCopyTextDefinition(std::ptr::null(), Retained::as_ptr(&ns).cast(), CFRange { location: 0, length: len })
    };
    let text: Retained<NSString> = unsafe { Retained::from_raw(result.cast())? };
    Some(text.to_string())
}

/// A word worth looking up: one or two words of letters, at least two long.
pub fn wants(query: &str) -> bool {
    let q = query.trim();
    q.chars().count() >= 2
        && q.split_whitespace().count() <= 2
        && q.chars().all(|c| c.is_alphabetic() || c == ' ' || c == '-' || c == '\'')
}

pub fn lookup(query: &str) -> Option<Item> {
    if !wants(query) {
        return None;
    }
    let word = query.trim();
    let definition = define(word)?;
    let one_line: String = definition.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = one_line.chars().take(140).collect();
    let title = if one_line.chars().count() > 140 { format!("{short}…") } else { short };
    let url = format!("dict://{}", crate::source::url_encode(word));
    Some(Item {
        title,
        subtitle: format!("Dictionary · “{word}” · ↩ opens Dictionary"),
        score: 0,
        action: Action::OpenUrl(url),
        icon: Some(Icon::Symbol("book-open".into())),
        tier: Tier::Dictionary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn which_queries() {
        assert!(wants("serendipity") && wants("사과") && wants("run out"));
        assert!(!wants("a") && !wants("24*17") && !wants("three words here") && !wants("v1.2"));
    }

    #[test]
    fn defines_a_common_word() {
        // Depends on the dictionaries enabled on this machine; any is fine.
        let item = lookup("serendipity").expect("a dictionary is enabled");
        assert!(item.title.len() > 10);
        assert!(lookup("xqzwvj").is_none());
    }
}
