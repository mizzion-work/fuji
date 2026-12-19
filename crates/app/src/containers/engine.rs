//! Talking to the container runtime, and deciding which repository each
//! container, image and volume belongs to. No GPUI.
//!
//! Fuji shells out to a Docker-compatible CLI the same way it shells out to
//! git: `docker` covers Docker Desktop, OrbStack, Colima, Rancher Desktop
//! and Podman's docker shim (whatever `docker context` points at); `podman`
//! is used when there is no `docker`. Everything is read with `inspect`
//! (full JSON: labels, mounts, ports), which both CLIs share.
//!
//! A container belongs to a worktree when (first match wins):
//! 1. it was linked by hand (the store's `manual` entries),
//! 2. Compose started it from inside the worktree
//!    (`com.docker.compose.project.working_dir`),
//! 3. it is a Dev Container of the worktree (`devcontainer.local_folder`),
//! 4. it bind-mounts a path inside the worktree (`-v $PWD:/app`),
//! 5. Fuji saw it belong there before (the store), even if 2-4 no longer
//!    hold (a container recreated without the mount keeps its owner).
//!
//! The deepest worktree wins, so an agent worktree under `.worktrees/` of
//! the main checkout owns what runs from it. Images belong where a container
//! of theirs, or their Compose project, belongs; volumes likewise.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

// ----------------------------------------------------------------- runtime

/// Which CLI Fuji drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cli {
    Docker,
    Podman,
}

/// A container runtime CLI found on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runtime {
    pub program: PathBuf,
    pub cli: Cli,
    /// `docker context show` ("orbstack", "desktop-linux", "colima"…).
    pub context: Option<String>,
}

impl Runtime {
    /// "OrbStack", "Docker Desktop", "Colima", "Podman"…
    pub fn display_name(&self) -> String {
        if self.cli == Cli::Podman {
            return "Podman".into();
        }
        match self.context.as_deref() {
            Some(c) => context_name(c),
            None => "Docker".into(),
        }
    }

    /// A command for the runtime with a `PATH` that finds its helpers
    /// (credential helpers, compose plugins) even when Fuji was started
    /// from the Finder.
    pub fn command(&self) -> Command {
        let mut cmd = git_core::tools::command(&self.program);
        cmd.env("PATH", search_path());
        cmd
    }

    /// Runs the CLI with `args` and returns stdout, or stderr as the error.
    pub fn run(&self, args: &[&str]) -> Result<String, String> {
        let out = self
            .command()
            .args(args)
            .output()
            .map_err(|e| format!("{}: {e}", self.program.display()))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(if err.is_empty() {
                format!("{} exited with {}", self.cli_name(), out.status)
            } else {
                err
            })
        }
    }

    /// `docker` / `podman`, for messages and terminal commands.
    pub fn cli_name(&self) -> &'static str {
        match self.cli {
            Cli::Docker => "docker",
            Cli::Podman => "podman",
        }
    }

    /// The program as typed in a shell (quoted when it has spaces).
    pub fn shell_program(&self) -> String {
        let p = self.program.to_string_lossy();
        if p.contains(' ') {
            format!("\"{p}\"")
        } else {
            p.into_owned()
        }
    }
}

/// Human name of a docker context.
pub fn context_name(context: &str) -> String {
    match context {
        "orbstack" => "OrbStack".into(),
        "desktop-linux" | "desktop-windows" => "Docker Desktop".into(),
        "colima" => "Colima".into(),
        "rancher-desktop" => "Rancher Desktop".into(),
        "default" => "Docker".into(),
        c if c.starts_with("colima-") => format!("Colima ({})", &c[7..]),
        c => format!("Docker ({c})"),
    }
}

/// Where Docker-compatible CLIs live besides `PATH`.
fn runtime_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join(".orbstack/bin"));
        dirs.push(home.join(".docker/bin"));
        dirs.push(home.join(".rd/bin"));
    }
    if cfg!(target_os = "macos") {
        dirs.push("/Applications/OrbStack.app/Contents/MacOS/xbin".into());
        dirs.push("/Applications/Docker.app/Contents/Resources/bin".into());
        dirs.push("/opt/podman/bin".into());
    }
    if cfg!(windows) {
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            let pf = PathBuf::from(pf);
            dirs.push(
                pf.join("Docker")
                    .join("Docker")
                    .join("resources")
                    .join("bin"),
            );
            dirs.push(pf.join("RedHat").join("Podman"));
        }
    }
    dirs
}

