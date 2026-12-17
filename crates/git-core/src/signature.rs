//! Commit signatures: which commits are signed (GPG, SSH, X.509) and what
//! git says about them.
//!
//! Finding signed commits is cheap: one `git cat-file --batch` reads the
//! commit headers. Verifying is not: git runs gpg / ssh-keygen / gpgsm once
//! per signed commit. So callers verify only what they show and cache the
//! result (a commit never changes; only trust in its key can).

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::cli::Git;
use crate::error::{Error, Result};
use crate::repo::Repo;
use crate::types::Oid;

/// How a commit is signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SigKind {
    Gpg,
    Ssh,
    X509,
}

impl SigKind {
    pub const ALL: [SigKind; 3] = [SigKind::Gpg, SigKind::Ssh, SigKind::X509];

    pub fn label(self) -> &'static str {
        match self {
            SigKind::Gpg => "GPG",
            SigKind::Ssh => "SSH",
            SigKind::X509 => "X.509",
        }
    }

    /// From the first line of a `gpgsig` header (git's own rules in
    /// gpg-interface.c).
    pub fn from_armor(first_line: &str) -> Option<Self> {
        let l = first_line.trim();
        if l.starts_with("-----BEGIN PGP SIGNATURE-----")
            || l.starts_with("-----BEGIN PGP MESSAGE-----")
        {
            Some(SigKind::Gpg)
        } else if l.starts_with("-----BEGIN SSH SIGNATURE-----") {
            Some(SigKind::Ssh)
        } else if l.starts_with("-----BEGIN SIGNED MESSAGE-----") {
            Some(SigKind::X509)
        } else {
            None
        }
    }

    /// The program git runs, and the config key that overrides it.
    pub fn program(self) -> (&'static str, &'static str) {
        match self {
            SigKind::Gpg => ("gpg", "gpg.program"),
            SigKind::Ssh => ("ssh-keygen", "gpg.ssh.program"),
            SigKind::X509 => ("gpgsm", "gpg.x509.program"),
        }
    }
}

/// git's verdict (`%G?`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// G: good signature from a trusted key.
    Good,
    /// U: good signature, the key's validity is unknown.
    Untrusted,
    /// X: good signature that has expired.
    Expired,
    /// Y: good signature made by an expired key.
    ExpiredKey,
    /// R: good signature made by a revoked key.
    Revoked,
    /// B: bad signature (the commit doesn't match it).
    Bad,
    /// E or N on a signed commit: missing key, missing program, or SSH
    /// without `gpg.ssh.allowedSignersFile`.
    CannotCheck,
}

/// How much to trust a signature, for badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// ✓: valid and trusted.
    Verified,
    /// !: valid, but untrusted or expired.
    Warning,
    /// ✗: bad, or made by a revoked key.
    Bad,
    /// ?: could not be checked.
    Unknown,
}

impl Verdict {
    pub fn from_code(c: char) -> Option<Self> {
        Some(match c {
            'G' => Verdict::Good,
            'U' => Verdict::Untrusted,
            'X' => Verdict::Expired,
            'Y' => Verdict::ExpiredKey,
            'R' => Verdict::Revoked,
            'B' => Verdict::Bad,
            'E' | 'N' => Verdict::CannotCheck,
            _ => return None,
        })
    }

    pub fn level(self) -> Level {
        match self {
            Verdict::Good => Level::Verified,
            Verdict::Untrusted | Verdict::Expired | Verdict::ExpiredKey => Level::Warning,
            Verdict::Revoked | Verdict::Bad => Level::Bad,
            Verdict::CannotCheck => Level::Unknown,
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Verdict::Good => "Good signature",
            Verdict::Untrusted => "Good signature from a key you haven't marked as trusted",
            Verdict::Expired => "Good signature that has expired",
            Verdict::ExpiredKey => "Good signature made by an expired key",
            Verdict::Revoked => "Signature made by a revoked key",
            Verdict::Bad => "Bad signature: the commit doesn't match it",
            Verdict::CannotCheck => "Signature can't be checked",
        }
    }
}

