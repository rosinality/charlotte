//! System Settings pages (Wi‑Fi, Bluetooth, 디스플레이, …) as results, as
//! Spotlight has them.
//!
//! Each page is an app extension in /System/Library/ExtensionKit/Extensions
//! whose extension point is `com.apple.Settings.extension.ui`. Its name in
//! each language is in `InfoPlist.loctable`, and the topics it covers are in
//! `<lang>.lproj/*.searchTerms` (titles such as "Bluetooth 오디오"). A page
//! opens with `x-apple.systempreferences:<bundle id>`.

use crate::matcher::{nfc, Query};
use crate::source::{Action, Icon, Item, Source, Tier};
use std::path::{Path, PathBuf};

const EXTENSIONS: &str = "/System/Library/ExtensionKit/Extensions";
pub const SETTINGS_APP: &str = "/System/Applications/System Settings.app";
/// Names match fully; the topics inside a page a little below, and only
/// for queries this long that they contain (Accessibility alone has
/// hundreds of topics, which fuzzy matching would bring up for anything).
const TOPIC_PENALTY: u32 = 40;
const TOPIC_MIN_CHARS: usize = 3;

/// Pages whose strings table has no name (Battery's extension is called
/// PowerPreferences): (bundle id, English, Korean).
const NAMES: [(&str, &str, &str); 1] = [("com.apple.Battery-Settings.extension", "Battery", "배터리")];

/// Names use no-break spaces ("Apple\u{a0}ID").
fn clean(s: &str) -> String {
    nfc(s.trim()).replace('\u{a0}', " ")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pane {
    pub id: String,
    /// In the user's language.
    pub name: String,
    /// The English name, when it differs.
    pub english: Option<String>,
    /// Topic titles in the user's language and English.
    pub topics: Vec<String>,
}

impl Pane {
    fn item(&self, score: u32) -> Item {
        Item {
            title: self.name.clone(),
            subtitle: "System Settings".into(),
            score,
            action: Action::SettingsPane(self.id.clone()),
            icon: Some(Icon::App(PathBuf::from(SETTINGS_APP))),
            tier: Tier::Main,
        }
    }
}

/// The user's languages as loctable keys, most preferred first ("ko_KR", "ko").
fn languages() -> Vec<String> {
    let mut out = vec![];
    #[cfg(target_os = "macos")]
    {
        let langs = objc2_foundation::NSLocale::preferredLanguages();
        for l in langs.iter() {
            let l = l.to_string().replace('-', "_");
            // "ko_KR" and "ko"; "zh_Hans_CN" and "zh_Hans" and "zh".
            let parts: Vec<&str> = l.split('_').collect();
            for n in (1..=parts.len()).rev() {
                let key = parts[..n].join("_");
                if !out.contains(&key) {
                    out.push(key);
                }
            }
        }
    }
    if !out.iter().any(|l| l == "en") {
        out.push("en".into());
    }
    out
}

fn dict_string(d: &plist::Dictionary, key: &str) -> Option<String> {
    d.get(key).and_then(|v| v.as_string()).map(str::to_string).filter(|s| !s.trim().is_empty())
}

fn read_pane(appex: &Path, languages: &[String]) -> Option<Pane> {
    let contents = appex.join("Contents");
    let info = plist::Value::from_file(contents.join("Info.plist")).ok()?;
    let info = info.as_dictionary()?;
    let attributes = info.get("EXAppExtensionAttributes")?.as_dictionary()?;
    if attributes.get("EXExtensionPointIdentifier")?.as_string()? != "com.apple.Settings.extension.ui" {
        return None;
    }
    let settings = attributes.get("SettingsExtensionAttributes").and_then(|v| v.as_dictionary());
    if settings.and_then(|s| s.get("allowsXAppleSystemPreferencesURLScheme")).and_then(|v| v.as_boolean()) != Some(true)
    {
        return None;
    }
    let id = dict_string(info, "CFBundleIdentifier")?;
    let resources = contents.join("Resources");
    let table = plist::Value::from_file(resources.join("InfoPlist.loctable")).ok();
    let table = table.as_ref().and_then(|t| t.as_dictionary());
    let name_in = |lang: &str| -> Option<String> {
        let d = table?.get(lang)?.as_dictionary()?;
        dict_string(d, "CFBundleDisplayName").or_else(|| dict_string(d, "CFBundleName"))
    };
    let fallback = NAMES.iter().find(|(i, _, _)| *i == id).map(|&(_, en, ko)| (en, ko));
    let name = languages
        .iter()
        .find_map(|l| match fallback {
            Some((_, ko)) if l.starts_with("ko") => Some(ko.to_string()),
            Some((en, _)) if l == "en" => Some(en.to_string()),
            _ => name_in(l),
        })
        .map(|n| clean(&n))?;
    // Some pages only have their code name ("HeadphoneSettingsExtension").
    if name.ends_with("Extension") {
        return None;
    }
    let english =
        fallback.map(|(en, _)| en.to_string()).or_else(|| name_in("en")).map(|n| clean(&n)).filter(|e| *e != name);
    let terms_file = settings.and_then(|s| dict_string(s, "searchTermsFileName"));
    let mut topics = vec![];
    if let Some(file) = terms_file {
        let mut seen_langs = 0;
        for lang in languages {
            let path = resources.join(format!("{lang}.lproj/{file}.searchTerms"));
            let Ok(terms) = plist::Value::from_file(&path) else { continue };
            collect_titles(&terms, &mut topics);
            seen_langs += 1;
            if seen_langs == 2 {
                break;
            }
        }
    }
    topics.retain(|t| *t != name && Some(t) != english.as_ref());
    topics.dedup();
    Some(Pane { id, name, english, topics })
}

/// Every "title" in a searchTerms plist.
fn collect_titles(v: &plist::Value, out: &mut Vec<String>) {
    match v {
        plist::Value::Dictionary(d) => {
            for (k, v) in d {
                match (k.as_str(), v) {
                    ("title", plist::Value::String(s)) => {
                        let s = clean(s);
                        if !s.is_empty() && !out.contains(&s) {
                            out.push(s);
                        }
                    }
                    _ => collect_titles(v, out),
                }
            }
        }
        plist::Value::Array(a) => a.iter().for_each(|v| collect_titles(v, out)),
        _ => {}
    }
}

pub struct Panes {
    panes: Vec<Pane>,
}

impl Panes {
    /// Read every page (about 50 of 240 extensions; tens of ms).
    pub fn scan() -> Self {
        let languages = languages();
        let mut panes: Vec<Pane> = std::fs::read_dir(EXTENSIONS)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e == "appex"))
                    .filter_map(|p| read_pane(&p, &languages))
                    .collect()
            })
            .unwrap_or_default();
        panes.sort_by(|a, b| a.name.cmp(&b.name));
        panes.dedup_by(|a, b| a.id == b.id);
        Self { panes }
    }

    pub fn len(&self) -> usize {
        self.panes.len()
    }
}

