//! Which program a shell tab runs in its foreground, and in which folder:
//! an agent typed into a plain shell (`claude`, `codex`, `gemini`) has no
//! launcher, so this is how Fuji knows to resume it after a restart.
//!
//! Linux reads `/proc/<pid>/cmdline` and `/proc/<pid>/cwd`; macOS asks the
//! kernel (`KERN_PROCARGS2`, `proc_pidinfo`). Elsewhere nothing is known.

use std::path::{Path, PathBuf};

/// A running process's arguments and current folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub argv: Vec<String>,
    pub cwd: Option<PathBuf>,
}

/// The process `pid`, if it can be read.
#[cfg(target_os = "linux")]
pub fn info(pid: u32) -> Option<ProcInfo> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let argv = split_nul(&raw);
    if argv.is_empty() {
        return None;
    }
    let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok();
    Some(ProcInfo { argv, cwd })
}

/// The process `pid`, if it can be read.
#[cfg(target_os = "macos")]
pub fn info(pid: u32) -> Option<ProcInfo> {
    let argv = macos::argv(pid)?;
    let cwd = macos::cwd(pid);
    Some(ProcInfo { argv, cwd })
}

/// The process `pid`: not known on this platform.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn info(_pid: u32) -> Option<ProcInfo> {
    None
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn split_nul(raw: &[u8]) -> Vec<String> {
    raw.split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::CStr;
    use std::path::PathBuf;

    /// `KERN_PROCARGS2`: argc, the executable path, padding, then argc
    /// arguments (then the environment, not read).
    pub fn argv(pid: u32) -> Option<Vec<String>> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as libc::c_int];
        let mut size: libc::size_t = 0;
        // SAFETY: a size query (null buffer) for a valid mib.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || size < 4 {
            return None;
        }
        let mut buf = vec![0u8; size];
        // SAFETY: `buf` holds `size` bytes, as the kernel asked for.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buf.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || size < 4 {
            return None;
        }
        super::parse_procargs2(&buf[..size])
    }

    /// The current folder through `proc_pidinfo(PROC_PIDVNODEPATHINFO)`.
    pub fn cwd(pid: u32) -> Option<PathBuf> {
        let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
        // SAFETY: `info` is a buffer of exactly `size` bytes.
        let n = unsafe {
            libc::proc_pidinfo(
                pid as libc::c_int,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if n != size {
            return None;
        }
        // SAFETY: the kernel filled the whole struct (n == size).
        let info = unsafe { info.assume_init() };
        let path = &info.pvi_cdir.vip_path;
        // The path is a NUL-terminated C string spread over the 32×32 array.
        // SAFETY: the array is MAXPATHLEN bytes; the kernel terminates it.
        let bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(path.as_ptr().cast::<u8>(), std::mem::size_of_val(path))
        };
        let s = CStr::from_bytes_until_nul(bytes).ok()?.to_str().ok()?;
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
}

/// Parses a `KERN_PROCARGS2` buffer into the argument list.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn parse_procargs2(buf: &[u8]) -> Option<Vec<String>> {
    let argc = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?);
    if argc <= 0 {
        return None;
    }
    let mut rest = &buf[4..];
    // The executable path, then NUL padding.
    let end = rest.iter().position(|b| *b == 0)?;
    rest = &rest[end..];
    let start = rest.iter().position(|b| *b != 0)?;
    rest = &rest[start..];
    let mut argv = Vec::new();
    for part in rest.split(|b| *b == 0) {
        if argv.len() == argc as usize {
            break;
        }
        argv.push(String::from_utf8_lossy(part).into_owned());
    }
    (!argv.is_empty()).then_some(argv)
}

