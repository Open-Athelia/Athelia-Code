//! Athelia workspace validation (ATH-ELIA-ARCH-01 / P0.1).
//!
//! Before the first prompt, the draft shows what the selected workspace actually is: canonical
//! root, Git repository/worktree/branch, uncommitted-change state (only inspected for a trusted
//! workspace), read/write capability, trust state, and toolchain/test-command candidates.
//! Validation never runs repository-defined scripts, hooks or setup commands: discovery is a
//! read-only file scan, and the hardened Git status probe disables fsmonitor/untracked cache
//! and hooks and is skipped entirely while the workspace is untrusted.
//!
//! Split into cohesive private modules: persisted trust state and actions live here; runtime
//! plugin path safety/install in `runtime_paths`/`runtime_plugin`; probing/cache in `report`;
//! card rendering in `view`.

use std::fs;

use serde_json::json;
use rune::Tx;

use crate::App;

mod report;
mod runtime_paths;
mod runtime_plugin;
mod view;

pub(crate) use view::{card, location_summary};

const GLOBAL: &str = "opencode.global.dat";
const TRUST_KEY: &str = "athelia.workspace.trust";

const RUNTIME_PLUGIN: &str =
    include_str!("../../../../../runtime/athelia/plugin/athelia-runtime.js");

/// Persisted workspace trust list plus a per-window refresh nonce for re-running validation.
#[derive(Clone, Debug)]
pub(crate) struct WorkspaceState {
    pub trusted: Vec<String>,
    pub refresh: u64,
    /// Last failure mirroring trust to the runtime dir (surfaced in the workspace card).
    pub trust_sync_error: Option<String>,
}

impl Default for WorkspaceState {
    fn default() -> Self {
        // Copy-only install is attempted lazily on the first workspace card render/refresh
        // only with the explicit isolated Athelia opt-in; shared/default OpenCode config dirs
        // are never written. The engine must be separately configured to load that isolated
        // dir; installation alone is never health/binding and status snapshots are not parsed.
        let mut trusted = Vec::new();
        if let Some(v) = crate::storage::json(GLOBAL, TRUST_KEY)
            && let Some(items) = v["trusted"].as_array()
        {
            for item in items.iter().filter_map(|x| x.as_str()) {
                if !item.is_empty() {
                    trusted.push(item.to_owned());
                }
            }
        }
        Self {
            trusted,
            refresh: 0,
            trust_sync_error: None,
        }
    }
}

impl WorkspaceState {
    fn is_trusted(&self, canonical: &str) -> bool {
        self.trusted
            .iter()
            .any(|root| opencode_kit::path::same(root, canonical))
    }

    fn persist(&self, s: &App) {
        if s.persists() {
            crate::storage::set_json(GLOBAL, TRUST_KEY, &json!({ "trusted": self.trusted }));
        }
    }

    /// Mirror the desktop trust list to the Athelia runtime's trust file so the engine-side
    /// runtime enforces the same trust decision. The runtime directory is `ATHELIA_RUNTIME_DIR`
    /// when set, otherwise `~/.athelia/runtime` (the runtime plugin's default). Also publishes the
    /// app-owned optional-IEF trust snapshot from the same native trust list.
    fn sync_runtime_trust(&self) -> Result<(), String> {
        let legacy = (|| {
            let dir = runtime_paths::runtime_dir().ok_or_else(|| "no runtime directory available".to_owned())?;
            fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
            let body = json!({ "trusted": self.trusted });
            let tmp = dir.join(format!("trust.json.{}.tmp", std::process::id()));
            fs::write(&tmp, body.to_string()).map_err(|e| format!("write {}: {e}", tmp.display()))?;
            let target = dir.join("trust.json");
            fs::rename(&tmp, &target).map_err(|e| format!("replace {}: {e}", target.display()))?;
            Ok(())
        })();
        #[cfg(not(target_arch = "wasm32"))]
        let optional = crate::workspace::servers::sidecar::ief_plugin::publish_trust_snapshot(&self.trusted);
        #[cfg(target_arch = "wasm32")]
        let optional: Result<(), String> = Ok(());
        legacy.and(optional)
    }
}

/// Startup sync for the app-owned optional-plugin trust snapshot from persisted native trust
/// (never env flags, client claims or workspace config).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sync_optional_trust_snapshot_from_storage() {
    let trusted = crate::storage::json(GLOBAL, TRUST_KEY)
        .and_then(|value| value.get("trusted").and_then(|v| v.as_array()).cloned())
        .map(|items| {
            items
                .into_iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .filter(|item| !item.is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if let Err(error) = crate::workspace::servers::sidecar::ief_plugin::publish_trust_snapshot(&trusted) {
        eprintln!("opencode-rune: optional IEF trust snapshot not published: {error}");
    }
}

/// Per-window workspace trust list and validation refresh nonce, isolated in a kernel state slot.
pub(crate) static WORKSPACE: opencode_kernel::Slot<WorkspaceState> = opencode_kernel::Slot::new();

/// Whether `dir` matches an entry in the window's explicit, persisted workspace trust list.
pub(crate) fn is_trusted_directory(s: &App, dir: &str) -> bool {
    !dir.is_empty()
        && s.kernel
            .slots
            .try_untracked(&WORKSPACE)
            .is_some_and(|state| state.is_trusted(dir))
}

fn trust_workspace(s: &mut App, canonical: String, tx: &mut Tx) {
    let mut state = s.kernel.slots.get(&WORKSPACE).clone();
    if !state.is_trusted(&canonical) {
        state.trusted.push(canonical);
    }
    state.persist(s);
    state.trust_sync_error = state.sync_runtime_trust().err();
    *s.kernel.slots.get_mut(&WORKSPACE) = state;
    tx.instant();
}

fn revoke_workspace(s: &mut App, canonical: &str, tx: &mut Tx) {
    let mut state = s.kernel.slots.get(&WORKSPACE).clone();
    state
        .trusted
        .retain(|root| !opencode_kit::path::same(root, canonical));
    state.persist(s);
    state.trust_sync_error = state.sync_runtime_trust().err();
    *s.kernel.slots.get_mut(&WORKSPACE) = state;
    tx.instant();
}

fn refresh_workspace(s: &mut App, tx: &mut Tx) {
    let mut state = s.kernel.slots.get(&WORKSPACE).clone();
    state.refresh = state.refresh.wrapping_add(1);
    // Keep runtime trust synchronized; plugin installation is a one-time copy only on the
    // explicit isolated opt-in path (no engine/sidecar binding). Refresh itself never
    // reinstalls; the next card status call performs only read-only revalidation.
    state.trust_sync_error = state.sync_runtime_trust().err();
    *s.kernel.slots.get_mut(&WORKSPACE) = state;
    tx.instant();
}
