//! What the panel lists. Each source answers a query with scored items; the
//! panel merges them. Apps are the first source; outil's commands, lisette's
//! vault and the others come in later behind the same trait.

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Open an application bundle (or any file) with Launch Services.
    Open(PathBuf),
    /// Quit charlotte (it has no Dock icon or menu bar to quit from).
    Quit,
    /// Open a mode (Translate, Grammar, …) with an empty text field.
    Mode(String),
}

#[derive(Clone, Debug)]
pub struct Item {
    pub title: String,
    pub subtitle: String,
    pub score: u32,
    pub action: Action,
}

pub trait Source: Send + Sync {
    fn query(&self, query: &str) -> Vec<Item>;
}

/// Ask every source and keep the best `limit` items, best first. Ties keep
/// the sources' own order.
pub fn search(sources: &[Box<dyn Source>], query: &str, limit: usize) -> Vec<Item> {
    let mut items: Vec<Item> = sources.iter().flat_map(|s| s.query(query)).collect();
    items.sort_by(|a, b| b.score.cmp(&a.score));
    items.truncate(limit);
    items
}

/// Run an action that needs nothing from the app (Quit is the panel's).
pub fn run(action: &Action) -> std::io::Result<()> {
    match action {
        Action::Open(path) => {
            let mut child = std::process::Command::new("/usr/bin/open").arg(path).spawn()?;
            // Reap it, or every launch leaves a zombie behind in this long-lived app.
            std::thread::spawn(move || child.wait());
            Ok(())
        }
        Action::Quit | Action::Mode(_) => Ok(()),
    }
}

/// charlotte's own commands: its modes, and Quit.
pub struct Commands {
    items: Vec<(String, String, Action)>,
}

impl Commands {
    pub fn new(config: &crate::config::Config) -> Self {
        let mut items: Vec<(String, String, Action)> = config
            .modes
            .iter()
            .map(|m| {
                let subtitle = match &m.hotkey {
                    Some(key) => format!("Charlotte · {key}"),
                    None => "Charlotte".into(),
                };
                (m.title.clone(), subtitle, Action::Mode(m.id.clone()))
            })
            .collect();
        items.push(("Quit Charlotte".into(), "Charlotte".into(), Action::Quit));
        Self { items }
    }
}

impl Source for Commands {
    fn query(&self, query: &str) -> Vec<Item> {
        let mut q = crate::matcher::Query::new(query);
        self.items
            .iter()
            .filter_map(|(title, subtitle, action)| {
                Some(Item { title: title.clone(), subtitle: subtitle.clone(), score: q.score(title)?, action: action.clone() })
            })
            .collect()
    }
}
