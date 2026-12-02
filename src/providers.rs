//! Other apps' rows in the panel: lisette's passwords and codes, and any app
//! that speaks the provider protocol (the charlotte-provider crate,
//! github.com/rosinality/charlotte-provider).
//!
//! An app installs a manifest and listens on a socket. Typing its keyword
//! and a space ("pw github") searches only that app; its rows come back with
//! actions the app carries out itself. Connections are opened when first
//! needed and closed with the panel. Rows are vault data: they are never
//! logged, counted as usage, saved to history or cached past the panel.

use crate::source::{Action, Icon, Item, Source, Tier};
use charlotte_provider::{Client, Error, Manifest, Row, Then, Trust};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

const SEARCH_TIMEOUT: Duration = Duration::from_millis(300);
const RUN_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
/// How long to wait for an app started with `open -g -b` to listen.
const START_WAIT: Duration = Duration::from_secs(6);
/// How long a run waits for a provider that says it is busy (starting up).
const READY_WAIT: Duration = Duration::from_secs(10);

/// The app last started for the panel, and when: some apps come to the front
/// as they launch, even with `open -g`, and the panel takes focus back
/// ([`starting`]).
static STARTED: Mutex<Option<(String, Instant)>> = Mutex::new(None);

/// The bundle id of an app started in the last few seconds (it may still
/// come to the front).
pub fn starting() -> Option<String> {
    let started = STARTED.lock().unwrap();
    started.as_ref().filter(|(_, at)| at.elapsed() < START_WAIT + Duration::from_secs(4)).map(|(id, _)| id.clone())
}

/// A provider as the panel uses it: its manifest and the keyword in effect.
#[derive(Clone, Debug, PartialEq)]
pub struct Provider {
    pub manifest: Manifest,
    pub keyword: String,
}

/// The providers found when the panel last opened (enabled ones only).
fn found() -> &'static RwLock<Vec<Provider>> {
    static FOUND: OnceLock<RwLock<Vec<Provider>>> = OnceLock::new();
    FOUND.get_or_init(Default::default)
}

/// Read the manifests again (when the panel opens).
pub fn refresh(config: &crate::config::Config) {
    let mut providers = vec![];
    for m in Manifest::all() {
        match m {
            Ok(manifest) => {
                let settings = config.providers.get(&manifest.name).cloned().unwrap_or_default();
                if !settings.enabled {
                    continue;
                }
                let keyword =
                    settings.keyword.filter(|k| !k.trim().is_empty()).unwrap_or_else(|| manifest.keyword.clone());
                providers.push(Provider { manifest, keyword });
            }
            Err((path, e)) => {
                crate::log!("providers: {} doesn't read: {e}", path.file_name().unwrap_or_default().to_string_lossy())
            }
        }
    }
    if let Ok(mut f) = found().write() {
        if *f != providers {
            crate::log!("providers: {:?}", providers.iter().map(|p| &p.manifest.name).collect::<Vec<_>>());
        }
        *f = providers;
    }
}

pub fn all() -> Vec<Provider> {
    found().read().map(|f| f.clone()).unwrap_or_default()
}

/// "pw github" → (lisette, "github"); "pw " → (lisette, ""). The keyword
/// alone is still an ordinary search (it may begin an app's name), which
/// offers "Search lisette".
pub fn route(query: &str) -> Option<(Provider, String)> {
    let q = query.trim_start();
    all().into_iter().find_map(|p| {
        let rest = q.strip_prefix(p.keyword.as_str())?;
        rest.starts_with(' ').then(|| (p.clone(), rest.trim_start().to_string()))
    })
}

pub fn title(name: &str) -> Option<String> {
    all().into_iter().find(|p| p.manifest.name == name).map(|p| p.manifest.title)
}

/// Release builds trust only an app signed by Charlotte's team with the
/// manifest's bundle id; debug builds (cargo run) any process of this user.
fn trust(m: &Manifest) -> Trust {
    #[cfg(debug_assertions)]
    {
        let _ = m;
        Trust::same_user_for_development()
    }
    #[cfg(not(debug_assertions))]
    {
        Trust::same_team(&m.bundle_id)
    }
}

#[derive(Default)]
struct Connections {
    clients: HashMap<String, Arc<Client>>,
    /// Apps already started this panel session (started once, not per key).
    started: Vec<String>,
    /// Counts panel sessions: a connection that finishes after its panel
    /// closed is dropped, not kept for the next one.
    session: u64,
}

/// Held only briefly; connecting (which may wait for an app to start) holds
/// `connecting` instead, so the main thread never waits on it.
fn connections() -> &'static Mutex<Connections> {
    static C: OnceLock<Mutex<Connections>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn connecting() -> &'static Mutex<()> {
    static C: OnceLock<Mutex<()>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// A status push: the provider's name and the push's number on its
/// connection.
pub type Push = (String, u64);

/// Where status pushes go: the open panel listens.
type Events = futures::channel::mpsc::UnboundedSender<Push>;
fn events() -> &'static Mutex<Option<Events>> {
    static E: OnceLock<Mutex<Option<Events>>> = OnceLock::new();
    E.get_or_init(Default::default)
}

