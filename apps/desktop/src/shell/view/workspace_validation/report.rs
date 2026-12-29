//! Workspace report probing and cache: read-only Git discovery/status, capability probe,
//! language and test-command discovery. Extracted from `workspace_validation.rs` without
//! behavior changes.

use std::cell::RefCell;
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::App;
use super::WorkspaceState;

const PROBE_PREFIX: &str = ".athelia-ws-probe-";
const GIT_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WsStatus {
    Ready,
    NonGit,
    Missing,
    NotDirectory,
    Unreadable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GitChange {
    Clean,
    Dirty { changed: u32, untracked: u32 },
    Skipped,
    Timeout,
    Unavailable,
}

#[derive(Clone, Debug)]
pub(super) struct GitInfo {
    pub(super) root: String,
    pub(super) branch: Option<String>,
    pub(super) detached: Option<String>,
    pub(super) worktree_main: Option<String>,
    pub(super) changes: GitChange,
}

#[derive(Clone, Debug)]
pub(super) struct WorkspaceReport {
    pub(super) requested: String,
    pub(super) canonical: Option<String>,
    pub(super) status: WsStatus,
    #[allow(dead_code)]
    pub(super) error: Option<String>,
    pub(super) read_only: bool,
    pub(super) access_known: bool,
    pub(super) trusted: bool,
    pub(super) git: Option<GitInfo>,
    pub(super) languages: Vec<String>,
    pub(super) tests: Vec<String>,
}

fn clean_canonical(path: &Path) -> String {
    let raw = path.to_string_lossy().into_owned();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw
    }
}

fn resolve_from(base: &Path, value: &str) -> Option<PathBuf> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let p = Path::new(value);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    };
    Some(fs::canonicalize(&joined).unwrap_or(joined))
}

fn read_head(git_dir: &Path) -> (Option<String>, Option<String>) {
    let Ok(raw) = fs::read_to_string(git_dir.join("HEAD")) else {
        return (None, None);
    };
    let head = raw.trim();
    if let Some(name) = head.strip_prefix("ref: refs/heads/") {
        (Some(name.to_owned()), None)
    } else if let Some(name) = head.strip_prefix("ref: ") {
        (Some(name.to_owned()), None)
    } else if !head.is_empty() {
        (None, Some(head.chars().take(12).collect()))
    } else {
        (None, None)
    }
}

/// Pure filesystem Git discovery: repository root, linked-worktree main root, and HEAD branch.
fn detect_git(start: &Path) -> Option<GitInfo> {
    for ancestor in start.ancestors() {
        let dot_git = ancestor.join(".git");
        let Ok(meta) = fs::symlink_metadata(&dot_git) else {
            continue;
        };
        if meta.is_dir() {
            let git_dir = fs::canonicalize(&dot_git).unwrap_or(dot_git);
            let (branch, detached) = read_head(&git_dir);
            return Some(GitInfo {
                root: clean_canonical(ancestor),
                branch,
                detached,
                worktree_main: None,
                changes: GitChange::Skipped,
            });
        }
        if meta.is_file() {
            let raw = fs::read_to_string(&dot_git).ok()?;
            let gitdir = raw.lines().find_map(|line| {
                line.strip_prefix("gitdir:")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })?;
            let git_dir = resolve_from(ancestor, gitdir)?;
            let (branch, detached) = read_head(&git_dir);
            let worktree_main = fs::read_to_string(git_dir.join("commondir"))
                .ok()
                .and_then(|line| resolve_from(&git_dir, line.trim()))
                .and_then(|common| {
                    let parent = if common
                        .file_name()
                        .is_some_and(|n| n.to_string_lossy() == ".git")
                    {
                        common.parent().map(Path::to_path_buf)
                    } else {
                        None
                    };
                    parent.map(|p| clean_canonical(&p))
                });
            return Some(GitInfo {
                root: clean_canonical(ancestor),
                branch,
                detached,
                worktree_main,
                changes: GitChange::Skipped,
            });
        }
    }
    None
}

/// Hardened read-only `git status --porcelain=v2 --branch`: repo hooks, fsmonitor and untracked
/// cache are disabled via command-line config (which outranks every config file), optional locks
/// are off, and the process is bounded by a timeout. User/system config is kept so line-ending
/// and ignore semantics match the user's normal Git; status never runs filters or external diff
/// drivers, so no repository-configured program is invoked.
fn git_changes(root: &str) -> GitChange {
    let mut cmd = Command::new("git");
    cmd.current_dir(root)
        .args([
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.hooksPath=",
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=normal",
        ])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        // A GUI process spawning a console-subsystem tool without CREATE_NO_WINDOW makes
        // Windows allocate a console (conhost) first, which can add seconds of latency and
        // blew the timeout in offline validation. CREATE_NO_WINDOW starts git directly.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(_) => return GitChange::Unavailable,
    };
    let Some(mut pipe) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return GitChange::Unavailable;
    };
    // Drain stdout concurrently so a large status listing can never fill the pipe and
    // deadlock the child while we wait for exit, and so a timeout can still kill the child.
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if buf.len() < 256 * 1024 {
                        let take = n.min(256 * 1024 - buf.len());
                        buf.extend_from_slice(&chunk[..take]);
                    }
                }
            }
        }
        buf
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() > GIT_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    return GitChange::Timeout;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return GitChange::Unavailable;
            }
        }
    };
    if !status.success() {
        return GitChange::Unavailable;
    }
    let stdout = reader.join().unwrap_or_default();
    let text = String::from_utf8_lossy(&stdout);
    let mut changed: u32 = 0;
    let mut untracked: u32 = 0;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("? ") {
            if !path.is_empty() {
                untracked = untracked.saturating_add(1);
            }
        } else if line.starts_with("1 ") || line.starts_with("2 ") || line.starts_with("u ") {
            changed = changed.saturating_add(1);
        }
    }
    if changed == 0 && untracked == 0 {
        GitChange::Clean
    } else {
        GitChange::Dirty { changed, untracked }
    }
}

