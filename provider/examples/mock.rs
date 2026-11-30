//! A provider with made-up entries, for trying Charlotte and the protocol.
//!
//!   cargo run -p charlotte-provider --example mock            # debug: trusts any process of yours
//!   MOCK_LOCKED=1 cargo run -p charlotte-provider --example mock
//!
//! A release build trusts only Charlotte signed by your team, so sign it
//! first (codesign -s "Apple Development" --identifier com.example.mock ...).
//! It never touches the clipboard: actions are printed instead.

use charlotte_provider::{Action, Handler, Manifest, Row, Server, Status, Then, Trust};
use std::sync::{Arc, Mutex};

const ENTRIES: &[(&str, &str, &str, bool)] = &[
    ("1", "GitHub", "octocat", true),
    ("2", "Example Bank", "jane@example.com", true),
    ("3", "Mail", "jane@example.com", false),
    ("4", "Wiki", "jane", false),
];

struct Mock {
    status: Mutex<Status>,
    server: Mutex<Option<std::sync::Weak<Server>>>,
}

impl Handler for Mock {
    fn status(&self) -> Status {
        *self.status.lock().unwrap()
    }

    fn search(&self, query: &str) -> Vec<Row> {
        let action = |id: &str, title: &str, shortcut: Option<&str>| Action {
            id: id.into(),
            title: title.into(),
            shortcut: shortcut.map(Into::into),
        };
        if self.status() == Status::Locked {
            return vec![Row {
                id: "unlock".into(),
                title: "Unlock Mock Vault".into(),
                subtitle: "Locked".into(),
                icon: Some("lock".into()),
                actions: vec![action("unlock", "Unlock", None)],
            }];
        }
        let q = query.to_lowercase();
        ENTRIES
            .iter()
            .filter(|(_, name, user, _)| name.to_lowercase().contains(&q) || user.contains(&q))
            .map(|&(id, name, user, totp)| {
                let mut actions =
                    vec![action("password", "Copy Password", None), action("username", "Copy Username", Some("cmd+u"))];
                if totp {
                    actions.push(action("totp", "Copy Code", Some("cmd+t")));
                }
                actions.push(action("open", "Open in Mock", Some("cmd+o")));
                Row {
                    id: id.into(),
                    title: name.into(),
                    subtitle: user.into(),
                    icon: Some("key-round".into()),
                    actions,
                }
            })
            .collect()
    }

    fn run(&self, row: &str, action: &str) -> Result<Then, String> {
        if row == "unlock" && action == "unlock" {
            let server = self.server.lock().unwrap().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(800));
                if let Some(s) = server.and_then(|w| w.upgrade()) {
                    eprintln!("mock: unlocked");
                    s.notify(Status::Ready);
                }
            });
            *self.status.lock().unwrap() = Status::Ready;
            return Ok(Then::Refresh);
        }
        let Some(&(_, name, _, totp)) = ENTRIES.iter().find(|e| e.0 == row) else {
            return Err(format!("no row {row:?}"));
        };
        let then = match action {
            "password" | "username" => Then::Close,
            "totp" if totp => Then::Close,
            "open" => Then::Hide,
            _ => return Err(format!("{name} has no action {action:?}")),
        };
        eprintln!("mock: {action} on {name}");
        Ok(then)
    }

    fn rejected(&self, reason: &str) {
        eprintln!("mock: refused a connection: {reason}");
    }
}

fn main() {
    let name = std::env::var("MOCK_NAME").unwrap_or_else(|_| "mock".into());
    let socket = std::env::var_os("MOCK_SOCKET")
        .map(Into::into)
        .unwrap_or_else(|| charlotte_provider::default_socket("charlotte-mock"));
    let mut manifest = Manifest::new(&name, "Mock Vault", "com.example.charlotte-mock", socket, "mock");
    manifest.description = "Made-up passwords, for testing".into();
    #[cfg(debug_assertions)]
    let trust = Trust::same_user_for_development();
    #[cfg(not(debug_assertions))]
    let trust = Trust::same_team(charlotte_provider::CHARLOTTE_ID);
    let locked = std::env::var_os("MOCK_LOCKED").is_some();
    let mock = Arc::new(Mock {
        status: Mutex::new(if locked { Status::Locked } else { Status::Ready }),
        server: Mutex::new(None),
    });
    let server = Arc::new(Server::start(&manifest, trust, mock.clone()).expect("start"));
    *mock.server.lock().unwrap() = Some(Arc::downgrade(&server));
    eprintln!("mock: listening on {}", manifest.socket.display());
    loop {
        std::thread::park();
    }
}