pub fn listen() -> futures::channel::mpsc::UnboundedReceiver<Push> {
    let (tx, rx) = futures::channel::mpsc::unbounded();
    *events().lock().unwrap() = Some(tx);
    rx
}

/// Close every connection (the panel closed).
pub fn disconnect_all() {
    let mut c = connections().lock().unwrap();
    if !c.clients.is_empty() {
        crate::log!("providers: disconnected {}", c.clients.len());
    }
    c.clients.clear();
    c.started.clear();
    c.session += 1;
    *events().lock().unwrap() = None;
}

/// Whether the panel is connected to this provider now.
pub fn is_connected(name: &str) -> bool {
    existing(name).is_some()
}

fn existing(name: &str) -> Option<Arc<Client>> {
    connections().lock().unwrap().clients.get(name).filter(|c| c.is_alive()).cloned()
}

/// The open connection, else a new one (starting the app if it isn't
/// running). Blocking: call it off the main thread.
/// Connect to a provider; `start` starts the app when it isn't running.
fn client(p: &Provider, start: bool) -> Result<Arc<Client>, Error> {
    let name = p.manifest.name.clone();
    if let Some(client) = existing(&name) {
        return Ok(client);
    }
    let _one = connecting().lock().unwrap();
    if let Some(client) = existing(&name) {
        return Ok(client);
    }
    let session = connections().lock().unwrap().session;
    let connect = || {
        let name = name.clone();
        // Numbered here, on the reader thread, in the order sent: the same count
        // as Client::pushes, which `run` reads right after its reply.
        let count = std::sync::atomic::AtomicU64::new(0);
        Client::connect(&p.manifest.socket, &trust(&p.manifest), CONNECT_TIMEOUT, move |status| {
            let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            crate::log!("providers: {name} is {status:?} (push {n})");
            if let Some(tx) = events().lock().unwrap().as_ref() {
                let _ = tx.unbounded_send((name.clone(), n));
            }
        })
    };
    let t = Instant::now();
    let client = match connect() {
        Err(Error::NotRunning(_)) if start && !connections().lock().unwrap().started.contains(&name) => {
            connections().lock().unwrap().started.push(name.clone());
            crate::log!("providers: starting {name}");
            *STARTED.lock().unwrap() = Some((p.manifest.bundle_id.clone(), Instant::now()));
            let opened = std::process::Command::new("/usr/bin/open")
                .args(["-g", "-b", &p.manifest.bundle_id])
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !opened {
                crate::log!("providers: couldn't start {name}");
                return Err(Error::NotRunning(std::io::Error::new(std::io::ErrorKind::NotFound, "app not found")));
            }
            loop {
                std::thread::sleep(Duration::from_millis(150));
                match connect() {
                    Err(Error::NotRunning(_)) if t.elapsed() < START_WAIT => continue,
                    other => break other,
                }
            }
        }
        other => other,
    }?;
    crate::log!("providers: connected to {name} in {} ms ({:?})", t.elapsed().as_millis(), client.status());
    let client = Arc::new(client);
    let mut c = connections().lock().unwrap();
    if c.session != session {
        return Err(Error::Closed);
    }
    c.clients.insert(name, client.clone());
    Ok(client)
}

/// Search a provider (blocking). Problems come back as one row saying so.
pub fn search(p: &Provider, query: &str) -> Vec<Item> {
    let t = Instant::now();
    // An app with static rows is started only to run one of them.
    let start = p.manifest.static_rows.is_empty();
    let rows = client(p, start).and_then(|c| c.search(query, SEARCH_TIMEOUT));
    match rows {
        Ok(rows) => {
            crate::log!("providers: {} rows from {} in {} ms", rows.len(), p.manifest.name, t.elapsed().as_millis());
            items(p, rows)
        }
        Err(Error::NotRunning(_)) if !start => {
            let rows = static_rows(p, query);
            crate::log!("providers: {} isn't running: {} static rows", p.manifest.name, rows.len());
            items(p, rows)
        }
        Err(e) => {
            crate::log!("providers: {} search: {e}", p.manifest.name);
            vec![problem_row(p, &e)]
        }
    }
}

/// The manifest's rows for a query: the ones taking the typed text first,
/// then the others whose titles match (all of them for an empty query).
fn static_rows(p: &Provider, query: &str) -> Vec<Row> {
    let query = query.trim();
    let (templates, others): (Vec<&Row>, Vec<&Row>) = p.manifest.static_rows.iter().partition(|r| r.takes_query());
    let mut rows: Vec<Row> =
        if query.is_empty() { vec![] } else { templates.into_iter().map(|r| r.with_query(query)).collect() };
    let mut q = crate::matcher::Query::new(query);
    let mut matched: Vec<(u32, &Row)> = others
        .into_iter()
        .filter_map(|r| if query.is_empty() { Some((0, r)) } else { q.score(&r.title).map(|s| (s, r)) })
        .collect();
    // Stable: equal scores keep the manifest's order.
    matched.sort_by(|a, b| b.0.cmp(&a.0));
    rows.extend(matched.into_iter().map(|(_, r)| r.clone()));
    rows
}