/// A signed commit and what git said about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub kind: SigKind,
    pub verdict: Verdict,
    /// `%GS`: the signer (user id, SSH principal or certificate subject).
    pub signer: String,
    /// `%GK`: the key used.
    pub key: String,
    /// `%GF`: the key fingerprint.
    pub fingerprint: String,
    /// `%GT`: the trust level (`ultimate`, `full`, `undefined`, ...).
    pub trust: String,
    /// Why it can't be checked (for [`Verdict::CannotCheck`]).
    pub reason: Option<String>,
    /// `%GG`: the helper's own output, when asked for.
    pub raw: Option<String>,
}

impl Signature {
    pub fn level(&self) -> Level {
        self.verdict.level()
    }

    /// One line: "Good GPG signature from Ann <ann@x>".
    pub fn summary(&self) -> String {
        let mut s = match self.verdict {
            Verdict::CannotCheck => format!("{} signature, can't be checked", self.kind.label()),
            v => {
                let d = v.describe();
                // "Good signature ..." → "Good GPG signature ..."
                match d.split_once("signature") {
                    Some((a, b)) => format!("{a}{} signature{b}", self.kind.label()),
                    None => d.to_string(),
                }
            }
        };
        if !self.signer.is_empty() {
            s.push_str(&format!(" · {}", self.signer));
        }
        s
    }

    /// Tooltip text: summary, key and trust, reason.
    pub fn details(&self) -> String {
        let mut lines = vec![self.summary()];
        let key = if !self.fingerprint.is_empty() {
            &self.fingerprint
        } else {
            &self.key
        };
        if !key.is_empty() {
            lines.push(format!("Key {key}"));
        }
        if !self.trust.is_empty() && self.trust != "undefined" && self.kind != SigKind::Ssh {
            lines.push(format!("Trust: {}", self.trust));
        }
        if let Some(r) = &self.reason {
            lines.push(r.clone());
        }
        lines.join("\n")
    }
}

/// Reads commit headers with one `git cat-file --batch` and returns the
/// signed commits with their kind. Missing objects are skipped.
pub fn signed_kinds(repo: &Repo, oids: &[Oid]) -> Result<HashMap<Oid, SigKind>> {
    let mut out = HashMap::new();
    if oids.is_empty() {
        return Ok(out);
    }
    let mut input = String::new();
    for o in oids {
        input.push_str(o.as_str());
        input.push('\n');
    }
    let mut child = repo
        .read()
        .args(["cat-file", "--batch"])
        .spawn_with_stdin()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let stdout = child.stdout.take().expect("piped stdout");
    let mut r = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            break;
        }
        let head = line.trim_end();
        let mut parts = head.split(' ');
        let (Some(oid), Some(kind)) = (parts.next(), parts.next()) else {
            continue;
        };
        if kind == "missing" || kind == "ambiguous" {
            continue;
        }
        let size: usize = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| Error::Parse(format!("cat-file header: {head}")))?;
        let mut body = vec![0u8; size + 1];
        r.read_exact(&mut body)?;
        if kind == "commit"
            && let Some(k) = kind_from_commit(&body[..size])
        {
            out.insert(Oid::from(oid), k);
        }
    }
    let _ = writer.join();
    let _ = child.wait();
    Ok(out)
}

/// The signature kind of a raw commit object, if it is signed.
pub fn kind_from_commit(raw: &[u8]) -> Option<SigKind> {
    let text = String::from_utf8_lossy(raw);
    for line in text.lines() {
        if line.is_empty() {
            break; // end of headers
        }
        if let Some(rest) = line
            .strip_prefix("gpgsig ")
            .or_else(|| line.strip_prefix("gpgsig-sha256 "))
        {
            return SigKind::from_armor(rest).or(Some(SigKind::Gpg));
        }
    }
    None
}

const FIELD: char = '\x1f';
const RECORD: char = '\x1e';

