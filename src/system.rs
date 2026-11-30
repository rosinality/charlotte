//! System commands (Lock Screen, Sleep, Restart, …) and running apps
//! (`quit <name>`, and the ⌘K menu's Quit / Force Quit / Hide).
//!
//! Restart, Shut Down and Log Out go through loginwindow, which shows macOS's
//! own confirmation. Empty Trash asks for a second ↩ in the panel. Empty
//! Trash and Toggle Dark Mode script Finder / System Events, so macOS asks
//! once for Automation permission.

use crate::matcher::{nfc, Query};
use crate::source::{Action, Icon, Item, Source, Tier};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Lock,
    Sleep,
    Restart,
    ShutDown,
    LogOut,
    EmptyTrash,
    ToggleDarkMode,
    ScreenSaver,
}

impl Command {
    const ALL: [Command; 8] = [
        Command::Lock,
        Command::Sleep,
        Command::Restart,
        Command::ShutDown,
        Command::LogOut,
        Command::EmptyTrash,
        Command::ToggleDarkMode,
        Command::ScreenSaver,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Command::Lock => "Lock Screen",
            Command::Sleep => "Sleep",
            Command::Restart => "Restart",
            Command::ShutDown => "Shut Down",
            Command::LogOut => "Log Out",
            Command::EmptyTrash => "Empty Trash",
            Command::ToggleDarkMode => "Toggle Dark Mode",
            Command::ScreenSaver => "Start Screen Saver",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Command::Lock => "lock",
            Command::Sleep => "moon-star",
            Command::Restart => "rotate-ccw",
            Command::ShutDown => "power",
            Command::LogOut => "log-out",
            Command::EmptyTrash => "trash",
            Command::ToggleDarkMode => "contrast",
            Command::ScreenSaver => "monitor",
        }
    }

    /// Other words it is found by.
    fn keywords(self) -> &'static [&'static str] {
        match self {
            Command::Lock => &["lock", "잠금"],
            Command::Sleep => &["sleep", "잠자기"],
            Command::Restart => &["reboot", "재시동"],
            Command::ShutDown => &["shutdown", "power off", "시스템 종료"],
            Command::LogOut => &["logout", "sign out", "로그아웃"],
            Command::EmptyTrash => &["trash", "휴지통"],
            Command::ToggleDarkMode => &["dark", "light", "appearance", "다크"],
            Command::ScreenSaver => &["screensaver", "화면 보호기"],
        }
    }

    /// Needs a second ↩ in the panel.
    pub fn confirms(self) -> bool {
        self == Command::EmptyTrash
    }

    pub fn run(self) -> std::io::Result<()> {
        // Failures (Automation permission denied, say) go to the log rather
        // than vanishing with the panel.
        let osascript = |script: &str| -> std::io::Result<()> {
            let child = std::process::Command::new("/usr/bin/osascript")
                .args(["-e", script])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()?;
            let title = self.title();
            std::thread::spawn(move || {
                if let Ok(out) = child.wait_with_output() {
                    if !out.status.success() {
                        crate::log!("system: {title} failed: {}", String::from_utf8_lossy(&out.stderr).trim());
                    }
                }
            });
            Ok(())
        };
        crate::log!("system: {}", self.title());
        match self {
            Command::Lock => {
                lock_screen();
                Ok(())
            }
            Command::Sleep => {
                let mut child = std::process::Command::new("/usr/bin/pmset").arg("sleepnow").spawn()?;
                std::thread::spawn(move || child.wait());
                Ok(())
            }
            // loginwindow shows its own "Are you sure…?" for these.
            Command::Restart => osascript("tell application \"loginwindow\" to «event aevtrrst»"),
            Command::ShutDown => osascript("tell application \"loginwindow\" to «event aevtrsdn»"),
            Command::LogOut => osascript("tell application \"loginwindow\" to «event aevtrlgo»"),
            Command::EmptyTrash => osascript("tell application \"Finder\" to empty trash"),
            Command::ToggleDarkMode => osascript(
                "tell application \"System Events\" to tell appearance preferences to set dark mode to not dark mode",
            ),
            Command::ScreenSaver => {
                let mut child =
                    std::process::Command::new("/usr/bin/open").args(["-a", "ScreenSaverEngine"]).spawn()?;
                std::thread::spawn(move || child.wait());
                Ok(())
            }
        }
    }
}

/// Lock now (login.framework's SACLockScreenImmediate, what the menu bar's
/// Lock Screen uses).
fn lock_screen() {
    unsafe {
        let lib = libc::dlopen(
            c"/System/Library/PrivateFrameworks/login.framework/Versions/Current/login".as_ptr(),
            libc::RTLD_LAZY,
        );
        if lib.is_null() {
            crate::log!("lock screen: login.framework not found");
            return;
        }
        let f = libc::dlsym(lib, c"SACLockScreenImmediate".as_ptr());
        if f.is_null() {
            crate::log!("lock screen: SACLockScreenImmediate not found");
            return;
        }
        let f: extern "C" fn() -> i32 = std::mem::transmute(f);
        f();
    }
}

pub struct Commands;

/// Commands that end the session or stop work need a deliberate query: at
/// least this many characters, and they rank below apps ("sl" + ↩ must not
/// put the Mac to sleep).
const DRASTIC_MIN_CHARS: usize = 3;
const DRASTIC_PENALTY: u32 = 150;

