//! A private stream between Fuji processes of the same user, named by a
//! path: the askpass helper talking to the app, and a second `fuji` handing
//! its paths to the running one.
//!
//! - Unix: a unix socket at the path.
//! - Windows: the standard library has no unix sockets there, so the
//!   listener takes a loopback TCP port and writes `<port> <token>` to the
//!   path. A client reads that file, connects to `127.0.0.1:<port>` and
//!   sends the 64-character token first; connections without it are
//!   dropped. The file sits in the user's own profile (`%APPDATA%` or
//!   `%TEMP%`), so only that user (and administrators) can read the token.

use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::net::{UnixListener as RawListener, UnixStream as RawStream};

#[cfg(not(unix))]
use std::net::{TcpListener as RawListener, TcpStream as RawStream};

/// Length of the Windows connection token (hex characters).
#[cfg(not(unix))]
const TOKEN_LEN: usize = 64;

/// How long a Windows listener waits for a client's token.
#[cfg(not(unix))]
const TOKEN_TIMEOUT: Duration = Duration::from_secs(2);

/// One connection. Reads and writes go straight to the socket.
#[derive(Debug)]
pub struct LocalStream(RawStream);

impl LocalStream {
    pub fn set_read_timeout(&self, d: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(d)
    }

    pub fn set_write_timeout(&self, d: Option<Duration>) -> io::Result<()> {
        self.0.set_write_timeout(d)
    }
}

impl Read for LocalStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for LocalStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Read for &LocalStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&self.0).read(buf)
    }
}

impl Write for &LocalStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&self.0).write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        (&self.0).flush()
    }
}

/// The listening end. Dropping it closes the listener but leaves the path;
/// call [`remove`] for that.
#[derive(Debug)]
pub struct LocalListener {
    inner: RawListener,
    #[cfg(not(unix))]
    token: String,
}

/// Connects to the listener named by `path`. A missing path is
/// `NotFound`; a path nobody listens on is `ConnectionRefused`.
pub fn connect(path: &Path) -> io::Result<LocalStream> {
    #[cfg(unix)]
    {
        RawStream::connect(path).map(LocalStream)
    }
    #[cfg(not(unix))]
    {
        let text = std::fs::read_to_string(path)?;
        let (port, token) = parse_address(&text)
            .ok_or_else(|| io::Error::new(io::ErrorKind::ConnectionRefused, "bad address file"))?;
        let mut s = RawStream::connect(("127.0.0.1", port))?;
        s.set_nodelay(true).ok();
        s.write_all(token.as_bytes())?;
        Ok(LocalStream(s))
    }
}

impl LocalListener {
    /// Listens at `path`. If something answers there already, fails with
    /// `AddrInUse`; a leftover path nobody answers on (after a crash) is
    /// replaced.
    pub fn bind(path: &Path) -> io::Result<Self> {
        if path.exists() {
            if connect(path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "another process listens there",
                ));
            }
            std::fs::remove_file(path)?;
        }
        Self::bind_fresh(path)
    }

    #[cfg(unix)]
    fn bind_fresh(path: &Path) -> io::Result<Self> {
        RawListener::bind(path).map(|inner| Self { inner })
    }

    #[cfg(not(unix))]
    fn bind_fresh(path: &Path) -> io::Result<Self> {
        let inner = RawListener::bind(("127.0.0.1", 0))?;
        let port = inner.local_addr()?.port();
        let token = new_token()?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, format!("{port} {token}\n"))?;
        std::fs::rename(&tmp, path)?;
        Ok(Self { inner, token })
    }

    /// Waits for the next client. On Windows a client that doesn't send
    /// the token in time is refused (`PermissionDenied`); keep accepting.
    pub fn accept(&self) -> io::Result<LocalStream> {
        let (s, _) = self.inner.accept()?;
        #[cfg(not(unix))]
        {
            s.set_read_timeout(Some(TOKEN_TIMEOUT))?;
            let mut got = [0u8; TOKEN_LEN];
            let ok =
                s_read_exact(&s, &mut got).is_ok() && constant_time_eq(&got, self.token.as_bytes());
            s.set_read_timeout(None)?;
            if !ok {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "client without the token",
                ));
            }
        }
        Ok(LocalStream(s))
    }
}

/// Removes the path a listener was bound to (socket or address file).
pub fn remove(path: &Path) {
    let _ = std::fs::remove_file(path);
}

#[cfg(not(unix))]
fn s_read_exact(mut s: &RawStream, buf: &mut [u8]) -> io::Result<()> {
    s.read_exact(buf)
}

/// `<port> <token>` from an address file.
#[cfg_attr(unix, allow(dead_code))]
fn parse_address(text: &str) -> Option<(u16, &str)> {
    let mut parts = text.split_whitespace();
    let port = parts.next()?.parse().ok()?;
    let token = parts.next()?;
    (token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) && port != 0)
        .then_some((port, token))
}

#[cfg_attr(unix, allow(dead_code))]
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(not(unix))]
fn new_token() -> io::Result<String> {
    let mut bytes = [0u8; TOKEN_LEN / 2];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader};

    #[test]
    fn address_files() {
        let tok = "ab".repeat(32);
        assert_eq!(
            parse_address(&format!("5123 {tok}\n")),
            Some((5123, &tok[..]))
        );
        assert_eq!(parse_address("5123"), None);
        assert_eq!(parse_address(&format!("0 {tok}")), None);
        assert_eq!(parse_address("5123 short"), None);
        assert_eq!(parse_address(&format!("x {tok}")), None);
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }

    #[test]
    fn round_trip_and_stale_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        assert_eq!(connect(&path).unwrap_err().kind(), io::ErrorKind::NotFound);

        let listener = LocalListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let s = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&s).read_line(&mut line).unwrap();
            (&s).write_all(line.to_uppercase().as_bytes()).unwrap();
            listener
        });
        let mut c = connect(&path).unwrap();
        c.write_all(b"hello\n").unwrap();
        let mut back = String::new();
        BufReader::new(&c).read_line(&mut back).unwrap();
        assert_eq!(back, "HELLO\n");
        let listener = server.join().unwrap();

        // A live listener can't be bound twice.
        assert_eq!(
            LocalListener::bind(&path).unwrap_err().kind(),
            io::ErrorKind::AddrInUse
        );
        // Once it is gone the leftover path is replaced.
        drop(listener);
        assert!(path.exists());
        assert!(connect(&path).is_err());
        let again = LocalListener::bind(&path).unwrap();
        drop(again);
        remove(&path);
        assert!(!path.exists());
    }
}
