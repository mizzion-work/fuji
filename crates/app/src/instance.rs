//! Single instance: the first Fuji listens on `<config>/fuji/instance.sock`;
//! a second `fuji [path…]` sends its paths there and exits.
//!
//! Protocol: one JSON object per line (newline-delimited JSON). The client
//! sends a [`Request`] and reads one [`Reply`] line. A socket file with no
//! listener (left by a crash) is stale: it is removed and re-bound.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Paths to open (absolute, already resolved by the sender).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Request {
    pub paths: Vec<PathBuf>,
    pub new_window: bool,
}

/// The running instance's answer.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Reply {
    pub ok: bool,
    pub error: Option<String>,
}

/// How long a client waits for the running instance.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

/// `<config dir>/fuji/instance.sock`.
pub fn default_socket_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("fuji").join("instance.sock"))
}

/// Result of [`send`].
#[derive(Debug, PartialEq, Eq)]
pub enum Sent {
    /// The running instance took the request.
    Delivered,
    /// Nobody listens (no socket, or a stale one).
    NoInstance,
}

#[cfg(unix)]
pub use unix_impl::*;

#[cfg(unix)]
mod unix_impl {
    use super::*;
    use std::os::unix::net::{UnixListener, UnixStream};

    /// Sends `req` to the instance listening on `socket`.
    pub fn send(socket: &Path, req: &Request) -> std::io::Result<Sent> {
        let mut stream = match UnixStream::connect(socket) {
            Ok(s) => s,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) =>
            {
                return Ok(Sent::NoInstance);
            }
            Err(e) => return Err(e),
        };
        stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
        stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
        let mut line = serde_json::to_vec(req).map_err(std::io::Error::other)?;
        line.push(b'\n');
        stream.write_all(&line)?;
        stream.flush()?;
        let mut reply = String::new();
        BufReader::new(&stream).read_line(&mut reply)?;
        let reply: Reply = serde_json::from_str(reply.trim()).map_err(std::io::Error::other)?;
        if reply.ok {
            Ok(Sent::Delivered)
        } else {
            Err(std::io::Error::other(
                reply.error.unwrap_or_else(|| "refused".into()),
            ))
        }
    }

    /// The listening side, owned by the running app. Dropping it stops the
    /// listener and removes the socket file.
    pub struct InstanceServer {
        socket: PathBuf,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl InstanceServer {
        /// Binds `socket` and calls `on_request` (on the listener thread)
        /// for each request. Fails with `AddrInUse` if another instance
        /// answers on it; a stale socket file is replaced.
        pub fn bind(
            socket: &Path,
            on_request: impl Fn(Request) + Send + 'static,
        ) -> std::io::Result<Self> {
            if let Some(dir) = socket.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let listener = match UnixListener::bind(socket) {
                Ok(l) => l,
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                    if UnixStream::connect(socket).is_ok() {
                        return Err(e);
                    }
                    // Stale: nobody listens.
                    std::fs::remove_file(socket)?;
                    UnixListener::bind(socket)?
                }
                Err(e) => return Err(e),
            };
            let stop = Arc::new(AtomicBool::new(false));
            let thread = {
                let stop = stop.clone();
                std::thread::Builder::new()
                    .name("fuji-instance".into())
                    .spawn(move || {
                        for conn in listener.incoming() {
                            if stop.load(Ordering::SeqCst) {
                                break;
                            }
                            if let Ok(stream) = conn {
                                handle(stream, &on_request);
                            }
                        }
                    })?
            };
            Ok(Self {
                socket: socket.to_path_buf(),
                stop,
                thread: Some(thread),
            })
        }

        #[cfg(test)]
        pub fn socket_path(&self) -> &Path {
            &self.socket
        }
    }

    fn handle(stream: UnixStream, on_request: &impl Fn(Request)) {
        let _ = stream.set_read_timeout(Some(CLIENT_TIMEOUT));
        let _ = stream.set_write_timeout(Some(CLIENT_TIMEOUT));
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return; // wake-up connection or client gave up
        }
        let reply = match serde_json::from_str::<Request>(line.trim()) {
            Ok(req) => {
                on_request(req);
                Reply {
                    ok: true,
                    error: None,
                }
            }
            Err(e) => Reply {
                ok: false,
                error: Some(format!("bad request: {e}")),
            },
        };
        if let Ok(mut out) = serde_json::to_vec(&reply) {
            out.push(b'\n');
            let mut w = &stream;
            let _ = w.write_all(&out);
        }
    }

    impl Drop for InstanceServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = UnixStream::connect(&self.socket); // wake the accept loop
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
            let _ = std::fs::remove_file(&self.socket);
        }
    }
}

