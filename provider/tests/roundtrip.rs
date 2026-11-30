//! Server and client over a real socket (debug trust: same user).

use charlotte_provider::*;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

struct Vault(Mutex<Status>);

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
    let dir = std::env::temp_dir().join(format!("cp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Manifests go under $HOME; keep them out of the real one.
    std::env::set_var("HOME", &dir);
    let socket = dir.join("s.sock");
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
    assert_eq!(client.status(), Status::Locked);
    assert!(client.search("git", Duration::from_secs(1)).unwrap().is_empty());

    drop(server);
    assert!(!socket.exists());
    std::thread::sleep(Duration::from_millis(100));
    assert!(matches!(client.search("git", Duration::from_secs(1)), Err(Error::Closed) | Err(Error::Io(_))));
    let _ = std::fs::remove_dir_all(&dir);
}
