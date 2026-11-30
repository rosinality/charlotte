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
        Action::Quit => Ok(()),
    }
}

/// charlotte's own commands.
pub struct Commands;

impl Source for Commands {
    fn query(&self, query: &str) -> Vec<Item> {
        let mut q = crate::matcher::Query::new(query);
        [("Quit Charlotte", Action::Quit)]
            .into_iter()
            .filter_map(|(title, action)| {
                Some(Item { title: title.into(), subtitle: "Charlotte".into(), score: q.score(title)?, action })
            })
            .collect()
    }
}