/// `PATH` for runtime commands: Fuji's usual search path plus the runtime
/// install directories.
fn search_path() -> std::ffi::OsString {
    let mut dirs = git_core::tools::search_dirs();
    for d in runtime_dirs() {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

fn find_in(dirs: &[PathBuf], program: &str) -> Option<PathBuf> {
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{program}.exe"), program.to_string()]
    } else {
        vec![program.to_string()]
    };
    dirs.iter()
        .flat_map(|d| names.iter().map(move |n| d.join(n)))
        .find(|p| p.is_file())
}

/// Finds the runtime: `preferred` (a program name or path) when set, else
/// `docker`, else `podman`. Asks `docker` for its context.
pub fn detect(preferred: Option<&str>) -> Option<Runtime> {
    let mut dirs = git_core::tools::search_dirs();
    dirs.extend(runtime_dirs());
    let pick = |program: &str| -> Option<PathBuf> {
        git_core::tools::find(program).or_else(|| find_in(&dirs, program))
    };
    let program = match preferred.map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) => pick(p)?,
        None => pick("docker").or_else(|| pick("podman"))?,
    };
    let stem = program
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let cli = if stem.contains("podman") {
        Cli::Podman
    } else {
        Cli::Docker
    };
    let mut rt = Runtime {
        program,
        cli,
        context: None,
    };
    if cli == Cli::Docker {
        rt.context = rt
            .run(&["context", "show"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
    }
    Some(rt)
}

// ------------------------------------------------------------------ objects

/// A container's state as the runtime reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Running,
    Paused,
    Restarting,
    Created,
    Exited,
    Dead,
    Other,
}

impl State {
    pub fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "running" | "up" => Self::Running,
            "paused" => Self::Paused,
            "restarting" => Self::Restarting,
            "created" | "configured" | "initialized" => Self::Created,
            "exited" | "stopped" | "stopping" => Self::Exited,
            "dead" | "removing" => Self::Dead,
            _ => Self::Other,
        }
    }

    pub fn is_up(self) -> bool {
        matches!(self, Self::Running | Self::Paused | Self::Restarting)
    }

    /// Glyph and word: state is never colour alone.
    pub fn badge(self) -> (&'static str, &'static str) {
        match self {
            Self::Running => ("▶", "Running"),
            Self::Paused => ("‖", "Paused"),
            Self::Restarting => ("↻", "Restarting"),
            Self::Created => ("○", "Created"),
            Self::Exited => ("■", "Stopped"),
            Self::Dead => ("✕", "Dead"),
            Self::Other => ("?", "Unknown"),
        }
    }

    pub fn as_str(self) -> &'static str {
        self.badge().1
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// "bind", "volume", "tmpfs"…
    pub kind: String,
    /// Host path (bind) or empty.
    pub source: String,
    pub destination: String,
    /// Volume name (volume mounts).
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub id: String,
    pub name: String,
    /// The image as configured ("postgres:16").
    pub image: String,
    pub image_id: String,
    pub state: State,
    pub exit_code: Option<i64>,
    /// "healthy" / "unhealthy" / "starting".
    pub health: Option<String>,
    pub labels: BTreeMap<String, String>,
    pub mounts: Vec<Mount>,
    /// "8080→80/tcp".
    pub ports: Vec<Port>,
    pub created: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub host: u16,
    pub container: String,
}

impl Port {
    pub fn label(&self) -> String {
        format!("{}→{}", self.host, self.container)
    }
}

impl Container {
    pub fn short_id(&self) -> &str {
        let id = self.id.strip_prefix("sha256:").unwrap_or(&self.id);
        &id[..id.len().min(12)]
    }

    pub fn compose_project(&self) -> Option<&str> {
        self.labels
            .get("com.docker.compose.project")
            .map(String::as_str)
    }

    pub fn compose_service(&self) -> Option<&str> {
        self.labels
            .get("com.docker.compose.service")
            .map(String::as_str)
    }

    pub fn compose_dir(&self) -> Option<&str> {
        self.labels
            .get("com.docker.compose.project.working_dir")
            .map(String::as_str)
    }