/// The agent program (`claude`, `codex`, `gemini`) that `argv` runs, also
/// when it runs as a script under node/bun (`node …/claude-code/cli.js`).
pub fn agent_program(argv: &[String]) -> Option<&'static str> {
    let by_name = |arg: &str| -> Option<&'static str> {
        let path = Path::new(arg);
        let stem = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = stem
            .trim_end_matches(".js")
            .trim_end_matches(".mjs")
            .trim_end_matches(".cjs")
            .trim_end_matches(".exe");
        match stem {
            "claude" => return Some("claude"),
            "codex" => return Some("codex"),
            "gemini" => return Some("gemini"),
            _ => {}
        }
        // Package scripts: …/@anthropic-ai/claude-code/cli.js,
        // …/@openai/codex/bin/codex.js, …/@google/gemini-cli/dist/index.js.
        let s = arg.replace('\\', "/");
        if s.contains("/claude-code/") {
            Some("claude")
        } else if s.contains("/@openai/codex/") {
            Some("codex")
        } else if s.contains("/gemini-cli/") {
            Some("gemini")
        } else {
            None
        }
    };
    let first = argv.first()?;
    if let Some(found) = by_name(first) {
        return Some(found);
    }
    // An interpreter: the script is the first argument that isn't an option.
    let interp = Path::new(first)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // (A shell too: a `claude` wrapper script runs as `sh …/claude`.)
    if matches!(
        interp.as_str(),
        "node" | "bun" | "deno" | "nodejs" | "sh" | "bash" | "zsh" | "dash"
    ) || interp.starts_with("node")
    {
        let script = argv.iter().skip(1).find(|a| !a.starts_with('-'))?;
        return by_name(script);
    }
    None
}

/// What Fuji calls the agent `program` runs ("Claude Code").
pub fn agent_label(program: &str) -> &'static str {
    match program {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "gemini" => "Gemini CLI",
        _ => "Agent",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn finds_agents_however_they_were_started() {
        assert_eq!(agent_program(&v(&["claude"])), Some("claude"));
        assert_eq!(
            agent_program(&v(&["/Users/mee/.local/bin/claude", "--model", "opus"])),
            Some("claude")
        );
        assert_eq!(
            agent_program(&v(&["node", "/opt/homebrew/bin/claude"])),
            Some("claude")
        );
        assert_eq!(
            agent_program(&v(&[
                "/usr/local/bin/node",
                "--no-warnings",
                "/usr/lib/node_modules/@anthropic-ai/claude-code/cli.js"
            ])),
            Some("claude")
        );
        assert_eq!(
            agent_program(&v(&["node", "/x/node_modules/@openai/codex/bin/codex.js"])),
            Some("codex")
        );
        assert_eq!(agent_program(&v(&["codex", "resume"])), Some("codex"));
        assert_eq!(
            agent_program(&v(&["node", "/x/@google/gemini-cli/dist/index.js"])),
            Some("gemini")
        );
        assert_eq!(
            agent_program(&v(&["/bin/sh", "/usr/local/bin/claude"])),
            Some("claude")
        );
        assert_eq!(agent_program(&v(&["vim", "claude.md"])), None);
        assert_eq!(agent_program(&v(&["node", "server.js"])), None);
        assert_eq!(agent_program(&[]), None);
    }

    #[test]
    fn parses_procargs2() {
        let mut buf = 2i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/usr/local/bin/node\0\0\0\0node\0/opt/bin/claude\0PATH=/bin\0");
        assert_eq!(parse_procargs2(&buf), Some(v(&["node", "/opt/bin/claude"])));
        assert_eq!(parse_procargs2(&0i32.to_ne_bytes()), None);
        assert_eq!(parse_procargs2(&[1, 0]), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_a_running_process() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(dir.path())
            .spawn()
            .unwrap();
        // Right after spawn the child may not have exec'd yet.
        let mut got = None;
        for _ in 0..100 {
            got = info(child.id()).filter(|i| i.argv.first().map(String::as_str) == Some("sleep"));
            if got.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let got = got.expect("read the child's arguments");
        child.kill().ok();
        child.wait().ok();
        assert_eq!(got.argv, v(&["sleep", "30"]));
        assert_eq!(
            got.cwd.map(|p| p.canonicalize().unwrap()),
            Some(dir.path().canonicalize().unwrap())
        );
    }
}
