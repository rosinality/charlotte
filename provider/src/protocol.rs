//! The messages: one JSON object per line, each way.
//!
//! Charlotte sends requests, each with an `id`; the provider answers each
//! with a reply carrying the same `id`. The provider may also send `status`
//! at any time (no `id`) when its state changes, so Charlotte drops rows that
//! no longer hold (a vault that just locked).

use serde::{Deserialize, Serialize};

/// The protocol version both sides speak.
pub const VERSION: u32 = 1;

/// The longest line either side accepts (a guard against a broken peer).
pub const MAX_LINE: usize = 1 << 20;

/// The longest row id (it may carry text, such as a message to send).
pub const MAX_ROW_ID: usize = 16 * 1024;

/// Charlotte to the provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub body: RequestBody,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RequestBody {
    /// First on every connection.
    Hello { version: u32 },
    /// The text typed after the provider's keyword (may be empty).
    Search { query: String },
    /// Carry out one of a row's actions.
    Run { row: String, action: String },
}

/// The provider to Charlotte.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Hello {
        id: u64,
        version: u32,
        status: Status,
    },
    Rows {
        id: u64,
        rows: Vec<Row>,
    },
    Done {
        id: u64,
        then: Then,
    },
    Error {
        id: u64,
        message: String,
    },
    /// Pushed whenever the state changes (no request).
    Status {
        status: Status,
    },
}

impl Reply {
    pub fn id(&self) -> Option<u64> {
        match self {
            Reply::Hello { id, .. } | Reply::Rows { id, .. } | Reply::Done { id, .. } | Reply::Error { id, .. } => {
                Some(*id)
            }
            Reply::Status { .. } => None,
        }
    }
}

/// Whether the provider can answer searches. Whatever the status, a search
/// gets an answer: a locked provider answers with its own "Unlock" row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ready,
    Locked,
    SignedOut,
    Busy,
}

/// One result row. It carries what to show, never a secret: the provider
/// carries out its actions itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// Unique among the rows of one reply; sent back in `run`.
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    /// A Lucide icon name ("key-round", "lock"); Charlotte shows the app's
    /// icon when it is missing or unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// At least one. The first is what ↩ does; all are listed under ⌘K.
    pub actions: Vec<Action>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Action {
    /// Sent back in `run`.
    pub id: String,
    /// "Copy Password".
    pub title: String,
    /// A shortcut in the panel, like "cmd+u" (optional; ↩ is always the
    /// first action's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
}

/// What Charlotte does after an action is carried out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Then {
    /// Close the panel and give the keyboard back to the app before.
    Close,
    /// Close the panel, give the keyboard back, and paste (⌘V) what the
    /// provider just put on the clipboard.
    Paste,
    /// Close the panel without giving focus back (the provider brought up
    /// its own window).
    Hide,
    /// Keep the panel open and search again (after an unlock started, say;
    /// a `status` push follows when it finishes).
    Refresh,
    /// Keep the panel as it is.
    Stay,
}

impl Row {
    /// What is wrong with this row, if anything.
    pub fn problem(&self) -> Option<String> {
        if self.id.is_empty() {
            return Some("a row has an empty id".into());
        }
        if self.id.len() > MAX_ROW_ID {
            return Some(format!("a row id is {} bytes; at most {MAX_ROW_ID}", self.id.len()));
        }
        if self.title.trim().is_empty() {
            return Some(format!("row {:?} has no title", self.id));
        }
        if self.actions.is_empty() {
            return Some(format!("row {:?} has no actions", self.id));
        }
        let mut seen = std::collections::HashSet::new();
        for a in &self.actions {
            if a.id.is_empty() || a.title.trim().is_empty() {
                return Some(format!("row {:?} has an action without id or title", self.id));
            }
            if !seen.insert(&a.id) {
                return Some(format!("row {:?} has action {:?} twice", self.id, a.id));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_format() {
        let r = Request { id: 3, body: RequestBody::Search { query: "git".into() } };
        assert_eq!(serde_json::to_string(&r).unwrap(), r#"{"id":3,"type":"search","query":"git"}"#);
        let back: Request = serde_json::from_str(r#"{"type":"run","id":4,"row":"a","action":"password"}"#).unwrap();
        assert_eq!(back.body, RequestBody::Run { row: "a".into(), action: "password".into() });
        let reply = Reply::Done { id: 4, then: Then::Paste };
        assert_eq!(serde_json::to_string(&reply).unwrap(), r#"{"type":"done","id":4,"then":"paste"}"#);
        let s: Reply = serde_json::from_str(r#"{"type":"status","status":"signed_out"}"#).unwrap();
        assert_eq!(s, Reply::Status { status: Status::SignedOut });
        let row: Row =
            serde_json::from_str(r#"{"id":"x","title":"GitHub","actions":[{"id":"copy","title":"Copy"}]}"#).unwrap();
        assert_eq!(row.subtitle, "");
        assert!(row.problem().is_none());
    }
}