#[cfg(not(unix))]
mod other_impl {
    use super::*;

    pub fn send(_: &Path, _: &Request) -> std::io::Result<Sent> {
        Ok(Sent::NoInstance)
    }

    pub struct InstanceServer;

    impl InstanceServer {
        pub fn bind(_: &Path, _: impl Fn(Request) + Send + 'static) -> std::io::Result<Self> {
            Err(std::io::Error::other("single instance needs Unix sockets"))
        }
    }
}

#[cfg(not(unix))]
pub use other_impl::*;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn delivers_requests_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("sub").join("instance.sock");
        assert_eq!(send(&sock, &Request::default()).unwrap(), Sent::NoInstance);

        let (tx, rx) = mpsc::channel();
        let server = InstanceServer::bind(&sock, move |r| tx.send(r).unwrap()).unwrap();
        assert_eq!(server.socket_path(), sock);
        let req = Request {
            paths: vec!["/a".into(), "/b c".into()],
            new_window: true,
        };
        assert_eq!(send(&sock, &req).unwrap(), Sent::Delivered);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), req);
        assert_eq!(send(&sock, &Request::default()).unwrap(), Sent::Delivered);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            Request::default()
        );

        // A second server on the same live socket is refused.
        let err = InstanceServer::bind(&sock, |_| {}).err().unwrap();
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);

        drop(server);
        assert!(!sock.exists(), "socket removed on drop");
        assert_eq!(send(&sock, &req).unwrap(), Sent::NoInstance);
    }

    #[test]
    fn wire_format_is_ndjson() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("instance.sock");
        let (tx, rx) = mpsc::channel();
        let _server = InstanceServer::bind(&sock, move |r| tx.send(r).unwrap()).unwrap();
        // A hand-written client: one line in, one line out; missing fields
        // default.
        let mut s = std::os::unix::net::UnixStream::connect(&sock).unwrap();
        s.write_all(b"{\"paths\":[\"/x\"]}\n").unwrap();
        let mut line = String::new();
        BufReader::new(&s).read_line(&mut line).unwrap();
        assert_eq!(line, "{\"ok\":true,\"error\":null}\n");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            Request {
                paths: vec!["/x".into()],
                new_window: false
            }
        );
        // Garbage gets an error reply and no request.
        let mut s = std::os::unix::net::UnixStream::connect(&sock).unwrap();
        s.write_all(b"not json\n").unwrap();
        let mut line = String::new();
        BufReader::new(&s).read_line(&mut line).unwrap();
        let reply: Reply = serde_json::from_str(&line).unwrap();
        assert!(!reply.ok);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn stale_socket_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("instance.sock");
        // A socket file nobody listens on (as after a crash).
        drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
        assert!(sock.exists());
        assert_eq!(send(&sock, &Request::default()).unwrap(), Sent::NoInstance);
        let (tx, rx) = mpsc::channel();
        let _server = InstanceServer::bind(&sock, move |r| tx.send(r).unwrap()).unwrap();
        assert_eq!(send(&sock, &Request::default()).unwrap(), Sent::Delivered);
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
    }
}
