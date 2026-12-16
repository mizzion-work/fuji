//! Lets git and ssh ask the app for usernames, passwords and passphrases.
//!
//! The app binary doubles as the askpass helper. [`AskpassServer::start`]
//! listens on a unix socket inside a private (0700) temp directory and
//! [`AskpassServer::env`] gives the variables that point `GIT_ASKPASS` /
//! `SSH_ASKPASS` at the app's own executable. When git runs that executable
//! with the prompt as `argv[1]`, the app's `main` calls [`client_main`] first,
//! which forwards the prompt over the socket, prints the answer and exits.
//!
//! Wire format (both directions are length-prefixed, big-endian `u32`):
//! request = `len | prompt bytes`; reply = `status byte (1 = answer,
//! 0 = cancelled) | len | answer bytes`.

use std::ffi::OsString;
use std::path::PathBuf;

/// What a prompt asks for, guessed from its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskpassKind {
    /// `Username for 'https://host': `
    Username,
    /// `Password for 'https://user@host': ` or `user@host's password: `
    Password,
    /// `Enter passphrase for key '/home/me/.ssh/id_ed25519': `
    Passphrase,
    /// ssh asking to trust an unknown host key (answer `yes` / `no`).
    HostKey,
    /// Anything else (PINs, OTPs, custom helpers).
    Other,
}

/// One question from git or ssh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskpassRequest {
    /// The prompt text exactly as git/ssh printed it.
    pub prompt: String,
    /// Classification of `prompt`.
    pub kind: AskpassKind,
}

impl AskpassRequest {
    /// Builds a request and classifies the prompt.
    pub fn new(prompt: impl Into<String>) -> Self {
        let prompt = prompt.into();
        let kind = classify(&prompt);
        Self { prompt, kind }
    }
}

/// Guesses what a prompt asks for.
pub fn classify(prompt: &str) -> AskpassKind {
    let p = prompt.to_lowercase();
    if p.contains("continue connecting")
        || p.contains("authenticity of host")
        || p.contains("host key")
    {
        AskpassKind::HostKey
    } else if p.contains("passphrase") {
        AskpassKind::Passphrase
    } else if p.contains("username") {
        AskpassKind::Username
    } else if p.contains("password") {
        AskpassKind::Password
    } else {
        AskpassKind::Other
    }
}

/// Env var holding the socket path; its presence makes [`client_main`] act.
pub const SOCKET_ENV: &str = "FUJI_ASKPASS_SOCKET";

/// Handler the server calls for each prompt; `None` means cancelled.
pub type AskpassHandler = std::sync::Arc<dyn Fn(AskpassRequest) -> Option<String> + Send + Sync>;

#[cfg(unix)]
pub use imp::{AskpassServer, client_main, client_request};

#[cfg(not(unix))]
/// Askpass is only supported on unix; always returns `None`.
pub fn client_main() -> Option<i32> {
    None
}

#[cfg(not(unix))]
/// Placeholder on non-unix platforms; [`AskpassServer::start`] always fails.
#[derive(Debug)]
pub struct AskpassServer;