impl Source for Panes {
    fn query(&self, query: &str) -> Vec<Item> {
        let mut q = Query::new(query);
        if q.is_empty() {
            return vec![];
        }
        let needle = nfc(query.trim()).to_lowercase();
        self.panes
            .iter()
            .filter_map(|pane| {
                let named = std::iter::once(&pane.name).chain(pane.english.iter()).filter_map(|n| q.score(n)).max();
                let topic = (needle.chars().count() >= TOPIC_MIN_CHARS)
                    .then(|| {
                        pane.topics
                            .iter()
                            .filter(|t| t.to_lowercase().contains(&needle))
                            .filter_map(|t| q.score(t))
                            .max()
                            .map(|s| s.saturating_sub(TOPIC_PENALTY))
                    })
                    .flatten();
                let score = named.into_iter().chain(topic).max()?;
                Some(pane.item(score))
            })
            .collect()
    }

    fn item(&self, key: &str) -> Option<Item> {
        let id = key.strip_prefix("settings:")?;
        self.panes.iter().find(|p| p.id == id).map(|p| p.item(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_pages_in_both_languages() {
        let panes = Panes::scan();
        assert!(panes.len() > 20, "{} pages", panes.len());
        let ids = |q: &str| panes.query(q).into_iter().map(|i| i.action).collect::<Vec<_>>();
        let bluetooth = Action::SettingsPane("com.apple.BluetoothSettings".into());
        assert!(ids("bluetooth").contains(&bluetooth));
        let keyboard = Action::SettingsPane("com.apple.Keyboard-Settings.extension".into());
        assert!(ids("keyboard").contains(&keyboard), "{:?}", ids("keyboard"));
        // This Mac is set to Korean: the Korean name finds it too.
        if languages().first().is_some_and(|l| l.starts_with("ko")) {
            assert!(ids("키보드").contains(&keyboard));
            assert!(ids("디스플").contains(&Action::SettingsPane("com.apple.Displays-Settings.extension".into())));
            assert!(ids("배터리").contains(&Action::SettingsPane("com.apple.Battery-Settings.extension".into())));
            // A topic: Night Shift is under Displays.
            assert!(ids("night shift").contains(&Action::SettingsPane("com.apple.Displays-Settings.extension".into())));
        }
        assert!(ids("battery").contains(&Action::SettingsPane("com.apple.Battery-Settings.extension".into())));
        // A short query doesn't pull in pages through their topics.
        assert!(ids("zq").is_empty());
        {}
    }
}
