//! How Charlotte finds a provider: a JSON file in
//! `~/Library/Application Support/charlotte/providers/<name>.json`.
//!
//! The manifest only says where to connect and how to start the app. It is
//! not trusted: who may connect is decided by code signatures
//! ([`crate::Trust`]), never by anything in this file.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub protocol: u32,
    /// Lowercase letters, digits and '-': the file name and Charlotte's key.
    pub name: String,
    /// Shown in Charlotte ("lisette").
    pub title: String,
    /// What the rows are ("Passwords and codes").
    #[serde(default)]
    pub description: String,
    /// The app's bundle id. Charlotte starts it with `open -g -b` when the
    /// socket isn't there, and requires this identifier in its signature.
    pub bundle_id: String,
    /// The Unix socket the app listens on (an absolute path under 104 bytes).
    pub socket: PathBuf,
    /// Typed before the query to search this provider ("pw github"). The
    /// user may change it in Charlotte.
    pub keyword: String,
    /// The panel row that offers the keyword, when "Search <title>" doesn't
    /// fit ("Talk to 하루").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_title: Option<String>,
}

/// Where manifests live (`$HOME` is honoured, for tests).
pub fn dir() -> PathBuf {
    home().join("Library/Application Support/charlotte/providers")
}

pub(crate) fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// A good default socket path for an app: in its own Application Support
/// folder.
pub fn default_socket(app_folder: &str) -> PathBuf {
    home().join("Library/Application Support").join(app_folder).join("charlotte.sock")
}

impl Manifest {
    pub fn new(name: &str, title: &str, bundle_id: &str, socket: PathBuf, keyword: &str) -> Manifest {
        Manifest {
            protocol: crate::VERSION,
            name: name.into(),
            title: title.into(),
            description: String::new(),
            bundle_id: bundle_id.into(),
            socket,
            keyword: keyword.into(),
            command_title: None,
        }
    }

    pub fn path(&self) -> PathBuf {
        dir().join(format!("{}.json", self.name))
    }

    /// What is wrong with it, if anything.
    pub fn problem(&self) -> Option<String> {
        if self.name.is_empty() || !self.name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Some(format!("name {:?}: use lowercase letters, digits and '-'", self.name));
        }
        if self.bundle_id.is_empty() {
            return Some("bundle_id is empty".into());
        }
        if self.keyword.trim().is_empty() || self.keyword.contains(char::is_whitespace) {
            return Some(format!("keyword {:?}: one word", self.keyword));
        }
        // sockaddr_un's sun_path is 104 bytes with the terminating NUL.
        if self.socket.as_os_str().len() >= 104 {
            return Some(format!("socket path is {} bytes; it must be under 104", self.socket.as_os_str().len()));
        }
        if !self.socket.is_absolute() {
            return Some("socket path must be absolute".into());
        }
        None
    }

    /// Write it (atomically) so Charlotte finds the provider.
    pub fn install(&self) -> std::io::Result<()> {
        if let Some(problem) = self.problem() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, problem));
        }
        let path = self.path();
        std::fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).unwrap())?;
        std::fs::rename(tmp, path)
    }

    /// Remove it (the user turned the integration off).
    pub fn uninstall(name: &str) -> std::io::Result<()> {
        match std::fs::remove_file(dir().join(format!("{name}.json"))) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    pub fn read(path: &Path) -> Result<Manifest, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let m: Manifest = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        if let Some(p) = m.problem() {
            return Err(p);
        }
        Ok(m)
    }

    /// Every manifest in [`dir`], with the ones that don't read.
    pub fn all() -> Vec<Result<Manifest, (PathBuf, String)>> {
        let Ok(entries) = std::fs::read_dir(dir()) else { return vec![] };
        let mut paths: Vec<PathBuf> =
            entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
        paths.sort();
        paths.into_iter().map(|p| Manifest::read(&p).map_err(|e| (p, e))).collect()
    }
}