/// Capability probe: create and immediately remove a uniquely named temp file in the workspace.
fn probe_writable(root: &str) -> bool {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = format!("{PROBE_PREFIX}{}-{nanos}.tmp", std::process::id());
    let path = Path::new(root).join(name);
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&path);
            true
        }
        Err(_) => false,
    }
}

/// Read-only filename/manifest discovery for languages and test-command candidates. Nothing
/// here executes a repository script, binary or package-manager command.
fn discover(root: &str) -> (Vec<String>, Vec<String>) {
    let dir = Path::new(root);
    let has = |name: &str| dir.join(name).exists();
    let mut languages: Vec<String> = Vec::new();
    let mut tests: Vec<String> = Vec::new();
    let py = has("pyproject.toml")
        || has("requirements.txt")
        || has("setup.py")
        || has("setup.cfg")
        || has("pytest.ini")
        || has("tox.ini")
        || dir.join("tests").is_dir();
    if py {
        languages.push("Python".to_owned());
        if has("pytest.ini") || has("tox.ini") || has("pyproject.toml") {
            tests.push("python -m pytest".to_owned());
        } else if dir.join("tests").is_dir() {
            tests.push("python -m unittest discover -s tests".to_owned());
        }
    }
    if has("package.json") {
        languages.push(if has("tsconfig.json") {
            "TypeScript".to_owned()
        } else {
            "JavaScript".to_owned()
        });
        if let Ok(raw) = fs::read_to_string(dir.join("package.json"))
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw)
            && v["scripts"]["test"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
        {
            tests.push("npm test".to_owned());
        }
    }
    if has("Cargo.toml") {
        languages.push("Rust".to_owned());
        tests.push("cargo test".to_owned());
    }
    if has("go.mod") {
        languages.push("Go".to_owned());
        tests.push("go test ./...".to_owned());
    }
    if has("Gemfile") {
        languages.push("Ruby".to_owned());
        if has(".rspec") || dir.join("spec").is_dir() {
            tests.push("bundle exec rspec".to_owned());
        }
    }
    if has("pom.xml") || has("build.gradle") || has("build.gradle.kts") {
        languages.push("Java/Kotlin".to_owned());
    }
    if languages.is_empty() {
        languages.push("Unknown".to_owned());
    }
    (languages, tests)
}

fn build_report(requested: &str, state: &WorkspaceState) -> WorkspaceReport {
    let mut report = WorkspaceReport {
        requested: requested.to_owned(),
        canonical: None,
        status: WsStatus::Unreadable,
        error: None,
        read_only: false,
        access_known: false,
        trusted: false,
        git: None,
        languages: Vec::new(),
        tests: Vec::new(),
    };
    let path = Path::new(requested);
    if requested.trim().is_empty() {
        report.status = WsStatus::Missing;
        report.error = Some("No workspace folder selected".to_owned());
        return report;
    }
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            report.status = WsStatus::Missing;
            report.error = Some(e.to_string());
            return report;
        }
        Err(e) => {
            report.status = WsStatus::Unreadable;
            report.error = Some(e.to_string());
            return report;
        }
    };
    if !meta.is_dir() {
        report.status = WsStatus::NotDirectory;
        report.error = Some("Selected path is not a directory".to_owned());
        return report;
    }
    let canonical = match fs::canonicalize(path) {
        Ok(p) => clean_canonical(&p),
        Err(e) => {
            report.status = WsStatus::Unreadable;
            report.error = Some(e.to_string());
            return report;
        }
    };
    if fs::read_dir(&canonical).is_err() {
        report.status = WsStatus::Unreadable;
        report.canonical = Some(canonical);
        report.error = Some("Workspace folder cannot be read".to_owned());
        return report;
    }
    let trusted = state.is_trusted(&canonical);
    // Never create probe files in an untrusted workspace: write capability is only probed once
    // the user trusts the workspace. Untrusted workspaces report access as unchecked.
    let access_known = trusted;
    let read_only = if trusted {
        !probe_writable(&canonical)
    } else {
        false
    };
    let (languages, tests) = discover(&canonical);
    let git = detect_git(Path::new(&canonical)).map(|mut info| {
        info.changes = if trusted {
            git_changes(&info.root)
        } else {
            GitChange::Skipped
        };
        info
    });
    report.status = if git.is_some() {
        WsStatus::Ready
    } else {
        WsStatus::NonGit
    };
    report.canonical = Some(canonical);
    report.trusted = trusted;
    report.read_only = read_only;
    report.access_known = access_known;
    report.git = git;
    report.languages = languages;
    report.tests = tests;
    report
}

struct CacheEntry {
    key: String,
    report: WorkspaceReport,
}

thread_local! {
    static CACHE: RefCell<Option<CacheEntry>> = const { RefCell::new(None) };
}

pub(super) fn workspace_report(s: &App, dir: &str) -> WorkspaceReport {
    let state = s.kernel.slots.get(&super::WORKSPACE).clone();
    let key = format!(
        "{dir}\u{1f}{}\u{1f}{}",
        state.refresh,
        state.trusted.join("\u{1e}")
    );
    CACHE.with(|cell| {
        {
            let cached = cell.borrow();
            if let Some(entry) = cached.as_ref()
                && entry.key == key
            {
                return entry.report.clone();
            }
        }
        let computed = build_report(dir, &state);
        *cell.borrow_mut() = Some(CacheEntry {
            key,
            report: computed.clone(),
        });
        computed
    })
}
