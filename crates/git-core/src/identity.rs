//! The user's global identity (`git config --global user.name/user.email`)
//! and the installed git version, for Settings ▸ Git.

use std::path::{Path, PathBuf};

use crate::cli::Git;
use crate::error::Result;

/// Which config file to read and write: the user's global one, or an
/// explicit file (tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigFile {
    Global,
    File(PathBuf),
}

impl ConfigFile {
    fn args(&self) -> Vec<std::ffi::OsString> {
        match self {
            ConfigFile::Global => vec!["--global".into()],
            ConfigFile::File(p) => vec!["--file".into(), p.as_os_str().to_owned()],
        }
    }
}

/// `user.name` / `user.email` from one config file (`None` when unset).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    pub name: Option<String>,
    pub email: Option<String>,
}

fn here() -> PathBuf {
    std::env::temp_dir()
}

fn get(file: &ConfigFile, key: &str) -> Result<Option<String>> {
    let dir = here();
    let out = Git::read(&dir)
        .arg("config")
        .args(file.args())
        .args(["--get", key])
        .output()?;
    let v = out.stdout_str().trim().to_string();
    Ok((out.success() && !v.is_empty()).then_some(v))
}

fn set(file: &ConfigFile, key: &str, value: &str) -> Result<()> {
    let dir = here();
    let value = value.trim();
    if value.is_empty() {
        // Exit code 5 = the key wasn't set; nothing to remove.
        let out = Git::new(&dir)
            .arg("config")
            .args(file.args())
            .args(["--unset-all", key])
            .output()?;
        if out.success() || out.code == Some(5) {
            return Ok(());
        }
        return Err(crate::error::Error::Git {
            args: format!("config --unset-all {key}"),
            code: out.code,
            stderr: out.stderr.trim().to_string(),
            stdout: out.stdout_str(),
        });
    }
    Git::new(&dir)
        .arg("config")
        .args(file.args())
        .args([key, value])
        .run()?;
    Ok(())
}

/// Reads `user.name` and `user.email` from `file`.
pub fn identity(file: &ConfigFile) -> Result<Identity> {
    Ok(Identity {
        name: get(file, "user.name")?,
        email: get(file, "user.email")?,
    })
}

/// Writes `user.name` and `user.email` to `file`; an empty value unsets it.
pub fn set_identity(file: &ConfigFile, name: &str, email: &str) -> Result<()> {
    set(file, "user.name", name)?;
    set(file, "user.email", email)
}

/// "2.47.1" from `git --version` ("git version 2.47.1 (Apple Git-154)").
pub fn version() -> Result<String> {
    let out = Git::read(Path::new(&here())).arg("--version").run()?;
    Ok(parse_version(&out))
}

/// The version part of `git --version` output.
pub fn parse_version(out: &str) -> String {
    let line = out.lines().next().unwrap_or("").trim();
    line.strip_prefix("git version ")
        .unwrap_or(line)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_versions() {
        assert_eq!(parse_version("git version 2.47.1\n"), "2.47.1");
        assert_eq!(
            parse_version("git version 2.39.5 (Apple Git-154)"),
            "2.39.5 (Apple Git-154)"
        );
        assert!(!version().unwrap().is_empty());
    }

    #[test]
    fn reads_writes_and_unsets_identity() {
        let dir = tempfile::tempdir().unwrap();
        let file = ConfigFile::File(dir.path().join("gitconfig"));
        assert_eq!(identity(&file).unwrap(), Identity::default());
        set_identity(&file, " Mee ", "mee@example.com").unwrap();
        assert_eq!(
            identity(&file).unwrap(),
            Identity {
                name: Some("Mee".into()),
                email: Some("mee@example.com".into())
            }
        );
        set_identity(&file, "Mee", "").unwrap();
        assert_eq!(identity(&file).unwrap().email, None);
        // Unsetting an unset key is fine.
        set_identity(&file, "Mee", "").unwrap();
    }
}