#[cfg(not(unix))]
impl AskpassServer {
    /// Not supported on this platform.
    pub fn start(_handler: AskpassHandler) -> crate::Result<Self> {
        Err(crate::Error::Other(
            "askpass is not supported on this platform".into(),
        ))
    }
    /// Empty: no askpass on this platform.
    pub fn env(&self) -> Vec<(String, OsString)> {
        Vec::new()
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::io::{self, Read, Write};
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::thread::JoinHandle;

    const MAX_MSG: u32 = 1 << 20;

    fn write_frame(s: &mut UnixStream, data: &[u8]) -> io::Result<()> {
        s.write_all(&(data.len() as u32).to_be_bytes())?;
        s.write_all(data)
    }

    fn read_frame(s: &mut UnixStream) -> io::Result<Vec<u8>> {
        let mut len = [0u8; 4];
        s.read_exact(&mut len)?;
        let len = u32::from_be_bytes(len);
        if len > MAX_MSG {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "askpass message too large",
            ));
        }
        let mut buf = vec![0u8; len as usize];
        s.read_exact(&mut buf)?;
        Ok(buf)
    }

    /// Sends one prompt to the server at `socket` and waits for the answer.
    /// `Ok(None)` means the user cancelled.
    pub fn client_request(socket: &Path, prompt: &str) -> io::Result<Option<String>> {
        let mut s = UnixStream::connect(socket)?;
        write_frame(&mut s, prompt.as_bytes())?;
        let mut status = [0u8; 1];
        s.read_exact(&mut status)?;
        let answer = read_frame(&mut s)?;
        Ok(if status[0] == 1 {
            Some(String::from_utf8_lossy(&answer).into_owned())
        } else {
            None
        })
    }

    /// Entry point for the helper role. Call first thing in `main`: if
    /// `FUJI_ASKPASS_SOCKET` is set, answers the prompt in `argv[1]` by asking
    /// the app over the socket, prints the reply and returns the exit code
    /// (0 = answered, 1 = cancelled or failed). Otherwise returns `None`.
    pub fn client_main() -> Option<i32> {
        let socket = std::env::var_os(SOCKET_ENV)?;
        let prompt = std::env::args_os()
            .nth(1)
            .map(|a| a.to_string_lossy().into_owned())
            .unwrap_or_default();
        Some(match client_request(Path::new(&socket), &prompt) {
            Ok(Some(answer)) => {
                let mut out = io::stdout().lock();
                let _ = writeln!(out, "{answer}");
                let _ = out.flush();
                0
            }
            Ok(None) => 1,
            Err(e) => {
                eprintln!("fuji askpass: {e}");
                1
            }
        })
    }

    /// Listens for askpass prompts; stops and cleans up its directory on drop.
    pub struct AskpassServer {
        dir: PathBuf,
        socket: PathBuf,
        program: PathBuf,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl std::fmt::Debug for AskpassServer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("AskpassServer")
                .field("socket", &self.socket)
                .field("program", &self.program)
                .finish()
        }
    }

    fn private_dir() -> io::Result<PathBuf> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        for _ in 0..100 {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            // Short name: unix socket paths are limited to ~104 bytes on macOS.
            let dir = base.join(format!("fuji-ap-{}-{:x}{}", std::process::id(), nanos, n));
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Ok(dir),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("could not create askpass directory"))
    }

    fn serve(mut stream: UnixStream, handler: AskpassHandler) {
        let Ok(prompt) = read_frame(&mut stream) else {
            return;
        };
        let req = AskpassRequest::new(String::from_utf8_lossy(&prompt).into_owned());
        let answer = handler(req);
        let (status, body) = match &answer {
            Some(a) => (1u8, a.as_bytes()),
            None => (0u8, &b""[..]),
        };
        let _ = stream.write_all(&[status]);
        let _ = write_frame(&mut stream, body);
    }

    impl AskpassServer {
        /// Starts listening; the helper program is the current executable.
        pub fn start(handler: AskpassHandler) -> crate::Result<Self> {
            let program = std::env::current_exe()?;
            Self::start_with_program(handler, program)
        }

        /// Starts listening with an explicit helper program (used by tests).
        pub fn start_with_program(
            handler: AskpassHandler,
            program: PathBuf,
        ) -> crate::Result<Self> {
            let dir = private_dir()?;
            let socket = dir.join("s");
            let listener = match UnixListener::bind(&socket) {
                Ok(l) => l,
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(e.into());
                }
            };
            let stop = Arc::new(AtomicBool::new(false));
            let stop2 = stop.clone();
            let thread = std::thread::Builder::new()
                .name("fuji-askpass".into())
                .spawn(move || {
                    for conn in listener.incoming() {
                        if stop2.load(Ordering::SeqCst) {
                            break;
                        }
                        let Ok(stream) = conn else { continue };
                        let handler = handler.clone();
                        // The handler may block on UI; never hold up other prompts.
                        let _ = std::thread::Builder::new()
                            .name("fuji-askpass-conn".into())
                            .spawn(move || serve(stream, handler));
                    }
                })?;
            Ok(Self {
                dir,
                socket,
                program,
                stop,
                thread: Some(thread),
            })
        }

        /// Path of the listening socket.
        pub fn socket_path(&self) -> &Path {
            &self.socket
        }

        /// Environment to pass to git (e.g. via `NetOptions`).
        pub fn env(&self) -> Vec<(String, OsString)> {
            let display = std::env::var_os("DISPLAY")
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| OsString::from(":0"));
            vec![
                ("GIT_ASKPASS".into(), self.program.clone().into_os_string()),
                ("SSH_ASKPASS".into(), self.program.clone().into_os_string()),
                ("SSH_ASKPASS_REQUIRE".into(), "force".into()),
                ("DISPLAY".into(), display),
                (SOCKET_ENV.into(), self.socket.clone().into_os_string()),
                ("GIT_TERMINAL_PROMPT".into(), "0".into()),
            ]
        }
    }

    impl Drop for AskpassServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            // Wake the accept loop so it sees the stop flag.
            let _ = UnixStream::connect(&self.socket);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::cli::Git;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    #[test]
    fn classifies_prompts() {
        assert_eq!(
            classify("Username for 'https://github.com': "),
            AskpassKind::Username
        );
        assert_eq!(
            classify("Password for 'https://me@github.com': "),
            AskpassKind::Password
        );
        assert_eq!(classify("me@host's password: "), AskpassKind::Password);
        assert_eq!(
            classify("Enter passphrase for key '/Users/me/.ssh/id_ed25519': "),
            AskpassKind::Passphrase
        );
        assert_eq!(
            classify(
                "The authenticity of host 'x (1.2.3.4)' can't be established.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? "
            ),
            AskpassKind::HostKey
        );
        assert_eq!(
            classify("Enter PIN for authenticator: "),
            AskpassKind::Other
        );
    }

    #[test]
    fn in_process_round_trip() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        let server = AskpassServer::start_with_program(
            Arc::new(move |req: AskpassRequest| {
                seen2.lock().unwrap().push(req.clone());
                match req.kind {
                    AskpassKind::Username => Some("mee".into()),
                    AskpassKind::Password => Some("s3cr ét".into()),
                    _ => None,
                }
            }),
            PathBuf::from("/bin/false"),
        )
        .unwrap();
        let sock = server.socket_path().to_path_buf();
        let dir = sock.parent().unwrap();
        assert_eq!(
            std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
            0o700
        );

        assert_eq!(
            client_request(&sock, "Username for 'https://x': ")
                .unwrap()
                .as_deref(),
            Some("mee")
        );
        assert_eq!(
            client_request(&sock, "Password for 'https://mee@x': ")
                .unwrap()
                .as_deref(),
            Some("s3cr ét")
        );
        assert_eq!(client_request(&sock, "Enter PIN: ").unwrap(), None);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[2].kind, AskpassKind::Other);

        let env = server.env();
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(get("GIT_ASKPASS"), Some("/bin/false".into()));
        assert_eq!(get("SSH_ASKPASS_REQUIRE"), Some("force".into()));
        assert_eq!(get("GIT_TERMINAL_PROMPT"), Some("0".into()));
        assert_eq!(get(SOCKET_ENV), Some(sock.clone().into_os_string()));
        assert!(get("DISPLAY").is_some());

        drop(seen);
        drop(server);
        assert!(!dir.exists(), "socket dir removed on drop");
    }

    #[test]
    fn concurrent_prompts_do_not_block_each_other() {
        let server = AskpassServer::start_with_program(
            Arc::new(|req: AskpassRequest| {
                if req.prompt.contains("slow") {
                    std::thread::sleep(std::time::Duration::from_millis(300));
                }
                Some(req.prompt.to_uppercase())
            }),
            PathBuf::from("/bin/false"),
        )
        .unwrap();
        let sock = server.socket_path().to_path_buf();
        let s2 = sock.clone();
        let slow = std::thread::spawn(move || client_request(&s2, "slow").unwrap());
        std::thread::sleep(std::time::Duration::from_millis(50));
        let t = std::time::Instant::now();
        assert_eq!(
            client_request(&sock, "fast").unwrap().as_deref(),
            Some("FAST")
        );
        assert!(t.elapsed() < std::time::Duration::from_millis(250));
        assert_eq!(slow.join().unwrap().as_deref(), Some("SLOW"));
    }

    /// git -> helper script -> socket -> handler, using `git credential fill`
    /// which asks GIT_ASKPASS for a username and password without network.
    #[test]
    fn end_to_end_with_git_credential_fill() {
        if Git::read(Path::new("/")).arg("--version").output().is_err()
            || !Path::new("/usr/bin/perl").exists()
        {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("askpass helper.pl");
        // Stand-in for the app binary: speaks the same wire format.
        std::fs::write(
            &script,
            r#"#!/usr/bin/perl
use strict; use IO::Socket::UNIX;
my $s = IO::Socket::UNIX->new(Peer => $ENV{FUJI_ASKPASS_SOCKET}) or exit 1;
my $p = defined $ARGV[0] ? $ARGV[0] : "";
print $s pack("N", length($p)) . $p;
my $st; read($s, $st, 1) == 1 or exit 1;
my $lb; read($s, $lb, 4) == 4 or exit 1;
my $len = unpack("N", $lb); my $a = "";
if ($len > 0) { read($s, $a, $len) == $len or exit 1; }
exit 1 unless ord($st) == 1;
print "$a\n"; exit 0;
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let prompts = Arc::new(Mutex::new(Vec::new()));
        let p2 = prompts.clone();
        let server = AskpassServer::start_with_program(
            Arc::new(move |req: AskpassRequest| {
                p2.lock().unwrap().push(req.kind);
                match req.kind {
                    AskpassKind::Username => Some("alice".into()),
                    AskpassKind::Password => Some("hunter2".into()),
                    _ => None,
                }
            }),
            script.clone(),
        )
        .unwrap();

        let mut g = Git::new(tmp.path())
            .args(["-c", "credential.helper=", "credential", "fill"])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin("protocol=https\nhost=example.com\n\n");
        for (k, v) in server.env() {
            g = g.env(k, v);
        }
        let out = g.run().unwrap();
        assert!(out.contains("username=alice"), "{out}");
        assert!(out.contains("password=hunter2"), "{out}");
        assert_eq!(
            *prompts.lock().unwrap(),
            vec![AskpassKind::Username, AskpassKind::Password]
        );
    }

    #[test]
    fn client_main_is_inert_without_socket_env() {
        if std::env::var_os(SOCKET_ENV).is_none() {
            assert_eq!(client_main(), None);
        }
    }
}
