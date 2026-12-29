//! Runtime plugin path safety, canonicalization, link/hardlink checks and shared-root guards.
//!
//! Extracted from `workspace_validation.rs` without behavior changes; trust and install paths
//! remain identical.

use std::fs;
use std::path::{Path, PathBuf};

/// Shared runtime state directory (`ATHELIA_RUNTIME_DIR` or `~/.athelia/runtime`), matching
/// the runtime plugin's default so desktop and engine agree on trust, health and recovery files.
pub(super) fn runtime_dir() -> Option<PathBuf> {
    std::env::var_os("ATHELIA_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".athelia").join("runtime"))
        })
}

fn runtime_clean_path(p: &Path) -> PathBuf {
    let raw = p.to_string_lossy();
    let clean = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.into_owned()
    };
    PathBuf::from(if cfg!(windows) {
        clean.replace('/', "\\")
    } else {
        clean
    })
}
fn runtime_lexical_abs(p: &Path) -> PathBuf {
    let clean = runtime_clean_path(p);
    let abs = if clean.is_absolute() {
        clean
    } else {
        std::env::current_dir()
            .map(|c| c.join(&clean))
            .unwrap_or(clean)
    };
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(pre) => out.push(pre.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR.to_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}
#[cfg(windows)]
fn runtime_key_finish(mut key: String) -> String {
    key = key.replace('/', "\\").to_ascii_lowercase();
    while key.len() > 3 && key.ends_with('\\') {
        key.pop();
    }
    key
}
#[cfg(not(windows))]
fn runtime_key_finish(mut key: String) -> String {
    while key.len() > 1 && key.ends_with('/') {
        key.pop();
    }
    key
}
pub(super) fn runtime_path_key(p: &Path) -> String {
    runtime_key_finish(runtime_lexical_abs(p).to_string_lossy().into_owned())
}
fn runtime_path_keys(p: &Path) -> Vec<String> {
    let mut cur = runtime_lexical_abs(p);
    let mut keys = vec![runtime_path_key(&cur)];
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while let Some(name) = cur.file_name().map(|n| n.to_os_string()) {
        if let Ok(canon) = fs::canonicalize(&cur) {
            let mut resolved = runtime_clean_path(&canon);
            for part in tail.iter().rev() {
                resolved.push(part);
            }
            let key = runtime_path_key(&resolved);
            if !keys.contains(&key) {
                keys.push(key);
            }
            break;
        }
        tail.push(name);
        if !cur.pop() {
            break;
        }
    }
    keys
}
fn runtime_same_or_inside(candidate: &str, root: &str) -> bool {
    let sep = std::path::MAIN_SEPARATOR;
    candidate == root
        || (!root.is_empty()
            && (if root.ends_with(sep) {
                candidate.starts_with(root)
            } else {
                candidate.len() > root.len()
                    && candidate.starts_with(root)
                    && candidate.as_bytes().get(root.len()) == Some(&(sep as u8))
            }))
}
pub(super) fn runtime_overlaps(a: &Path, b: &Path) -> bool {
    let (ak, bk) = (runtime_path_keys(a), runtime_path_keys(b));
    ak.iter().any(|x| {
        bk.iter()
            .any(|y| runtime_same_or_inside(x, y) || runtime_same_or_inside(y, x))
    })
}
pub(super) fn runtime_metadata_is_link(md: &fs::Metadata) -> bool {
    if md.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (md.file_attributes() & 0x400) != 0 {
            return true;
        }
    }
    false
}
pub(super) fn runtime_is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|md| runtime_metadata_is_link(&md))
}
#[cfg(windows)]
pub(super) fn runtime_is_hardlinked(path: &Path, _md: &fs::Metadata) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    struct ByHandleFileInformation {
        attributes: u32,
        creation: FileTime,
        access: FileTime,
        write: FileTime,
        volume: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(
            file: *mut std::ffi::c_void,
            info: *mut ByHandleFileInformation,
        ) -> i32;
    }
    let open = fs::OpenOptions::new()
        .read(true)
        .custom_flags(0x0020_0000)
        .open(path);
    let Ok(file) = open else {
        return true;
    };
    let mut info = std::mem::MaybeUninit::<ByHandleFileInformation>::zeroed();
    // SAFETY: `file` owns a valid open handle and `info` is a writable, correctly sized
    // BY_HANDLE_FILE_INFORMATION buffer; the call only writes into `info`.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) };
    if ok == 0 {
        return true;
    }
    // SAFETY: a non-zero return means the OS initialized the whole structure.
    unsafe { info.assume_init() }.links > 1
}
#[cfg(unix)]
pub(super) fn runtime_is_hardlinked(_path: &Path, md: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    md.nlink() > 1
}
#[cfg(not(any(unix, windows)))]
pub(super) fn runtime_is_hardlinked(_path: &Path, _md: &fs::Metadata) -> bool {
    false
}
fn runtime_env(k: &str) -> Option<String> {
    std::env::var_os(k)
        .map(|v| v.to_string_lossy().trim().to_owned())
        .filter(|v| !v.is_empty())
}
fn runtime_shared_roots() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut roots = Vec::new();
    let mut exact = Vec::new();
    let mut homes: Vec<PathBuf> = Vec::new();
    if let Some(v) = runtime_env("OPENCODE_CONFIG_DIR") {
        roots.push(runtime_lexical_abs(Path::new(&v)));
    }
    if let Some(v) = runtime_env("XDG_CONFIG_HOME") {
        let x = runtime_lexical_abs(Path::new(&v));
        roots.push(x.clone());
        roots.push(x.join("opencode"));
    }
    for key in ["HOME", "USERPROFILE"] {
        if let Some(v) = runtime_env(key) {
            homes.push(runtime_lexical_abs(Path::new(&v)));
        }
    }
    if let (Some(drive), Some(path)) = (runtime_env("HOMEDRIVE"), runtime_env("HOMEPATH")) {
        homes.push(runtime_lexical_abs(Path::new(&format!("{drive}{path}"))));
    }
    if let Some(v) = runtime_env("APPDATA") {
        let a = runtime_lexical_abs(Path::new(&v));
        roots.push(a.clone());
        roots.push(a.join("opencode"));
    }
    if let Some(v) = runtime_env("LOCALAPPDATA") {
        let l = runtime_lexical_abs(Path::new(&v));
        roots.push(l.join("opencode"));
        exact.push(l);
    }
    for home in &homes {
        for rel in [
            ".config",
            ".config/opencode",
            ".opencode",
            "AppData/Roaming",
            "AppData/Roaming/opencode",
            "AppData/Local/opencode",
        ] {
            roots.push(home.join(rel));
        }
        exact.push(home.join("AppData/Local"));
    }
    (roots, exact)
}
fn runtime_has_shared_segment(p: &Path) -> bool {
    let key = runtime_path_key(p);
    let parts: Vec<String> = key
        .split(std::path::MAIN_SEPARATOR)
        .map(|s| s.to_ascii_lowercase())
        .collect();
    parts.iter().any(|part| part == ".opencode")
        || parts.iter().enumerate().any(|(i, part)| {
            (part == "opencode" && i > 0 && parts[i - 1] == ".config")
                || (part == "appdata" && i + 1 < parts.len() && parts[i + 1] == "roaming")
                || (part == "appdata"
                    && i + 2 < parts.len()
                    && parts[i + 1] == "local"
                    && parts[i + 2] == "opencode")
        })
}
pub(super) fn runtime_config_is_shared(candidate: &Path) -> bool {
    if runtime_has_shared_segment(candidate) {
        return true;
    }
    if let Ok(canon) = fs::canonicalize(candidate)
        && runtime_has_shared_segment(&canon)
    {
        return true;
    }
    let (roots, exact) = runtime_shared_roots();
    let ck = runtime_path_keys(candidate);
    let hit = |root: &Path, exact_only: bool| {
        let rk = runtime_path_keys(root);
        if exact_only {
            ck.iter().any(|c| rk.iter().any(|r| c == r))
        } else {
            ck.iter().any(|c| {
                rk.iter()
                    .any(|r| runtime_same_or_inside(c, r) || runtime_same_or_inside(r, c))
            })
        }
    };
    roots.iter().any(|r| hit(r, false)) || exact.iter().any(|r| hit(r, true))
}