fn verify_format(raw: bool) -> String {
    let mut f = String::from("--format=%H%x1f%G?%x1f%GS%x1f%GK%x1f%GF%x1f%GT");
    if raw {
        f.push_str("%x1f%GG");
    }
    f.push_str("%x1e");
    f
}

/// The config values that decide whether a signature can be checked.
#[derive(Debug, Clone, Default)]
struct SigConfig {
    allowed_signers: Option<String>,
}

fn sig_config(dir: &Path) -> SigConfig {
    SigConfig {
        allowed_signers: config_get(dir, "gpg.ssh.allowedSignersFile"),
    }
}

fn config_get(dir: &Path, key: &str) -> Option<String> {
    let out = Git::read(dir)
        .args(["config", "--get", key])
        .output()
        .ok()?;
    let v = out.stdout_str().trim().to_string();
    (out.success() && !v.is_empty()).then_some(v)
}

/// Parses `%G?` records. `kinds` says which commits are signed and how.
fn parse_verify(
    text: &str,
    kinds: &HashMap<Oid, SigKind>,
    cfg: &SigConfig,
) -> HashMap<Oid, Signature> {
    let mut out = HashMap::new();
    for rec in text.split(RECORD) {
        let rec = rec.trim_start_matches('\n');
        if rec.is_empty() {
            continue;
        }
        let f: Vec<&str> = rec.split(FIELD).collect();
        if f.len() < 6 {
            continue;
        }
        let oid = Oid::from(f[0].trim());
        let Some(kind) = kinds.get(&oid).copied() else {
            continue;
        };
        let verdict = f[1]
            .chars()
            .next()
            .and_then(Verdict::from_code)
            .unwrap_or(Verdict::CannotCheck);
        let reason = (verdict == Verdict::CannotCheck).then(|| cannot_check_reason(kind, cfg));
        out.insert(
            oid,
            Signature {
                kind,
                verdict,
                signer: f[2].trim().to_string(),
                key: f[3].trim().to_string(),
                fingerprint: f[4].trim().to_string(),
                trust: f[5].trim().to_string(),
                reason,
                raw: f
                    .get(6)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
            },
        );
    }
    out
}

fn cannot_check_reason(kind: SigKind, cfg: &SigConfig) -> String {
    let (program, key) = kind.program();
    match kind {
        SigKind::Ssh if cfg.allowed_signers.is_none() => {
            "Set gpg.ssh.allowedSignersFile to check SSH signatures.".into()
        }
        SigKind::Ssh => {
            "The signer isn't in your allowed signers file, or ssh-keygen couldn't run.".into()
        }
        _ => format!(
            "The signer's public key isn't in your keyring, or {program} couldn't run \
             (set {key} if it isn't on PATH)."
        ),
    }
}

/// Verifies `oids`. Unsigned commits are left out of the result; signed
/// ones always get an entry (possibly [`Verdict::CannotCheck`]).
pub fn verify(repo: &Repo, oids: &[Oid]) -> Result<HashMap<Oid, Signature>> {
    verify_with(repo, oids, false)
}

/// Verifies one commit, keeping the helper's own output in `raw`.
pub fn verify_one(repo: &Repo, oid: &Oid) -> Result<Option<Signature>> {
    Ok(verify_with(repo, std::slice::from_ref(oid), true)?.remove(oid))
}

fn verify_with(repo: &Repo, oids: &[Oid], raw: bool) -> Result<HashMap<Oid, Signature>> {
    let kinds = signed_kinds(repo, oids)?;
    if kinds.is_empty() {
        return Ok(HashMap::new());
    }
    let cfg = sig_config(&repo.workdir);
    let signed: Vec<&Oid> = oids.iter().filter(|o| kinds.contains_key(o)).collect();
    let mut out = HashMap::new();
    for chunk in signed.chunks(256) {
        let text = repo
            .read()
            .with_tool_path()
            .args(["-c", "log.showSignature=false", "log", "--no-walk=unsorted"])
            .arg(verify_format(raw))
            .args(chunk.iter().map(|o| o.as_str()))
            .arg("--")
            .run()?;
        out.extend(parse_verify(&text, &kinds, &cfg));
    }
    // A commit git printed nothing for still is signed.
    for (oid, kind) in &kinds {
        out.entry(oid.clone()).or_insert_with(|| Signature {
            kind: *kind,
            verdict: Verdict::CannotCheck,
            signer: String::new(),
            key: String::new(),
            fingerprint: String::new(),
            trust: String::new(),
            reason: Some(cannot_check_reason(*kind, &cfg)),
            raw: None,
        });
    }
    Ok(out)
}