fn problem_row(p: &Provider, e: &Error) -> Item {
    let title = &p.manifest.title;
    let (title, subtitle) = match e {
        Error::NotRunning(_) => (format!("{title} isn't running"), "Open it, then search again".to_string()),
        Error::Untrusted(why) => (format!("Couldn't trust {title}"), why.clone()),
        Error::Timeout => (format!("{title} didn't answer in time"), "Keep typing to try again".into()),
        e => (format!("Couldn't search {title}"), e.to_string()),
    };
    Item {
        title,
        subtitle,
        score: 0,
        action: Action::OpenBundle(p.manifest.bundle_id.clone()),
        icon: Some(Icon::Symbol("circle-alert".into())),
        tier: Tier::Main,
    }
}

fn items(p: &Provider, rows: Vec<Row>) -> Vec<Item> {
    let n = rows.len() as u32;
    let mut seen = std::collections::HashSet::new();
    rows.into_iter()
        .filter(|r| r.problem().is_none() && seen.insert(r.id.clone()))
        .enumerate()
        .map(|(i, row)| Item {
            title: row.title,
            subtitle: row.subtitle,
            // The provider's order.
            score: n - i as u32,
            icon: Some(Icon::Symbol(row.icon.unwrap_or_else(|| "puzzle".into()))),
            action: Action::Provider(ProviderAction {
                provider: p.manifest.name.clone(),
                row: row.id,
                action: row.actions[0].id.clone(),
                actions: Arc::new(row.actions),
            }),
            tier: Tier::Main,
        })
        .collect()
}

/// A provider row's action; `actions` are all the row offers (⌘K).
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderAction {
    pub provider: String,
    pub row: String,
    pub action: String,
    pub actions: Arc<Vec<charlotte_provider::Action>>,
}

impl ProviderAction {
    pub fn with_action(&self, id: &str) -> ProviderAction {
        ProviderAction { action: id.into(), ..self.clone() }
    }

    pub fn title(&self) -> &str {
        self.actions.iter().find(|a| a.id == self.action).map(|a| a.title.as_str()).unwrap_or("Run")
    }
}

/// Carry out a row's action (blocking). Also returns how many pushes had
/// come by the reply: only a later one reports the action's outcome.
pub fn run(a: &ProviderAction) -> Result<(Then, u64), String> {
    let p = all().into_iter().find(|p| p.manifest.name == a.provider).ok_or("the provider is gone")?;
    let client = client(&p, true).map_err(|e| e.to_string())?;
    // Just started for a static row: it answers `run` once it is ready.
    let t = Instant::now();
    while client.status() == charlotte_provider::Status::Busy && t.elapsed() < READY_WAIT {
        std::thread::sleep(Duration::from_millis(100));
    }
    let then = client.run(&a.row, &a.action, RUN_TIMEOUT).map_err(|e| e.to_string())?;
    Ok((then, client.pushes()))
}

/// "Search lisette": typing the app's name or keyword offers its keyword.
pub struct Commands;

impl Source for Commands {
    fn query(&self, query: &str) -> Vec<Item> {
        let mut q = crate::matcher::Query::new(query);
        all()
            .into_iter()
            .filter_map(|p| {
                let title = p.manifest.command_title.clone().unwrap_or_else(|| format!("Search {}", p.manifest.title));
                let score = [title.as_str(), p.manifest.title.as_str(), p.keyword.as_str()]
                    .into_iter()
                    .filter_map(|n| q.score(n))
                    .max()?;
                let description = if p.manifest.description.is_empty() {
                    String::new()
                } else {
                    format!("{} · ", p.manifest.description)
                };
                Some(Item {
                    title,
                    subtitle: format!("{description}or type “{} ”", p.keyword),
                    score,
                    action: Action::TypeKeyword(p.keyword.clone()),
                    icon: Some(Icon::Symbol("search".into())),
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
    fn static_rows_fill_and_filter() {
        let row = |id: &str, title: &str, subtitle: &str| Row {
            id: id.into(),
            title: title.into(),
            subtitle: subtitle.into(),
            icon: None,
            actions: vec![charlotte_provider::Action { id: "run".into(), title: "Run".into(), shortcut: None }],
        };
        let mut manifest = Manifest::new("louise", "하루", "dev.example", "/tmp/x.sock".into(), "haru");
        manifest.static_rows = vec![
            row("cmd:settings", "Settings…", ""),
            row("say:{query}", "Say to 하루", "{query}"),
            row("cmd:log", "Show Log", ""),
        ];
        let p = Provider { manifest, keyword: "haru".into() };
        let ids = |q: &str| static_rows(&p, q).into_iter().map(|r| r.id).collect::<Vec<_>>();
        // Nothing typed: the commands, not the message.
        assert_eq!(ids(""), ["cmd:settings", "cmd:log"]);
        // The message first, then the commands that match.
        assert_eq!(ids(" settings "), ["say:settings", "cmd:settings"]);
        assert_eq!(ids("how was your day"), ["say:how was your day"]);
        assert_eq!(static_rows(&p, "hi")[0].subtitle, "hi");
    }
}
