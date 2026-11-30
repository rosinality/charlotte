//! What the panel lists. Each source answers a query with scored items; the
//! panel merges them, adds a bonus for what you use often and recently
//! (src/usage.rs), and on an empty query shows the most used items.

use crate::usage::Usage;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Open an application bundle (or any file) with Launch Services.
    Open(PathBuf),
    /// Quit charlotte (it has no Dock icon or menu bar to quit from).
    Quit,
    /// Open a mode (Translate, Grammar, …) with an empty text field.
    Mode(String),
    /// A mode on the selection (from the selection actions list).
    ModeOnSelection(String),
    /// A saved result: its mode on its text, which shows the saved result.
    Saved {
        mode: String,
        input: String,
    },
    /// Open a URL (web search, a link).
    OpenUrl(String),
    /// "light", "dark" or "system", saved to config.toml.
    SetAppearance(String),
    /// Open Charlotte at login, or not.
    SetLogin(bool),
    OpenSettings,
    OpenHistory,
    /// Put this text on the clipboard (a calculation's answer).
    Copy(String),
    /// Lock Screen, Sleep, Restart, … (src/system.rs).
    System(crate::system::Command),
    /// Quit, Force Quit or Hide a running app (by pid).
    AppOp(i32, crate::system::AppOp),
    /// Show a file or app in Finder.
    Reveal(PathBuf),
    /// Quick Look a file.
    QuickLook(PathBuf),
    /// A clipboard history entry: ↩ pastes it.
    Clip(String),
    /// Show clipboard history in the panel.
    OpenClipboard,
    /// Copy a clipboard entry (without pasting), delete it, clear all.
    ClipCopy(String),
    ClipDelete(String),
    ClipClear,
    /// Another app's row (src/providers.rs): the app carries it out.
    Provider(crate::providers::ProviderAction),
    /// Put a provider's keyword in the field ("pw ").
    TypeKeyword(String),
    /// Open an app by bundle id.
    OpenBundle(String),
    /// A System Settings page, by its extension's bundle id.
    SettingsPane(String),
}

impl Action {
    /// What usage is counted under (None: not ranked by use).
    pub fn usage_key(&self) -> Option<String> {
        match self {
            Action::Open(path) => Some(format!("open:{}", path.display())),
            Action::Mode(id) => Some(format!("mode:{id}")),
            Action::SettingsPane(id) => Some(format!("settings:{id}")),
            _ => None,
        }
    }