impl Command {
    fn drastic(self) -> bool {
        matches!(self, Command::Sleep | Command::Restart | Command::ShutDown | Command::LogOut | Command::Lock)
    }
}

impl Source for Commands {
    fn query(&self, query: &str) -> Vec<Item> {
        let mut q = Query::new(query);
        let long_enough = query.trim().chars().count() >= DRASTIC_MIN_CHARS;
        Command::ALL
            .iter()
            .filter(|c| long_enough || !c.drastic())
            .filter_map(|&c| {
                let score =
                    std::iter::once(c.title()).chain(c.keywords().iter().copied()).filter_map(|n| q.score(n)).max()?;
                let score = if c.drastic() { score.saturating_sub(DRASTIC_PENALTY) } else { score };
                Some(Item {
                    title: c.title().into(),
                    subtitle: if c.confirms() { "System · press ↩ twice".into() } else { "System".into() },
                    score,
                    action: Action::System(c),
                    icon: Some(Icon::Symbol(c.icon().into())),
                    tier: Tier::Main,
                })
            })
            .collect()
    }
}

/// A running app with a window (regular activation policy).
#[derive(Clone, Debug, PartialEq)]
pub struct Running {
    pub pid: i32,
    pub name: String,
    pub path: Option<PathBuf>,
}

pub fn running_apps() -> Vec<Running> {
    use objc2_app_kit::{NSApplicationActivationPolicy, NSWorkspace};
    let me = std::process::id() as i32;
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter(|a| a.activationPolicy() == NSApplicationActivationPolicy::Regular && a.processIdentifier() != me)
        .map(|a| Running {
            pid: a.processIdentifier(),
            name: nfc(&a.localizedName().map(|n| n.to_string()).unwrap_or_default()),
            path: a.bundleURL().and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string())),
        })
        .collect()
}

/// The running app at this bundle path, if any.
pub fn running_at(path: &std::path::Path) -> Option<Running> {
    running_apps().into_iter().find(|r| r.path.as_deref() == Some(path))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppOp {
    Quit,
    ForceQuit,
    Hide,
}

pub fn app_op(pid: i32, op: AppOp) {
    use objc2_app_kit::NSRunningApplication;
    let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else { return };
    let ok = match op {
        AppOp::Quit => app.terminate(),
        AppOp::ForceQuit => app.forceTerminate(),
        AppOp::Hide => app.hide(),
    };
    crate::log!("app {op:?} pid {pid}: {ok}");
}

/// `quit <name>`: running apps to quit.
pub struct QuitApps;

impl Source for QuitApps {
    fn query(&self, query: &str) -> Vec<Item> {
        let q = query.trim();
        let rest = q.strip_prefix("quit ").or_else(|| q.strip_prefix("종료 "));
        let Some(rest) = rest else { return vec![] };
        let mut name_q = Query::new(rest);
        running_apps()
            .into_iter()
            .filter_map(|r| {
                let score = if name_q.is_empty() { 1 } else { name_q.score(&r.name)? };
                Some(Item {
                    title: format!("Quit {}", r.name),
                    subtitle: "Running app · ⌘K for Force Quit".into(),
                    score: score + 300,
                    action: Action::AppOp(r.pid, AppOp::Quit),
                    icon: r.path.clone().map(Icon::App).or(Some(Icon::Symbol("x".into()))),
                    tier: Tier::Main,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn found_by_title_and_keyword() {
        let titles = |q: &str| Commands.query(q).into_iter().map(|i| i.title).collect::<Vec<_>>();
        assert!(titles("lock").contains(&"Lock Screen".to_string()));
        assert!(titles("휴지통").contains(&"Empty Trash".to_string()));
        assert!(titles("reboot").contains(&"Restart".to_string()));
    }

    #[test]
    fn drastic_commands_need_a_deliberate_query() {
        let titles = |q: &str| Commands.query(q).into_iter().map(|i| i.title).collect::<Vec<_>>();
        assert!(!titles("sl").contains(&"Sleep".to_string()));
        assert!(!titles("re").contains(&"Restart".to_string()));
        assert!(titles("sleep").contains(&"Sleep".to_string()));
        // An app whose name starts with the query beats the command.
        struct OneApp(&'static str);
        impl Source for OneApp {
            fn query(&self, query: &str) -> Vec<Item> {
                let mut q = Query::new(query);
                q.score(self.0)
                    .map(|score| Item {
                        title: self.0.into(),
                        subtitle: String::new(),
                        score,
                        action: Action::Open(PathBuf::from(format!("/Applications/{}.app", self.0))),
                        icon: None,
                        tier: Tier::Main,
                    })
                    .into_iter()
                    .collect()
            }
        }
        let sources: Vec<std::sync::Arc<dyn Source>> =
            vec![std::sync::Arc::new(OneApp("Sleek Notes")), std::sync::Arc::new(Commands)];
        for q in ["sle", "slee"] {
            let items = crate::source::search(&sources, q, 5, &Default::default());
            assert_eq!(items[0].title, "Sleek Notes", "{q}: {items:?}");
        }
    }

    #[test]
    fn lists_running_apps() {
        // Finder is always running.
        assert!(running_apps().iter().any(|r| r.name == "Finder" || r.name == "파인더"));
        let quits = QuitApps.query("quit find");
        assert!(quits.iter().any(|i| i.title.starts_with("Quit ")), "{quits:?}");
        assert!(QuitApps.query("quitter").is_empty());
    }
}
