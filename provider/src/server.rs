//! The provider's side: listen on the socket, check each peer, and answer
//! requests through a [`Handler`].

use crate::protocol::{Reply, Request, RequestBody, Row, Status, Then, MAX_LINE, VERSION};
use crate::{Manifest, Trust};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// What the app answers with. It is called on the server's connection
/// threads, never on the app's own: hand the work to wherever the app's
/// state lives and wait for the answer.
pub trait Handler: Send + Sync + 'static {
    fn status(&self) -> Status;
    /// Rows for `query` (the text after the keyword, maybe empty), best
    /// first. Keep it fast: Charlotte asks on every pause in typing and
    /// drops answers slower than 300 ms.
    fn search(&self, query: &str) -> Vec<Row>;
    /// Carry out `action` on `row`. Check that the action is one the row
    /// offers; an unknown one is an error, never a fallback. Long work
    /// (an unlock) should start and return at once with [`Then::Refresh`],
    /// then report through [`Server::notify`].
    fn run(&self, row: &str, action: &str) -> Result<Then, String>;
    /// A connection was refused (the peer failed the signature check).
    fn rejected(&self, _reason: &str) {}
}

pub struct Server {
    inner: Arc<Inner>,
}

struct Inner {
    socket: PathBuf,
    stop: AtomicBool,
    connections: Mutex<Vec<Weak<Mutex<UnixStream>>>>,
}

impl Server {
    /// Listen on the manifest's socket and install the manifest. Fails if
    /// another process is already listening there.
    pub fn start(manifest: &Manifest, trust: Trust, handler: Arc<dyn Handler>) -> std::io::Result<Server> {
        if let Some(problem) = manifest.problem() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, problem));
        }
        let socket = manifest.socket.clone();
        if let Some(dir) = socket.parent() {
            std::fs::create_dir_all(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        if socket.exists() {
            if UnixStream::connect(&socket).is_ok() {
                return Err(std::io::Error::new(std::io::ErrorKind::AddrInUse, "another instance is listening"));
            }
            std::fs::remove_file(&socket)?;
        }
        let listener = UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        manifest.install()?;
        let inner = Arc::new(Inner { socket, stop: AtomicBool::new(false), connections: Mutex::new(vec![]) });
        let accept = inner.clone();
        std::thread::Builder::new().name("charlotte-provider".into()).spawn(move || {
            for stream in listener.incoming() {
                if accept.stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let (inner, trust, handler) = (accept.clone(), trust.clone(), handler.clone());
                std::thread::spawn(move || serve(stream, &trust, &*handler, &inner));
            }
        })?;
        Ok(Server { inner })
    }

    /// How many connections are being served (for tests and debugging).
    pub fn connections(&self) -> usize {
        let mut connections = self.inner.connections.lock().unwrap();
        connections.retain(|w| w.strong_count() > 0);
        connections.len()
    }

    /// Tell every connected Charlotte the status changed.
    pub fn notify(&self, status: Status) {
        let line = line(&Reply::Status { status });
        let mut connections = self.inner.connections.lock().unwrap();
        connections.retain(|w| w.strong_count() > 0);
        for c in connections.iter().filter_map(Weak::upgrade) {
            let _ = c.lock().unwrap().write_all(&line);
        }
    }
}

impl Drop for Server {
    /// Stop listening, close every connection and remove the socket (the
    /// manifest stays, so Charlotte can start the app again).
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.inner.socket);
        for c in self.inner.connections.lock().unwrap().iter().filter_map(Weak::upgrade) {
            let _ = c.lock().unwrap().shutdown(std::net::Shutdown::Both);
        }
        let _ = std::fs::remove_file(&self.inner.socket);
    }
}

fn line(reply: &Reply) -> Vec<u8> {
    let mut v = serde_json::to_vec(reply).unwrap();
    v.push(b'\n');
    v
}

/// Reads a socket by waiting in poll() with a timeout before each read.
/// On macOS a thread blocked in recv on a Unix socket can miss the peer's
/// shutdown while the socket is also being written (zettels:
/// findings/macos-unix-socket-lost-wakeup.md); poll sees it. `stopped`
/// ends the read from this side (checked every 250 ms).
pub(crate) struct PollRead {
    pub stream: UnixStream,
    pub stopped: Box<dyn Fn() -> bool + Send>,
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

extern "C" {
    fn poll(fds: *mut PollFd, n: u32, timeout_ms: i32) -> i32;
}

impl Read for PollRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::os::fd::AsRawFd;
        const POLLIN: i16 = 0x1;
        loop {
            if (self.stopped)() {
                return Ok(0);
            }
            let mut fd = PollFd { fd: self.stream.as_raw_fd(), events: POLLIN, revents: 0 };
            let n = unsafe { poll(&mut fd, 1, 250) };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            // Readable, hung up or failed: the read says which.
            if n > 0 {
                return self.stream.read(buf);
            }
        }
    }
}

/// Read one line of at most [`MAX_LINE`] bytes (None at the end or on an
/// overlong line).
pub(crate) fn read_line(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> Option<()> {
    buf.clear();
    let n = reader.by_ref().take(MAX_LINE as u64 + 1).read_until(b'\n', buf).ok()?;
    if n == 0 || buf.len() > MAX_LINE {
        return None;
    }
    Some(())
}

fn serve(stream: UnixStream, trust: &Trust, handler: &dyn Handler, inner: &Arc<Inner>) {
    if inner.stop.load(Ordering::SeqCst) {
        return;
    }
    // Checked on every connection; a peer that fails gets no reply at all.
    if let Err(reason) = trust.check(&stream) {
        handler.rejected(&reason);
        return;
    }
    let Ok(read) = stream.try_clone() else { return };
    let writer = Arc::new(Mutex::new(stream));
    let server = inner.clone();
    let mut reader =
        BufReader::new(PollRead { stream: read, stopped: Box::new(move || server.stop.load(Ordering::SeqCst)) });
    let mut buf = Vec::new();
    let send = |reply: Reply| writer.lock().unwrap().write_all(&line(&reply)).is_ok();

    // Hello first; status pushes only go to connections that said it.
    let Some(()) = read_line(&mut reader, &mut buf) else { return };
    match serde_json::from_slice::<Request>(&buf) {
        Ok(Request { id, body: RequestBody::Hello { .. } }) => {
            if !send(Reply::Hello { id, version: VERSION, status: handler.status() }) {
                return;
            }
        }
        Ok(Request { id, .. }) => {
            send(Reply::Error { id, message: "hello first".into() });
            return;
        }
        Err(_) => return,
    }
    inner.connections.lock().unwrap().push(Arc::downgrade(&writer));

    while read_line(&mut reader, &mut buf).is_some() {
        let Ok(request) = serde_json::from_slice::<Request>(&buf) else {
            // Without an id there is nothing to answer.
            continue;
        };
        let id = request.id;
        let reply = match request.body {
            RequestBody::Hello { .. } => Reply::Hello { id, version: VERSION, status: handler.status() },
            RequestBody::Search { query } => Reply::Rows { id, rows: handler.search(&query) },
            RequestBody::Run { row, action } => match handler.run(&row, &action) {
                Ok(then) => Reply::Done { id, then },
                Err(message) => Reply::Error { id, message },
            },
        };
        if !send(reply) {
            break;
        }
    }
}
