//! Server and client over a real socket (debug trust: same user).
#![cfg(debug_assertions)]

use charlotte_provider::*;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

struct Vault(Mutex<Status>);

/// One scratch $HOME for every test (manifests go under it; tests run in
/// parallel, so it is set once).
fn scratch() -> std::path::PathBuf {
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("cp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        dir
    })
    .clone()
}

impl Handler for Vault {
    fn status(&self) -> Status {
        *self.0.lock().unwrap()
    }
    fn search(&self, query: &str) -> Vec<Row> {
        if self.status() == Status::Locked {
            return vec![];
        }
        ["GitHub", "Mail"]
            .iter()
            .filter(|n| n.to_lowercase().contains(&query.to_lowercase()))
            .map(|n| Row {
                id: n.to_lowercase(),
                title: n.to_string(),
                subtitle: String::new(),
                icon: None,
                actions: vec![Action { id: "copy".into(), title: "Copy".into(), shortcut: None }],
            })
            .collect()
    }
    fn run(&self, row: &str, action: &str) -> Result<Then, String> {
        match (row, action) {
            ("github" | "mail", "copy") => Ok(Then::Close),
            _ => Err(format!("no {action} on {row}")),
        }
    }
}

#[test]
fn search_run_and_status_push() {
    let socket = scratch().join("s.sock");
    let manifest = Manifest::new("test", "Test", "com.example.test", socket.clone(), "t");
    let vault = Arc::new(Vault(Mutex::new(Status::Ready)));
    let server = Server::start(&manifest, Trust::same_user_for_development(), vault.clone()).unwrap();
    assert!(manifest.path().exists());
    // A second instance can't take the socket.
    assert!(Server::start(&manifest, Trust::same_user_for_development(), vault.clone()).is_err());

    let (tx, rx) = mpsc::channel();
    let client = Client::connect(&socket, &Trust::same_user_for_development(), Duration::from_secs(1), move |s| {
        let _ = tx.send(s);
    })
    .unwrap();
    assert_eq!(client.status(), Status::Ready);
    let rows = client.search("git", Duration::from_secs(1)).unwrap();
    assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["GitHub"]);
    assert_eq!(client.run("github", "copy", Duration::from_secs(1)).unwrap(), Then::Close);
    assert!(matches!(client.run("github", "delete", Duration::from_secs(1)), Err(Error::Provider(_))));

    *vault.0.lock().unwrap() = Status::Locked;
    server.notify(Status::Locked);
    assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(), Status::Locked);
    assert_eq!(client.pushes(), 1);
    assert_eq!(client.status(), Status::Locked);
    assert!(client.search("git", Duration::from_secs(1)).unwrap().is_empty());

    drop(server);
    assert!(!socket.exists());
    std::thread::sleep(Duration::from_millis(100));
    assert!(matches!(client.search("git", Duration::from_secs(1)), Err(Error::Closed) | Err(Error::Io(_))));
}

#[test]
fn connections_end_while_pushes_are_written() {
    let socket = scratch().join("stress.sock");
    let manifest = Manifest::new("stress", "Stress", "com.example.stress", socket.clone(), "s");
    let vault = Arc::new(Vault(Mutex::new(Status::Ready)));
    let server = Arc::new(Server::start(&manifest, Trust::same_user_for_development(), vault).unwrap());
    let pusher = {
        let server = server.clone();
        std::thread::spawn(move || {
            for _ in 0..2000 {
                server.notify(Status::Ready);
                std::thread::sleep(Duration::from_micros(200));
            }
        })
    };
    for _ in 0..150 {
        let client =
            Client::connect(&socket, &Trust::same_user_for_development(), Duration::from_secs(1), |_| {}).unwrap();
        client.search("g", Duration::from_secs(1)).unwrap();
    }
    pusher.join().unwrap();
    // Every connection's thread saw its client go.
    let t = std::time::Instant::now();
    while server.connections() > 0 && t.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(server.connections(), 0);
}

/// Pushes a status while handling `run`, before its reply (as lisette does
/// when an unlock starts).
struct PushesFirst(Mutex<Option<Arc<Server>>>);

impl Handler for PushesFirst {
    fn status(&self) -> Status {
        Status::Locked
    }
    fn search(&self, _: &str) -> Vec<Row> {
        vec![]
    }
    fn run(&self, _: &str, _: &str) -> Result<Then, String> {
        if let Some(server) = self.0.lock().unwrap().as_ref() {
            server.notify(Status::Locked);
        }
        Ok(Then::Refresh)
    }
}

#[test]
fn a_push_before_the_reply_is_counted_by_it() {
    let socket = scratch().join("order.sock");
    let manifest = Manifest::new("order", "Order", "com.example.order", socket.clone(), "o");
    let handler = Arc::new(PushesFirst(Mutex::new(None)));
    let server = Arc::new(Server::start(&manifest, Trust::same_user_for_development(), handler.clone()).unwrap());
    *handler.0.lock().unwrap() = Some(server.clone());
    let client = Client::connect(&socket, &Trust::same_user_for_development(), Duration::from_secs(1), |_| {}).unwrap();
    for i in 1..=50 {
        assert_eq!(client.run("unlock", "unlock", Duration::from_secs(1)).unwrap(), Then::Refresh);
        // Charlotte waits for a push numbered above this one.
        assert_eq!(client.pushes(), i);
    }
    *handler.0.lock().unwrap() = None;
}
