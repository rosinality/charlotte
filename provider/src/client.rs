//! Charlotte's side: connect, check the provider, and send requests.

use crate::protocol::{Reply, Request, RequestBody, Row, Status, Then, VERSION};
use crate::server::{read_line, PollRead};
use crate::Trust;
use std::collections::HashMap;
use std::io::{BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug)]
pub enum Error {
    /// The socket isn't there or nobody listens (the app isn't running).
    NotRunning(std::io::Error),
    Io(std::io::Error),
    /// The provider failed the signature check.
    Untrusted(String),
    /// The provider broke the protocol.
    Protocol(String),
    /// The provider said no.
    Provider(String),
    Timeout,
    /// The connection closed.
    Closed,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotRunning(e) => write!(f, "not running ({e})"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Untrusted(why) => write!(f, "not trusted: {why}"),
            Error::Protocol(why) => write!(f, "protocol: {why}"),
            Error::Provider(why) => write!(f, "{why}"),
            Error::Timeout => write!(f, "timed out"),
            Error::Closed => write!(f, "connection closed"),
        }
    }
}

impl std::error::Error for Error {}

type Pending = Arc<Mutex<HashMap<u64, mpsc::Sender<Reply>>>>;

pub struct Client {
    writer: Mutex<UnixStream>,
    next: AtomicU64,
    pending: Pending,
    alive: Arc<AtomicBool>,
    /// Set on drop: ends the reader thread.
    closed: Arc<AtomicBool>,
    status: Arc<Mutex<Status>>,
    pushes: Arc<AtomicU64>,
}

impl Client {
    /// Connect, check the provider's signature, and say hello. `on_status`
    /// runs on the reader thread whenever the provider pushes a status, in
    /// the order sent and before any later line is read (see
    /// [`Client::pushes`]).
    pub fn connect(
        socket: &Path,
        trust: &Trust,
        timeout: Duration,
        on_status: impl Fn(Status) + Send + 'static,
    ) -> Result<Client, Error> {
        let stream = UnixStream::connect(socket).map_err(Error::NotRunning)?;
        trust.check(&stream).map_err(Error::Untrusted)?;
        let read = stream.try_clone().map_err(Error::Io)?;
        let pending: Pending = Default::default();
        let alive = Arc::new(AtomicBool::new(true));
        let closed = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(Status::Busy));
        let pushes = Arc::new(AtomicU64::new(0));
        {
            let (pending, alive, status) = (pending.clone(), alive.clone(), status.clone());
            let pushes = pushes.clone();
            let closed = closed.clone();
            std::thread::Builder::new()
                .name("charlotte-provider-client".into())
                .spawn(move || {
                    let mut reader = BufReader::new(PollRead {
                        stream: read,
                        stopped: Box::new(move || closed.load(Ordering::SeqCst)),
                    });
                    let mut buf = Vec::new();
                    while read_line(&mut reader, &mut buf).is_some() {
                        let Ok(reply) = serde_json::from_slice::<Reply>(&buf) else { continue };
                        match reply.id() {
                            Some(id) => {
                                if let Some(tx) = pending.lock().unwrap().remove(&id) {
                                    let _ = tx.send(reply);
                                }
                            }
                            None => {
                                if let Reply::Status { status: s } = reply {
                                    *status.lock().unwrap() = s;
                                    pushes.fetch_add(1, Ordering::SeqCst);
                                    on_status(s);
                                }
                            }
                        }
                    }
                    alive.store(false, Ordering::SeqCst);
                    // Waiting requests see the connection close.
                    pending.lock().unwrap().clear();
                })
                .map_err(Error::Io)?;
        }
        let client =
            Client { writer: Mutex::new(stream), next: AtomicU64::new(1), pending, alive, closed, status, pushes };
        match client.request(RequestBody::Hello { version: VERSION }, timeout)? {
            Reply::Hello { version, status, .. } => {
                if version != VERSION {
                    return Err(Error::Protocol(format!("provider speaks version {version}, not {VERSION}")));
                }
                *client.status.lock().unwrap() = status;
                Ok(client)
            }
            other => Err(Error::Protocol(format!("expected hello, got {other:?}"))),
        }
    }

    pub fn status(&self) -> Status {
        *self.status.lock().unwrap()
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    fn request(&self, body: RequestBody, timeout: Duration) -> Result<Reply, Error> {
        if !self.is_alive() {
            return Err(Error::Closed);
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let mut line = serde_json::to_vec(&Request { id, body }).unwrap();
        line.push(b'\n');
        if let Err(e) = self.writer.lock().unwrap().write_all(&line) {
            self.pending.lock().unwrap().remove(&id);
            return Err(Error::Io(e));
        }
        match rx.recv_timeout(timeout) {
            Ok(Reply::Error { message, .. }) => Err(Error::Provider(message)),
            Ok(reply) => Ok(reply),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // A late answer finds no one waiting and is dropped.
                self.pending.lock().unwrap().remove(&id);
                Err(Error::Timeout)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(Error::Closed),
        }
    }

    pub fn search(&self, query: &str, timeout: Duration) -> Result<Vec<Row>, Error> {
        match self.request(RequestBody::Search { query: query.into() }, timeout)? {
            Reply::Rows { rows, .. } => Ok(rows),
            other => Err(Error::Protocol(format!("expected rows, got {other:?}"))),
        }
    }

    /// How many status pushes have been read. Lines are read in order, so
    /// right after a reply this counts every push sent before it: a push
    /// numbered higher came after the reply.
    pub fn pushes(&self) -> u64 {
        self.pushes.load(Ordering::SeqCst)
    }

    pub fn run(&self, row: &str, action: &str, timeout: Duration) -> Result<Then, Error> {
        match self.request(RequestBody::Run { row: row.into(), action: action.into() }, timeout)? {
            Reply::Done { then, .. } => Ok(then),
            other => Err(Error::Protocol(format!("expected done, got {other:?}"))),
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.writer.lock().unwrap().shutdown(std::net::Shutdown::Both);
    }
}