    /// For the log: what kind of row, never its file path or another app's
    /// data.
    pub fn log_label(&self) -> String {
        match self {
            Action::Open(path) if path.extension().is_some_and(|e| e == "app") => format!("open {}", path.display()),
            Action::Open(_) => "open a file".into(),
            Action::Reveal(_) | Action::QuickLook(_) => "a file".into(),
            Action::Saved { mode, .. } => format!("saved {mode}"),
            Action::Copy(_) => "copy".into(),
            Action::OpenUrl(_) => "open a URL".into(),
            Action::Clip(_) | Action::ClipCopy(_) | Action::ClipDelete(_) => "a clipboard entry".into(),
            Action::Provider(p) => format!("{} action {}", p.provider, p.action),
            other => format!("{other:?}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Icon {
    /// The app's own icon (src/icons.rs).
    App(PathBuf),
    /// A Lucide icon from gpui-kit's set, by name ("languages").
    Symbol(String),
    /// Finder's icon for a kind of file ("pdf", "folder"); src/icons.rs.
    FileType(String),
    /// A clipboard image's thumbnail, by entry id.
    Thumbnail(String),
}

/// Which group a result belongs to. The list is ordered by tier, then by
/// score within a tier, so scores of different kinds never compete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// An answer to the query itself: a calculation, a keyword shortcut.
    Answer,
    /// Apps and charlotte's commands.
    Main,
    /// Files and folders (arrive a moment later).
    Files,
    /// Files whose contents match (after the name matches).
    FileContents,
    /// A dictionary definition (arrives a moment later).
    Dictionary,
    /// Saved results.
    Saved,
    /// "Search the web for …", last.
    Fallback,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub title: String,
    pub subtitle: String,
    pub score: u32,
    pub action: Action,
    pub icon: Option<Icon>,
    pub tier: Tier,
}

/// Sort best first: by tier, then by score within it (stable: ties keep the
/// sources' order).
pub fn sort(items: &mut [Item]) {
    items.sort_by(|a, b| a.tier.cmp(&b.tier).then(b.score.cmp(&a.score)));
}

pub trait Source: Send + Sync {
    fn query(&self, query: &str) -> Vec<Item>;
    /// The item counted under this usage key, for the empty-query list.
    fn item(&self, _key: &str) -> Option<Item> {
        None
    }
}

const RECENT: usize = 8;

/// Ask every source and keep the best `limit` items, best first. Ties keep
/// the sources' own order. An empty query lists the most used items.
pub fn search(sources: &[std::sync::Arc<dyn Source>], query: &str, limit: usize, usage: &Usage) -> Vec<Item> {
    if query.trim().is_empty() {
        // Keys no source knows any more (an app since deleted, say) are
        // skipped rather than shrinking the list.
        return usage
            .top(RECENT * 4)
            .iter()
            .filter_map(|key| sources.iter().find_map(|s| s.item(key)).or_else(|| crate::files::recent_item(key)))
            .take(RECENT)
            .collect();
    }
    let mut items: Vec<Item> = sources.iter().flat_map(|s| s.query(query)).collect();
    for item in &mut items {
        if let Some(key) = item.action.usage_key() {
            item.score += usage.bonus(&key);
        }
    }
    sort(&mut items);
    items.truncate(limit);
    items
}

/// Run an action that needs nothing from the panel.
pub fn run(action: &Action) -> std::io::Result<()> {
    let open = |arg: &std::ffi::OsStr| -> std::io::Result<()> {
        let mut child = std::process::Command::new("/usr/bin/open").arg(arg).spawn()?;
        // Reap it, or every launch leaves a zombie behind in this long-lived app.
        std::thread::spawn(move || child.wait());
        Ok(())
    };
    match action {
        Action::Open(path) => open(path.as_os_str()),
        Action::OpenUrl(url) => open(std::ffi::OsStr::new(url)),
        Action::SetLogin(on) => crate::login::set(*on),
        Action::System(command) => command.run(),
        Action::AppOp(pid, op) => {
            crate::system::app_op(*pid, *op);
            Ok(())
        }
        Action::Reveal(path) => {
            let mut child = std::process::Command::new("/usr/bin/open").arg("-R").arg(path).spawn()?;
            std::thread::spawn(move || child.wait());
            Ok(())
        }
        Action::QuickLook(path) => {
            let mut child = std::process::Command::new("/usr/bin/qlmanage")
                .arg("-p")
                .arg(path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()?;
            std::thread::spawn(move || child.wait());
            Ok(())
        }
        Action::SettingsPane(id) => open(std::ffi::OsStr::new(&format!("x-apple.systempreferences:{id}"))),
        Action::OpenBundle(id) => {
            let mut child = std::process::Command::new("/usr/bin/open").args(["-b", id]).spawn()?;
            std::thread::spawn(move || child.wait());
            Ok(())
        }
        _ => Ok(()),
    }
}

/// charlotte's own commands: its modes, appearance, login, Quit.
pub struct Commands {
    modes: Vec<Item>,
}

impl Commands {
    pub fn new(config: &crate::config::Config) -> Self {
        let modes = config
            .modes
            .iter()
            .map(|m| Item {
                tier: Tier::Main,
                title: m.title.clone(),
                subtitle: match &m.hotkey {
                    Some(key) => format!("Charlotte · {key}"),
                    None => "Charlotte".into(),
                },
                score: 0,
                action: Action::Mode(m.id.clone()),
                icon: Some(Icon::Symbol(m.icon_name().into())),
            })
            .collect();
        Self { modes }
    }

    fn all(&self) -> Vec<Item> {
        let command = |title: &str, icon: &str, action: Action| Item {
            tier: Tier::Main,
            title: title.into(),
            subtitle: "Charlotte".into(),
            score: 0,
            action,
            icon: Some(Icon::Symbol(icon.into())),
        };
        let mut items = self.modes.clone();
        items.push(command("Settings", "settings", Action::OpenSettings));
        items.push(command("History", "file-clock", Action::OpenHistory));
        items.push(command("Clipboard History", "clipboard", Action::OpenClipboard));
        items.push(command("Use Dark Appearance", "moon", Action::SetAppearance("dark".into())));
        items.push(command("Use Light Appearance", "sun", Action::SetAppearance("light".into())));
        items.push(command("Follow System Appearance", "sun-moon", Action::SetAppearance("system".into())));
        if crate::is_bundled() {
            items.push(if crate::login::is_enabled() {
                command("Don't Open Charlotte at Login", "log-out", Action::SetLogin(false))
            } else {
                command("Open Charlotte at Login", "log-in", Action::SetLogin(true))
            });
        }
        items.push(command("Quit Charlotte", "power", Action::Quit));
        items
    }
}

impl Source for Commands {
    fn query(&self, query: &str) -> Vec<Item> {
        let mut q = crate::matcher::Query::new(query);
        self.all()
            .into_iter()
            .filter_map(|mut item| {
                item.score = q.score(&item.title)?;
                Some(item)
            })
            .collect()
    }

    fn item(&self, key: &str) -> Option<Item> {
        self.modes.iter().find(|i| i.action.usage_key().as_deref() == Some(key)).cloned()
    }
}

/// Percent-encode for a URL query value.
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// A URL in `text`, when the whole (trimmed) text is one: an explicit
/// http(s) scheme or a `www.` host. ("README.md" and "config.toml" are file
/// names, not links.)
pub fn as_url(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return None;
    }
    if t.starts_with("http://") || t.starts_with("https://") {
        Some(t.to_string())
    } else if t.starts_with("www.") && t.len() > 4 {
        Some(format!("https://{t}"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(as_url(" https://a.b/c "), Some("https://a.b/c".into()));
        assert_eq!(as_url("www.example.com/x"), Some("https://www.example.com/x".into()));
        assert_eq!(as_url("README.md"), None);
        assert_eq!(as_url("config.toml"), None);
        assert_eq!(as_url("example.com"), None);
        assert_eq!(as_url("hello world"), None);
        assert_eq!(as_url("v1.2"), None);
        assert_eq!(url_encode("a b/한"), "a%20b%2F%ED%95%9C");
    }

    struct Fixed(Vec<Item>);
    impl Source for Fixed {
        fn query(&self, _: &str) -> Vec<Item> {
            vec![]
        }
        fn item(&self, key: &str) -> Option<Item> {
            self.0.iter().find(|i| i.action.usage_key().as_deref() == Some(key)).cloned()
        }
    }

    #[test]
    fn empty_query_lists_most_used() {
        let item = |title: &str, action: Action| Item {
            title: title.into(),
            subtitle: String::new(),
            score: 0,
            action,
            icon: None,
            tier: Tier::Main,
        };
        let sources: Vec<std::sync::Arc<dyn Source>> = vec![std::sync::Arc::new(Fixed(vec![
            item("Safari", Action::Open("/Applications/Safari.app".into())),
            item("Translate", Action::Mode("translate".into())),
            item("Unused", Action::Open("/Applications/Unused.app".into())),
        ]))];
        let mut usage = Usage::default();
        usage.record("mode:translate");
        usage.record("mode:translate");
        usage.record("open:/Applications/Safari.app");
        let titles: Vec<String> = search(&sources, " ", 10, &usage).into_iter().map(|i| i.title).collect();
        assert_eq!(titles, ["Translate", "Safari"]);
    }
}