    /// Compose files, comma separated in the label.
    pub fn compose_files(&self) -> Vec<String> {
        self.labels
            .get("com.docker.compose.project.config_files")
            .map(|s| {
                s.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn volume_names(&self) -> impl Iterator<Item = &str> {
        self.mounts.iter().filter_map(|m| m.name.as_deref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub id: String,
    /// "postgres:16"; empty for untagged images.
    pub tags: Vec<String>,
    pub size: u64,
    pub labels: BTreeMap<String, String>,
    pub created: String,
}

impl Image {
    pub fn short_id(&self) -> &str {
        let id = self.id.strip_prefix("sha256:").unwrap_or(&self.id);
        &id[..id.len().min(12)]
    }

    pub fn display(&self) -> String {
        self.tags
            .first()
            .cloned()
            .unwrap_or_else(|| format!("<none> {}", self.short_id()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub name: String,
    pub driver: String,
    pub labels: BTreeMap<String, String>,
    pub created: String,
}

/// Everything the runtime has, read in one go.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub containers: Vec<Container>,
    pub images: Vec<Image>,
    pub volumes: Vec<Volume>,
}

/// Reads containers, images and volumes.
pub fn snapshot(rt: &Runtime) -> Result<Snapshot, String> {
    let ids = lines(&rt.run(&["ps", "-a", "-q", "--no-trunc"])?);
    let containers = if ids.is_empty() {
        Vec::new()
    } else {
        let mut args = vec!["container", "inspect"];
        args.extend(ids.iter().map(String::as_str));
        parse_containers(&rt.run(&args)?)?
    };
    let mut image_ids = lines(&rt.run(&["image", "ls", "-q", "--no-trunc"])?);
    dedup(&mut image_ids);
    let images = if image_ids.is_empty() {
        Vec::new()
    } else {
        let mut args = vec!["image", "inspect"];
        args.extend(image_ids.iter().map(String::as_str));
        parse_images(&rt.run(&args)?)?
    };
    let names = lines(&rt.run(&["volume", "ls", "-q"])?);
    let volumes = if names.is_empty() {
        Vec::new()
    } else {
        let mut args = vec!["volume", "inspect"];
        args.extend(names.iter().map(String::as_str));
        parse_volumes(&rt.run(&args)?)?
    };
    Ok(Snapshot {
        containers,
        images,
        volumes,
    })
}

fn lines(s: &str) -> Vec<String> {
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

fn dedup(v: &mut Vec<String>) {
    let mut seen = HashSet::new();
    v.retain(|x| seen.insert(x.clone()));
}

fn str_at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = v;
    for p in path {
        cur = cur.get(p)?;
    }
    cur.as_str()
}

fn labels_at(v: &Value, path: &[&str]) -> BTreeMap<String, String> {
    let mut cur = v;
    for p in path {
        match cur.get(p) {
            Some(n) => cur = n,
            None => return BTreeMap::new(),
        }
    }
    cur.as_object()
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn array(json: &str) -> Result<Vec<Value>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("unexpected output: {e}"))?;
    match v {
        Value::Array(a) => Ok(a),
        Value::Null => Ok(Vec::new()),
        other => Ok(vec![other]),
    }
}

/// Parses `docker container inspect` output.
pub fn parse_containers(json: &str) -> Result<Vec<Container>, String> {
    Ok(array(json)?.iter().map(parse_container).collect())
}

fn parse_container(v: &Value) -> Container {
    let name = str_at(v, &["Name"])
        .unwrap_or_default()
        .trim_start_matches('/')
        .to_string();
    let state = v.get("State");
    let status = state
        .and_then(|s| s.get("Status"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let health = state
        .and_then(|s| s.get("Health"))
        .and_then(|h| h.get("Status"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let mounts = v
        .get("Mounts")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|m| Mount {
                    kind: str_at(m, &["Type"]).unwrap_or("bind").to_string(),
                    source: str_at(m, &["Source"]).unwrap_or("").to_string(),
                    destination: str_at(m, &["Destination"]).unwrap_or("").to_string(),
                    name: str_at(m, &["Name"])
                        .filter(|n| !n.is_empty())
                        .map(String::from),
                })
                .collect()
        })
        .unwrap_or_default();
    let mut ports: Vec<Port> = Vec::new();
    if let Some(map) = v
        .get("NetworkSettings")
        .and_then(|n| n.get("Ports"))
        .and_then(Value::as_object)
    {
        for (container, binds) in map {
            for b in binds.as_array().into_iter().flatten() {
                let host = str_at(b, &["HostPort"])
                    .and_then(|p| p.parse::<u16>().ok())
                    .or_else(|| b.get("HostPort").and_then(Value::as_u64).map(|p| p as u16));
                if let Some(host) = host {
                    let p = Port {
                        host,
                        container: container.clone(),
                    };
                    if !ports.contains(&p) {
                        ports.push(p);
                    }
                }
            }
        }
    }
    ports.sort_by(|a, b| a.host.cmp(&b.host).then(a.container.cmp(&b.container)));
    Container {
        id: str_at(v, &["Id"]).unwrap_or_default().to_string(),
        name,
        image: str_at(v, &["Config", "Image"])
            .or_else(|| str_at(v, &["ImageName"]))
            .unwrap_or_default()
            .to_string(),
        image_id: str_at(v, &["Image"]).unwrap_or_default().to_string(),
        state: State::parse(status),
        exit_code: state
            .and_then(|s| s.get("ExitCode"))
            .and_then(Value::as_i64),
        health,
        labels: labels_at(v, &["Config", "Labels"]),
        mounts,
        ports,
        created: str_at(v, &["Created"]).unwrap_or_default().to_string(),
    }
}

/// Parses `docker image inspect` output.
pub fn parse_images(json: &str) -> Result<Vec<Image>, String> {
    Ok(array(json)?
        .iter()
        .map(|v| {
            let mut labels = labels_at(v, &["Config", "Labels"]);
            if labels.is_empty() {
                labels = labels_at(v, &["Labels"]);
            }
            Image {
                id: str_at(v, &["Id"]).unwrap_or_default().to_string(),
                tags: v
                    .get("RepoTags")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .filter(|t| !t.starts_with("<none>"))
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default(),
                size: v.get("Size").and_then(Value::as_u64).unwrap_or(0),
                labels,
                created: str_at(v, &["Created"]).unwrap_or_default().to_string(),
            }
        })
        .collect())
}

/// Parses `docker volume inspect` output.
pub fn parse_volumes(json: &str) -> Result<Vec<Volume>, String> {
    Ok(array(json)?
        .iter()
        .map(|v| Volume {
            name: str_at(v, &["Name"]).unwrap_or_default().to_string(),
            driver: str_at(v, &["Driver"]).unwrap_or("local").to_string(),
            labels: labels_at(v, &["Labels"]),
            created: str_at(v, &["CreatedAt"]).unwrap_or_default().to_string(),
        })
        .collect())
}

// -------------------------------------------------------------- attribution

/// A worktree containers can belong to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    /// The worktree path as Fuji knows it (the key in the store).
    pub path: PathBuf,
    /// Its comparable form (see [`norm`]).
    pub key: String,
}

impl Root {
    pub fn new(path: PathBuf) -> Self {
        let key = norm(&path.to_string_lossy());
        Self { path, key }
    }
}

/// Why a container belongs to its worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    Manual,
    Compose,
    DevContainer,
    BindMount(String),
    Remembered,
}

impl Why {
    pub fn label(&self) -> String {
        match self {
            Why::Manual => "linked by you".into(),
            Why::Compose => "Compose".into(),
            Why::DevContainer => "Dev Container".into(),
            Why::BindMount(p) if p == "." => "mounts the worktree".into(),
            Why::BindMount(p) => format!("mounts {p}"),
            Why::Remembered => "seen here before".into(),
        }
    }
}

/// A path in a comparable form: separators unified, trailing slash gone,
/// Docker Desktop's VM prefixes removed, case folded where the file system
/// usually ignores case.
pub fn norm(path: &str) -> String {
    let mut p = path.trim().replace('\\', "/");
    // Docker Desktop on macOS (old) and Windows report host paths with a
    // prefix of the VM's mount.
    if let Some(rest) = p.strip_prefix("/host_mnt/") {
        p = format!("/{rest}");
    }
    for prefix in ["/run/desktop/mnt/host/", "/mnt/host/", "/mnt/"] {
        if let Some(rest) = p.strip_prefix(prefix)
            && rest.len() >= 2
            && rest.as_bytes()[1] == b'/'
            && rest.as_bytes()[0].is_ascii_alphabetic()
            && (cfg!(windows) || prefix != "/mnt/")
        {
            p = format!("{}:{}", &rest[..1], &rest[1..]);
            break;
        }
    }
    // macOS: /private/var and /var are the same place.
    if let Some(rest) = p.strip_prefix("/private/") {
        let first = rest.split('/').next().unwrap_or("");
        if matches!(first, "var" | "tmp" | "etc") {
            p = format!("/{rest}");
        }
    }
    while p.len() > 1 && p.ends_with('/') {
        p.pop();
    }
    if cfg!(any(target_os = "macos", windows)) {
        p = p.to_lowercase();
    }
    p
}

/// Index of the deepest root containing `path` (already normalised).
pub fn root_of(path_key: &str, roots: &[Root]) -> Option<usize> {
    roots
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            path_key == r.key
                || (path_key.starts_with(&r.key)
                    && (r.key.ends_with('/') || path_key[r.key.len()..].starts_with('/')))
        })
        .max_by_key(|(_, r)| r.key.len())
        .map(|(i, _)| i)
}

/// What the store remembers for attribution (see `store::Store`).
pub trait Memory {
    /// Worktree a container name was linked to by hand.
    fn manual(&self, name: &str) -> Option<&Path>;
    /// Worktree Fuji last saw the container (by name) belong to.
    fn remembered(&self, name: &str) -> Option<&Path>;
    /// The person said the container belongs to no worktree.
    fn unlinked(&self, name: &str) -> bool;
}

/// The worktree `c` belongs to, and why.
pub fn attribute(c: &Container, roots: &[Root], memory: &dyn Memory) -> Option<(usize, Why)> {
    let by_path = |p: &Path| {
        let k = norm(&p.to_string_lossy());
        roots.iter().position(|r| r.key == k)
    };
    if let Some(p) = memory.manual(&c.name) {
        return by_path(p).map(|i| (i, Why::Manual));
    }
    if memory.unlinked(&c.name) {
        return None;
    }
    if let Some(dir) = c.compose_dir()
        && let Some(i) = root_of(&norm(dir), roots)
    {
        return Some((i, Why::Compose));
    }
    if let Some(dir) = c.labels.get("devcontainer.local_folder")
        && let Some(i) = root_of(&norm(dir), roots)
    {
        return Some((i, Why::DevContainer));
    }
    let mut best: Option<(usize, usize, String)> = None;
    for m in c.mounts.iter().filter(|m| m.kind == "bind") {
        let k = norm(&m.source);
        if let Some(i) = root_of(&k, roots) {
            let depth = roots[i].key.len();
            if best.as_ref().is_none_or(|(_, d, _)| depth > *d) {
                best = Some((i, depth, m.source.clone()));
            }
        }
    }
    if let Some((i, _, src)) = best {
        return Some((i, Why::BindMount(short_path(&src, &roots[i].path))));
    }
    if let Some(p) = memory.remembered(&c.name) {
        return by_path(p).map(|i| (i, Why::Remembered));
    }
    None
}

/// `src` relative to `root` ("./data"), or `src` itself.
fn short_path(src: &str, root: &Path) -> String {
    if norm(src) == norm(&root.to_string_lossy()) {
        return ".".into();
    }
    match Path::new(src).strip_prefix(root) {
        Ok(rest) => format!("./{}", rest.to_string_lossy().replace('\\', "/")),
        Err(_) => src.to_string(),
    }
}

/// Owners of everything in a snapshot.
#[derive(Debug, Clone, Default)]
pub struct Owners {
    /// Container id → (root index, why).
    pub containers: HashMap<String, (usize, Why)>,
    /// Image id → root indices.
    pub images: HashMap<String, Vec<usize>>,
    /// Volume name → root indices.
    pub volumes: HashMap<String, Vec<usize>>,
}

/// Attributes containers, then images and volumes through them (and
/// through the Compose project label they carry). `remembered_images` /
/// `remembered_volumes`: what the store saw belong to a root before.
pub fn owners(
    snap: &Snapshot,
    roots: &[Root],
    memory: &dyn Memory,
    remembered_images: &dyn Fn(&str) -> Option<PathBuf>,
    remembered_volumes: &dyn Fn(&str) -> Option<PathBuf>,
) -> Owners {
    let mut o = Owners::default();
    let mut projects: HashMap<String, Vec<usize>> = HashMap::new();
    fn add(v: &mut Vec<usize>, i: usize) {
        if !v.contains(&i) {
            v.push(i);
        }
    }
    for c in &snap.containers {
        if let Some((i, why)) = attribute(c, roots, memory) {
            add(o.images.entry(c.image_id.clone()).or_default(), i);
            for v in c.volume_names() {
                add(o.volumes.entry(v.to_string()).or_default(), i);
            }
            if let Some(p) = c.compose_project() {
                add(projects.entry(p.to_string()).or_default(), i);
            }
            o.containers.insert(c.id.clone(), (i, why));
        }
    }
    let by_path = |p: PathBuf| {
        let k = norm(&p.to_string_lossy());
        roots.iter().position(|r| r.key == k)
    };
    for img in &snap.images {
        if let Some(p) = img.labels.get("com.docker.compose.project")
            && let Some(roots_of) = projects.get(p)
        {
            for &i in roots_of {
                add(o.images.entry(img.id.clone()).or_default(), i);
            }
        }
        if let Some(i) = remembered_images(&img.id).and_then(by_path) {
            add(o.images.entry(img.id.clone()).or_default(), i);
        }
    }
    for vol in &snap.volumes {
        if let Some(p) = vol.labels.get("com.docker.compose.project")
            && let Some(roots_of) = projects.get(p)
        {
            for &i in roots_of {
                add(o.volumes.entry(vol.name.clone()).or_default(), i);
            }
        }
        if let Some(i) = remembered_volumes(&vol.name).and_then(by_path) {
            add(o.volumes.entry(vol.name.clone()).or_default(), i);
        }
    }
    // Images of containers that are gone stay listed only through memory.
    let known: HashSet<&str> = snap.images.iter().map(|i| i.id.as_str()).collect();
    o.images.retain(|id, _| known.contains(id.as_str()));
    o
}

// ------------------------------------------------------------------ actions

/// A change Fuji asks the runtime for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Start(Vec<String>),
    Stop(Vec<String>),
    Restart(Vec<String>),
    Pause(Vec<String>),
    Unpause(Vec<String>),
    RemoveContainers(Vec<String>),
    RemoveImage(String),
    RemoveVolume(String),
    /// `compose up -d` for a project that is gone or stopped.
    ComposeUp {
        project: String,
        dir: String,
        files: Vec<String>,
    },
}

impl Op {
    /// "Start 2 containers".
    pub fn label(&self) -> String {
        fn n(v: &[String], what: &str) -> String {
            if v.len() == 1 {
                format!("{what} {}", short(&v[0]))
            } else {
                format!("{what} {} containers", v.len())
            }
        }
        match self {
            Op::Start(v) => n(v, "Start"),
            Op::Stop(v) => n(v, "Stop"),
            Op::Restart(v) => n(v, "Restart"),
            Op::Pause(v) => n(v, "Pause"),
            Op::Unpause(v) => n(v, "Resume"),
            Op::RemoveContainers(v) => n(v, "Remove"),
            Op::RemoveImage(i) => format!("Remove image {}", short(i)),
            Op::RemoveVolume(v) => format!("Remove volume {v}"),
            Op::ComposeUp { project, .. } => format!("Compose up {project}"),
        }
    }

    /// Arguments for the CLI.
    pub fn args(&self) -> Vec<String> {
        let with = |verb: &[&str], ids: &[String]| {
            let mut a: Vec<String> = verb.iter().map(|s| s.to_string()).collect();
            a.extend(ids.iter().cloned());
            a
        };
        match self {
            Op::Start(v) => with(&["start"], v),
            Op::Stop(v) => with(&["stop"], v),
            Op::Restart(v) => with(&["restart"], v),
            Op::Pause(v) => with(&["pause"], v),
            Op::Unpause(v) => with(&["unpause"], v),
            Op::RemoveContainers(v) => with(&["rm", "-f"], v),
            Op::RemoveImage(i) => vec!["image".into(), "rm".into(), i.clone()],
            Op::RemoveVolume(v) => vec!["volume".into(), "rm".into(), v.clone()],
            Op::ComposeUp { project, files, .. } => {
                let mut a = vec!["compose".to_string(), "-p".into(), project.clone()];
                for f in files {
                    a.push("-f".into());
                    a.push(f.clone());
                }
                a.extend(["up".into(), "-d".into()]);
                a
            }
        }
    }

    /// Runs the operation.
    pub fn run(&self, rt: &Runtime) -> Result<(), String> {
        let args = self.args();
        let mut cmd = rt.command();
        cmd.args(&args);
        if let Op::ComposeUp { dir, .. } = self
            && Path::new(dir).is_dir()
        {
            cmd.current_dir(dir);
        }
        let out = cmd.output().map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(if err.is_empty() {
                format!("{} failed", self.label())
            } else {
                err
            })
        }
    }
}

fn short(id: &str) -> &str {
    let id = id.strip_prefix("sha256:").unwrap_or(id);
    if id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        &id[..12]
    } else {
        id
    }
}

