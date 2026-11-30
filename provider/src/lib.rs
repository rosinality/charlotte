//! Charlotte's provider protocol: an app adds rows to Charlotte's panel.
//!
//! The app installs a [`Manifest`] and listens on a Unix socket
//! ([`Server`]); Charlotte connects when its panel opens ([`Client`]),
//! searches as the user types after the app's keyword, and asks the app to
//! carry out an action on a row. Rows carry no secrets: the app does the
//! work itself (copies a password, opens its window) and tells Charlotte
//! what to do next ([`Then`]). Both sides check the other's code signature
//! on every connection ([`Trust`]).
//!
//! See `docs/providers.md` in the charlotte repository for the guide.

mod client;
mod manifest;
mod protocol;
mod server;
mod trust;

pub use client::{Client, Error};
pub use manifest::{default_socket, dir as manifests_dir, Manifest};
pub use protocol::{Action, Reply, Request, RequestBody, Row, Status, Then, MAX_LINE, MAX_ROW_ID, VERSION};
pub use server::{Handler, Server};
pub use trust::{own_team, Trust};

/// Charlotte's bundle identifier: what a provider trusts.
pub const CHARLOTTE_ID: &str = "com.rosinality.charlotte";
