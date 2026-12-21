//! yama: Fuji in the terminal (called fuji-tui up to 1.2).
//!
//! Same git engine as the fuji app (`git-core`, which drives the git CLI).
//! Runs every git call on a worker thread; the UI thread draws and reads keys.

mod app;
mod board;
mod diff;
mod graph;
mod input;
mod jobs;
mod load;
mod modal;
mod theme;
mod themes;
mod ui;

#[cfg(test)]
mod e2e;

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use anyhow::{Context as _, Result};
use git_core::Repo;
use git_core::askpass::AskpassServer;
use git_core::remote::NetOptions;
use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture,
};
use ratatui::crossterm::execute;

use crate::app::App;
use crate::jobs::Msg;

const USAGE: &str = "\
yama: Fuji in the terminal, a git client

usage: yama [--theme NAME] [--no-stats] [path]
       yama mcp

  path          a folder inside the repository (default: the current folder)
  --theme NAME  colours for this run: a Fuji theme (e.g. Nord), fuji (follow
                the Fuji app, the default) or terminal (the terminal's own);
                press T inside to pick one and keep it
  --no-stats    leave CPU, GPU, memory, temperature, disk and network out
                of the header
  mcp           serve the worktree board to coding agents over stdio (MCP),
                like `fuji mcp`; the board's Start agent connects agents to it

Press ? inside for every key. NO_COLOR=1 turns colours off.";

fn main() {
    // git and ssh run this same program to ask for passwords.
    if let Some(code) = git_core::askpass::client_main() {
        std::process::exit(code);
    }
    if let Err(e) = run() {
        eprintln!("yama: {e:#}");
        std::process::exit(1);
    }
}

/// `yama mcp`: the board's MCP server on stdin/stdout.
fn serve_mcp() -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let server = git_core::board_mcp::Server::from_env(cwd, env!("CARGO_PKG_VERSION"));
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    server
        .serve(stdin.lock(), stdout.lock())
        .context("serving MCP")?;
    Ok(())
}

fn run() -> Result<()> {
    if std::env::args_os().nth(1).is_some_and(|a| a == "mcp") {
        if let Some(extra) = std::env::args().nth(2) {
            anyhow::bail!("unexpected argument {extra} after mcp\n\n{USAGE}");
        }
        return serve_mcp();
    }
    let mut path: Option<PathBuf> = None;
    let mut theme: Option<String> = None;
    let mut no_stats = false;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--theme") => match args.next().and_then(|a| a.into_string().ok()) {
                Some(name) => theme = Some(name),
                None => anyhow::bail!("--theme needs a name\n\n{USAGE}"),
            },
            Some(s) if s.starts_with("--theme=") => theme = Some(s["--theme=".len()..].to_string()),
            Some("--no-stats") => no_stats = true,
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return Ok(());
            }
            Some("-V" | "--version") => {
                println!("yama {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some(s) if s.starts_with('-') => anyhow::bail!("unknown option {s}\n\n{USAGE}"),
            _ if path.is_some() => anyhow::bail!("give one path\n\n{USAGE}"),
            _ => path = Some(PathBuf::from(arg)),
        }
    }
    let path = match path {
        Some(p) => p,
        None => std::env::current_dir().context("no current folder")?,
    };
    themes::init(theme.as_deref()).map_err(anyhow::Error::msg)?;
    git_core::tools::find("git").context("git is not installed or not on PATH")?;
    let repo = Repo::open(&path)
        .with_context(|| format!("{} is not inside a git repository", path.display()))?;

    let (tx, rx) = channel::<Msg>();
    let askpass = AskpassServer::start(jobs::askpass_handler(tx.clone()))
        .context("starting the password helper")?;
    let net = Arc::new(NetOptions { env: askpass.env() });

    // Keys and resizes.
    {
        let tx = tx.clone();
        std::thread::Builder::new()
            .name("input".into())
            .spawn(move || {
                while let Ok(ev) = ratatui::crossterm::event::read() {
                    if tx.send(Msg::Input(ev)).is_err() {
                        break;
                    }
                }
            })?;
    }

    let mut terminal = ratatui::try_init().context("opening the terminal")?;
    let _ = execute!(
        std::io::stdout(),
        EnableBracketedPaste,
        EnableMouseCapture,
        EnableFocusChange
    );
    let mut app = App::new(repo, net, tx);
    if !no_stats {
        app.stats = Some(sysmon::Sampler::start(ui::STATS_EVERY));
    }
    let result = event_loop(&mut terminal, app, &rx);
    let _ = execute!(
        std::io::stdout(),
        DisableBracketedPaste,
        DisableMouseCapture,
        DisableFocusChange
    );
    ratatui::restore();
    drop(askpass);
    result
}

fn event_loop(
    terminal: &mut ratatui::DefaultTerminal,
    mut app: App,
    rx: &std::sync::mpsc::Receiver<Msg>,
) -> Result<()> {
    loop {
        terminal.draw(|f| ui::draw(f, &mut app))?;
        match rx.recv_timeout(Duration::from_millis(120)) {
            Ok(msg) => {
                app.handle_msg(msg);
                // Handle a burst (key repeat, paste) before drawing again.
                for _ in 0..64 {
                    match rx.try_recv() {
                        Ok(m) => app.handle_msg(m),
                        Err(_) => break,
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        app.tick();
        if let Some(text) = app.clipboard.take() {
            copy_osc52(&text);
        }
        if let Some(path) = app.switch_to.take() {
            match Repo::open(&path) {
                Ok(repo) => app.reopen(repo),
                Err(e) => app.toast_warn(format!(
                    "Can't open {}: {}",
                    path.display(),
                    jobs::err_text(e)
                )),
            }
        }
        if app.quit {
            return Ok(());
        }
    }
}

/// Copies through the terminal (OSC 52), which also works over ssh.
fn copy_osc52(text: &str) {
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()));
    let _ = out.flush();
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(super::base64(b""), "");
        assert_eq!(super::base64(b"f"), "Zg==");
        assert_eq!(super::base64(b"fo"), "Zm8=");
        assert_eq!(super::base64(b"foo"), "Zm9v");
        assert_eq!(super::base64(b"foobar"), "Zm9vYmFy");
    }
}