/// "1.2 GB" (decimal, like `docker images`).
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000. && u + 1 < UNITS.len() {
        v /= 1000.;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mem {
        manual: Vec<(String, PathBuf)>,
        remembered: Vec<(String, PathBuf)>,
        unlinked: Vec<String>,
    }

    impl Mem {
        fn none() -> Self {
            Self {
                manual: vec![],
                remembered: vec![],
                unlinked: vec![],
            }
        }
    }

    impl Memory for Mem {
        fn manual(&self, name: &str) -> Option<&Path> {
            self.manual
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, p)| p.as_path())
        }
        fn remembered(&self, name: &str) -> Option<&Path> {
            self.remembered
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, p)| p.as_path())
        }
        fn unlinked(&self, name: &str) -> bool {
            self.unlinked.iter().any(|n| n == name)
        }
    }

    const INSPECT: &str = r#"[
      {"Id":"aaa111","Name":"/shop-db-1","Image":"sha256:img1",
       "State":{"Status":"running","ExitCode":0,"Health":{"Status":"healthy"}},
       "Config":{"Image":"postgres:16","Labels":{
          "com.docker.compose.project":"shop",
          "com.docker.compose.service":"db",
          "com.docker.compose.project.working_dir":"/Users/mee/src/shop",
          "com.docker.compose.project.config_files":"/Users/mee/src/shop/compose.yaml"}},
       "Mounts":[{"Type":"volume","Name":"shop_pg","Source":"/var/lib/docker/volumes/shop_pg/_data","Destination":"/var/lib/postgresql/data"}],
       "NetworkSettings":{"Ports":{"5432/tcp":[{"HostIp":"0.0.0.0","HostPort":"5432"},{"HostIp":"::","HostPort":"5432"}]}},
       "Created":"2026-12-18T10:00:00Z"},
      {"Id":"bbb222","Name":"/agent1-web","Image":"sha256:img2",
       "State":{"Status":"exited","ExitCode":137},
       "Config":{"Image":"node:22","Labels":null},
       "Mounts":[{"Type":"bind","Source":"/Users/mee/src/shop/.worktrees/agent-1/web","Destination":"/app"}],
       "NetworkSettings":{"Ports":{}}},
      {"Id":"ccc333","Name":"/redis","Image":"sha256:img3",
       "State":{"Status":"running"},"Config":{"Image":"redis"},"Mounts":[]}
    ]"#;

    fn roots() -> Vec<Root> {
        vec![
            Root::new("/Users/mee/src/shop".into()),
            Root::new("/Users/mee/src/shop/.worktrees/agent-1".into()),
            Root::new("/Users/mee/src/other".into()),
        ]
    }

    #[test]
    fn parses_inspect() {
        let c = parse_containers(INSPECT).unwrap();
        assert_eq!(c.len(), 3);
        assert_eq!(c[0].name, "shop-db-1");
        assert_eq!(c[0].state, State::Running);
        assert_eq!(c[0].health.as_deref(), Some("healthy"));
        assert_eq!(c[0].ports.len(), 1, "IPv4 and IPv6 bindings collapse");
        assert_eq!(c[0].ports[0].label(), "5432→5432/tcp");
        assert_eq!(c[0].volume_names().collect::<Vec<_>>(), vec!["shop_pg"]);
        assert_eq!(
            c[0].compose_files(),
            vec!["/Users/mee/src/shop/compose.yaml"]
        );
        assert_eq!(c[1].state, State::Exited);
        assert_eq!(c[1].exit_code, Some(137));
        assert!(c[1].labels.is_empty());
        assert_eq!(c[2].image, "redis");
    }

    #[test]
    fn attributes_by_compose_bind_and_memory() {
        let c = parse_containers(INSPECT).unwrap();
        let r = roots();
        let m = Mem::none();
        assert_eq!(attribute(&c[0], &r, &m), Some((0, Why::Compose)));
        // The deepest worktree wins over the main checkout.
        assert_eq!(
            attribute(&c[1], &r, &m),
            Some((1, Why::BindMount("./web".into())))
        );
        assert_eq!(attribute(&c[2], &r, &m), None);
        let m = Mem {
            manual: vec![("redis".into(), "/Users/mee/src/other".into())],
            remembered: vec![("shop-db-1".into(), "/Users/mee/src/other".into())],
            unlinked: vec!["agent1-web".into()],
        };
        assert_eq!(attribute(&c[2], &r, &m), Some((2, Why::Manual)));
        // Facts beat memory; an explicit unlink beats facts.
        assert_eq!(attribute(&c[0], &r, &m), Some((0, Why::Compose)));
        assert_eq!(attribute(&c[1], &r, &m), None);
        let m = Mem {
            manual: vec![],
            remembered: vec![("redis".into(), "/Users/mee/src/shop/".into())],
            unlinked: vec![],
        };
        assert_eq!(attribute(&c[2], &r, &m), Some((0, Why::Remembered)));
    }

    #[test]
    fn sibling_paths_do_not_match() {
        let r = vec![Root::new("/src/shop".into())];
        assert_eq!(root_of(&norm("/src/shop2/x"), &r), None);
        assert_eq!(root_of(&norm("/src/shop/x"), &r), Some(0));
        assert_eq!(root_of(&norm("/src/shop"), &r), Some(0));
    }

    #[test]
    fn normalises_vm_prefixes() {
        assert_eq!(norm("/host_mnt/Users/a/b/"), norm("/Users/a/b"));
        assert_eq!(norm("/private/var/folders/x"), norm("/var/folders/x"));
        assert_eq!(norm("/run/desktop/mnt/host/c/Users/a"), norm("c:/Users/a"));
        assert_eq!(norm(r"C:\Users\a\"), norm("C:/Users/a"));
    }

    #[test]
    fn images_and_volumes_follow_containers() {
        let c = parse_containers(INSPECT).unwrap();
        let snap = Snapshot {
            containers: c,
            images: parse_images(
                r#"[{"Id":"sha256:img1","RepoTags":["postgres:16"],"Size":400000000},
                    {"Id":"sha256:img9","RepoTags":["shop-api:latest"],"Size":10,
                     "Config":{"Labels":{"com.docker.compose.project":"shop"}}},
                    {"Id":"sha256:img3","RepoTags":["<none>:<none>"],"Size":1}]"#,
            )
            .unwrap(),
            volumes: parse_volumes(
                r#"[{"Name":"shop_pg","Driver":"local","Labels":{"com.docker.compose.project":"shop"}},
                    {"Name":"loose","Driver":"local","Labels":null}]"#,
            )
            .unwrap(),
        };
        let r = roots();
        let o = owners(&snap, &r, &Mem::none(), &|_| None, &|id| {
            (id == "loose").then(|| PathBuf::from("/Users/mee/src/other"))
        });
        assert_eq!(o.containers.len(), 2);
        assert_eq!(o.images.get("sha256:img1"), Some(&vec![0]));
        assert_eq!(
            o.images.get("sha256:img9"),
            Some(&vec![0]),
            "Compose-built image"
        );
        assert!(!o.images.contains_key("sha256:img3"));
        assert_eq!(o.volumes.get("shop_pg"), Some(&vec![0]));
        assert_eq!(o.volumes.get("loose"), Some(&vec![2]));
        assert_eq!(snap.images[2].display(), "<none> img3");
    }

    #[test]
    fn op_arguments() {
        assert_eq!(
            Op::Start(vec!["a".into(), "b".into()]).args(),
            vec!["start", "a", "b"]
        );
        assert_eq!(
            Op::RemoveContainers(vec!["a".into()]).args(),
            vec!["rm", "-f", "a"]
        );
        assert_eq!(
            Op::ComposeUp {
                project: "shop".into(),
                dir: "/x".into(),
                files: vec!["/x/compose.yaml".into()]
            }
            .args(),
            vec!["compose", "-p", "shop", "-f", "/x/compose.yaml", "up", "-d"]
        );
        assert_eq!(Op::Stop(vec!["db".into()]).label(), "Stop db");
        assert_eq!(
            Op::Stop(vec!["a".into(), "b".into()]).label(),
            "Stop 2 containers"
        );
    }

    #[test]
    fn context_names() {
        assert_eq!(context_name("orbstack"), "OrbStack");
        assert_eq!(context_name("desktop-linux"), "Docker Desktop");
        assert_eq!(context_name("colima-dev"), "Colima (dev)");
        assert_eq!(context_name("remote"), "Docker (remote)");
    }

    #[test]
    fn state_badges_have_words() {
        for s in [
            "running",
            "paused",
            "exited",
            "created",
            "dead",
            "restarting",
            "??",
        ] {
            let (glyph, word) = State::parse(s).badge();
            assert!(!glyph.is_empty() && !word.is_empty());
        }
        assert!(State::parse("running").is_up());
        assert!(!State::parse("exited").is_up());
    }
}