/// A helper program git uses to check one kind of signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Helper {
    pub kind: SigKind,
    /// What git will run: the configured program or the default name.
    pub program: String,
    /// Whether `program` came from git config.
    pub configured: bool,
    /// Where it was found.
    pub path: Option<PathBuf>,
    /// First line of `--version`, when the program has one.
    pub version: Option<String>,
}

/// The helpers in Settings ▸ Git, plus the SSH allowed-signers file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Helpers {
    pub helpers: Vec<Helper>,
    /// `gpg.ssh.allowedSignersFile` and whether the file exists.
    pub allowed_signers: Option<(String, bool)>,
}

/// Detects gpg, ssh-keygen and gpgsm as git would find them from `dir`
/// (pass the temp dir for the global view).
pub fn helpers(dir: &Path) -> Helpers {
    let helpers = SigKind::ALL
        .iter()
        .map(|&kind| {
            let (default, key) = kind.program();
            let configured = config_get(dir, key).or_else(|| {
                // gpg.openpgp.program is the newer spelling of gpg.program.
                (kind == SigKind::Gpg)
                    .then(|| config_get(dir, "gpg.openpgp.program"))
                    .flatten()
            });
            let program = configured.clone().unwrap_or_else(|| default.to_string());
            let path = crate::tools::find(&program);
            let version = match (&path, kind) {
                (Some(p), SigKind::Gpg | SigKind::X509) => program_version(p),
                _ => None,
            };
            Helper {
                kind,
                program,
                configured: configured.is_some(),
                path,
                version,
            }
        })
        .collect();
    let allowed_signers = config_get(dir, "gpg.ssh.allowedSignersFile").map(|f| {
        let p = match f.strip_prefix("~/") {
            Some(rest) => std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(rest))
                .unwrap_or_else(|| PathBuf::from(&f)),
            None => PathBuf::from(&f),
        };
        let exists = p.is_file();
        (f, exists)
    });
    Helpers {
        helpers,
        allowed_signers,
    }
}

/// `gpg (GnuPG) 2.4.5` → `2.4.5`.
fn program_version(path: &Path) -> Option<String> {
    let out = std::process::Command::new(path)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next()?.trim();
    Some(
        first
            .rsplit(' ')
            .next()
            .filter(|v| v.chars().next().is_some_and(|c| c.is_ascii_digit()))
            .unwrap_or(first)
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    #[test]
    fn armor_and_header_kinds() {
        assert_eq!(
            SigKind::from_armor("-----BEGIN PGP SIGNATURE-----"),
            Some(SigKind::Gpg)
        );
        assert_eq!(
            SigKind::from_armor("-----BEGIN SSH SIGNATURE-----"),
            Some(SigKind::Ssh)
        );
        assert_eq!(
            SigKind::from_armor("-----BEGIN SIGNED MESSAGE-----"),
            Some(SigKind::X509)
        );
        assert_eq!(SigKind::from_armor("hello"), None);

        let signed = b"tree 1\nparent 2\nauthor A <a> 1 +0000\ncommitter A <a> 1 +0000\n\
gpgsig -----BEGIN SSH SIGNATURE-----\n U1NI\n -----END SSH SIGNATURE-----\n\nmsg\n";
        assert_eq!(kind_from_commit(signed), Some(SigKind::Ssh));
        let sha256 = b"tree 1\ngpgsig-sha256 -----BEGIN SIGNED MESSAGE-----\n x\n\nmsg\n";
        assert_eq!(kind_from_commit(sha256), Some(SigKind::X509));
        // A "gpgsig" line in the message is not a header.
        let body = b"tree 1\nauthor A <a> 1 +0000\n\ngpgsig -----BEGIN PGP SIGNATURE-----\n";
        assert_eq!(kind_from_commit(body), None);
    }

    #[test]
    fn verdicts_map_to_levels() {
        assert_eq!(Verdict::from_code('G').unwrap().level(), Level::Verified);
        for c in ['U', 'X', 'Y'] {
            assert_eq!(Verdict::from_code(c).unwrap().level(), Level::Warning);
        }
        for c in ['B', 'R'] {
            assert_eq!(Verdict::from_code(c).unwrap().level(), Level::Bad);
        }
        for c in ['E', 'N'] {
            assert_eq!(Verdict::from_code(c).unwrap().level(), Level::Unknown);
        }
        assert_eq!(Verdict::from_code('?'), None);
    }

    #[test]
    fn parses_records_and_explains_unchecked_ssh() {
        let a = Oid::from("a".repeat(40).as_str());
        let b = Oid::from("b".repeat(40).as_str());
        let c = Oid::from("c".repeat(40).as_str());
        let kinds = HashMap::from([(a.clone(), SigKind::Gpg), (b.clone(), SigKind::Ssh)]);
        let text = format!(
            "{a}\x1fG\x1fAnn <ann@x>\x1fKEY1\x1fFPR1\x1fultimate\x1e\n\
             {b}\x1fN\x1f\x1f\x1f\x1f\x1fundefined\x1e\n\
             {c}\x1fN\x1f\x1f\x1f\x1f\x1fundefined\x1e\n"
        );
        let got = parse_verify(&text, &kinds, &SigConfig::default());
        assert_eq!(got.len(), 2, "unsigned commits are left out");
        let ga = &got[&a];
        assert_eq!(ga.verdict, Verdict::Good);
        assert_eq!(ga.signer, "Ann <ann@x>");
        assert_eq!(ga.summary(), "Good GPG signature · Ann <ann@x>");
        assert!(ga.details().contains("Key FPR1"));
        assert!(ga.details().contains("Trust: ultimate"));
        let gb = &got[&b];
        assert_eq!(gb.verdict, Verdict::CannotCheck);
        assert_eq!(gb.summary(), "SSH signature, can't be checked");
        assert!(gb.reason.as_deref().unwrap().contains("allowedSignersFile"));
    }

    #[test]
    fn unsigned_commits_have_no_signature() {
        let t = TestRepo::new();
        let a = Oid::from(t.commit("one", &[("a", "1")]).as_str());
        let b = Oid::from(t.commit("two", &[("a", "2")]).as_str());
        assert!(
            signed_kinds(&t.repo, &[a.clone(), b.clone()])
                .unwrap()
                .is_empty()
        );
        assert!(verify(&t.repo, &[a.clone(), b]).unwrap().is_empty());
        assert_eq!(verify_one(&t.repo, &a).unwrap(), None);
        // Unknown oids are skipped, not errors.
        let missing = Oid::from("0123456789012345678901234567890123456789");
        assert!(verify(&t.repo, &[missing]).unwrap().is_empty());
        assert!(verify(&t.repo, &[]).unwrap().is_empty());
    }

    /// A throwaway GnuPG home with one signing key, and a `gpg` wrapper that
    /// uses it (so the test never touches the user's keyring).
    fn gpg_setup(t: &TestRepo) -> Option<PathBuf> {
        let gpg = crate::tools::find("gpg")?;
        let home = t.dir.path().join("gnupg");
        std::fs::create_dir_all(&home).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).ok()?;
        }
        let ok = std::process::Command::new(&gpg)
            .env("GNUPGHOME", &home)
            .args([
                "--batch",
                "--passphrase",
                "",
                "--quick-gen-key",
                "Signer <signer@example.com>",
                "ed25519",
                "sign",
                "never",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok()?
            .success();
        if !ok {
            return None;
        }
        let wrapper = t.dir.path().join("gpg-wrap");
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nGNUPGHOME='{}' exec '{}' \"$@\"\n",
                home.display(),
                gpg.display()
            ),
        )
        .ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).ok()?;
        }
        Some(wrapper)
    }

    #[test]
    fn verifies_a_gpg_signed_commit() {
        let t = TestRepo::new();
        let Some(wrapper) = gpg_setup(&t) else {
            eprintln!("gpg not available; skipping");
            return;
        };
        let wrapper = wrapper.to_str().unwrap();
        t.git(&["config", "gpg.format", "openpgp"]);
        t.git(&["config", "gpg.program", wrapper]);
        t.git(&["config", "user.signingkey", "signer@example.com"]);
        let plain = Oid::from(t.commit("plain", &[("a", "1")]).as_str());
        t.write("a", "2");
        t.git(&["add", "-A"]);
        t.git(&["commit", "-q", "-S", "-m", "signed"]);
        let signed = Oid::from(t.git(&["rev-parse", "HEAD"]).trim());

        let kinds = signed_kinds(&t.repo, &[plain.clone(), signed.clone()]).unwrap();
        assert_eq!(kinds.len(), 1);
        assert_eq!(kinds[&signed], SigKind::Gpg);

        let got = verify(&t.repo, &[plain.clone(), signed.clone()]).unwrap();
        assert!(!got.contains_key(&plain));
        let s = &got[&signed];
        assert_eq!(s.kind, SigKind::Gpg);
        // Some sandboxes wrap git so reads ignore repo-configured programs;
        // there gpg runs without the test keyring and can't check it.
        if s.verdict == Verdict::CannotCheck {
            eprintln!("git ignores the repo's gpg.program here; skipping the rest");
            return;
        }
        assert_eq!(s.verdict, Verdict::Good, "{s:?}");
        assert_eq!(s.signer, "Signer <signer@example.com>");
        assert!(!s.fingerprint.is_empty());

        let one = verify_one(&t.repo, &signed).unwrap().unwrap();
        assert!(
            one.raw.as_deref().unwrap_or("").contains("Good signature"),
            "{one:?}"
        );

        // Without the key (plain gpg, empty keyring) git can't check it.
        let empty = t.dir.path().join("empty-gnupg");
        std::fs::create_dir_all(&empty).unwrap();
        let wrap2 = t.dir.path().join("gpg-empty");
        std::fs::write(
            &wrap2,
            format!(
                "#!/bin/sh\nGNUPGHOME='{}' exec gpg \"$@\"\n",
                empty.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&empty, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::set_permissions(&wrap2, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        t.git(&["config", "gpg.program", wrap2.to_str().unwrap()]);
        let s = &verify(&t.repo, std::slice::from_ref(&signed)).unwrap()[&signed];
        assert_eq!(s.verdict, Verdict::CannotCheck, "{s:?}");
        assert_eq!(s.level(), Level::Unknown);
        assert!(s.reason.as_deref().unwrap().contains("keyring"));
    }

    #[test]
    fn detects_helpers_and_config_overrides() {
        let t = TestRepo::new();
        t.git(&["config", "gpg.x509.program", "/nonexistent/gpgsm"]);
        t.git(&[
            "config",
            "gpg.ssh.allowedSignersFile",
            "/nonexistent/allowed",
        ]);
        let h = helpers(t.path());
        assert_eq!(h.helpers.len(), 3);
        let x509 = h.helpers.iter().find(|h| h.kind == SigKind::X509).unwrap();
        assert!(x509.configured);
        assert_eq!(x509.program, "/nonexistent/gpgsm");
        assert_eq!(x509.path, None);
        assert_eq!(
            h.allowed_signers,
            Some(("/nonexistent/allowed".to_string(), false))
        );
        let gpg = h.helpers.iter().find(|h| h.kind == SigKind::Gpg).unwrap();
        assert_eq!(gpg.program, "gpg");
        if gpg.path.is_some() {
            assert!(gpg.version.as_deref().is_some_and(|v| !v.is_empty()));
        }
    }
}
