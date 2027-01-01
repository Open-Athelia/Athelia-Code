//! Built-in desktop control for the bundled reversible IEF context plugin.
//!
//! Persists the user's opt-in, publishes the host-owned consent snapshot consumed by the loader
//! and plugin, and applies changes through an explicit process-wide state machine. Enabling never
//! interrupts active turns: it waits for an idle managed sidecar, validates the signed-in account
//! scope and pristine bundled asset set, then restarts safely and verifies the exact plugin is
//! loaded. Disabling revokes consent immediately (the loaded plugin re-checks the snapshot on
//! every hook) and cleans up on the next idle boundary. Any enable failure reverts the persisted
//! setting to off and withdraws consent. No raw content, keys or telemetry leave this process.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use opencode_kernel::{Feature, KernelBuilder, Slot};
use opencode_ui::palette::{kit, Pal};
use opencode_ui::widgets;
use rune::{El, Tx, row};
use rune_kit::ButtonVariant;

use super::super::{ReloadOutcome, ief_plugin, reload};

use crate::App;

const GLOBAL: &str = "opencode.global.dat";
const SETTING_KEY: &str = "athelia.ief.reversible";
const SETTING_SCHEMA: &str = "athelia.ief.reversible.setting.v1";
const RETRY_ACTIVE: Duration = Duration::from_millis(1500);
const RETRY_SERVICE: Duration = Duration::from_millis(2500);
const RETRY_ACCOUNT: Duration = Duration::from_secs(10);
const RETRY_CLEANUP: Duration = Duration::from_millis(3000);
const RETRY_VERIFY: Duration = Duration::from_secs(8);
const TOGGLE_KEY: &str = "ief-reversible-toggle";
const SWITCH_KEY: &str = "ief-reversible-switch";
const STATUS_KEY: &str = "ief-reversible-status";
const DISABLE_KEY: &str = "ief-reversible-disable";

/// Per-window generation watch so a process-wide transition repaints every Settings window once.
static SEEN: Slot<u64> = Slot::new();
static WAKERS: Mutex<Vec<rune::Waker>> = Mutex::new(Vec::new());

fn wake_windows() {
    let wakers = WAKERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    for wake in wakers {
        wake();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnableWait {
    Startup,
    ActiveTurns,
    Service,
    Account,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnableMode {
    User,
    Startup,
    Verify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisableReason {
    Cleanup,
    ActiveTurns,
    CleanupFailed,
    AfterFailure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnableFailure {
    Account,
    Integrity,
    Service,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Checking,
    Off,
    WaitingEnable {
        reason: EnableWait,
        retry_at: Instant,
        mode: EnableMode,
    },
    Enabling {
        attempt: u64,
        mode: EnableMode,
    },
    On {
        verify_at: Instant,
    },
    Verifying {
        attempt: u64,
    },
    WaitingDisable {
        reason: DisableReason,
        retry_at: Instant,
        notice: Option<EnableFailure>,
    },
    Disabling {
        attempt: u64,
        notice: Option<EnableFailure>,
    },
    CancellingEnable {
        attempt: u64,
    },
    EnableFailed {
        reason: EnableFailure,
    },
}

struct Machine {
    initialized: bool,
    state: State,
    generation: u64,
    next_attempt: u64,
}

static MACHINE: Mutex<Machine> = Mutex::new(Machine {
    initialized: false,
    state: State::Checking,
    generation: 0,
    next_attempt: 1,
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnableResult {
    Applied,
    Busy,
    ServiceUnavailable,
    AccountRequired,
    IntegrityUnavailable,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisableResult {
    Applied,
    Busy,
    Failed,
}

#[derive(Clone, Copy)]
enum Run {
    Enable(u64),
    Disable(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatusKind {
    Checking,
    Off,
    PendingStartup,
    PendingActiveTurns,
    PendingService,
    PendingAccount,
    Applying,
    On,
    TurningOff,
    CleanupActiveTurns,
    CleanupRetrying,
    FailedAccount,
    FailedIntegrity,
    FailedService,
}

#[derive(Clone, Copy)]
struct StatusView {
    kind: StatusKind,
    desired_on: bool,
    can_toggle: bool,
    can_disable: bool,
}

fn lock_machine() -> std::sync::MutexGuard<'static, Machine> {
    MACHINE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn bump(machine: &mut Machine) {
    machine.generation = machine.generation.wrapping_add(1);
}

/// Persisted user choice. Missing, malformed or unknown schema is always off.
pub(crate) fn persisted_enabled() -> bool {
    let Some(value) = crate::storage::json(GLOBAL, SETTING_KEY) else {
        return false;
    };
    let Some(object) = value.as_object() else {
        return false;
    };
    object.len() == 2
        && object.get("schema").and_then(serde_json::Value::as_str) == Some(SETTING_SCHEMA)
        && object.get("enabled").and_then(serde_json::Value::as_bool) == Some(true)
}

fn persist(enabled: bool) {
    crate::storage::set_json(
        GLOBAL,
        SETTING_KEY,
        &serde_json::json!({ "schema": SETTING_SCHEMA, "enabled": enabled }),
    );
}

fn publish_consent(enabled: bool) -> Result<(), String> {
    super::super::ief_snapshot::publish_reversible_consent(enabled)
}

/// Immediate safety revocation. If the app-owned snapshot cannot be written, clearing the shared
/// account-scope snapshot still makes the loaded plugin fail closed on its next hook.
fn revoke_consent_now() {
    if publish_consent(false).is_err() {
        ief_plugin::clear_memory_scope_snapshot();
    }
}

fn initialize(machine: &mut Machine) {
    if machine.initialized {
        return;
    }
    machine.initialized = true;
    let desired = persisted_enabled();
    let consent = super::super::ief_snapshot::reversible_consent_enabled();
    if !desired || !super::super::provider_injection_supported() {
        if consent {
            revoke_consent_now();
        }
        machine.state = State::Off;
    } else {
        // A persisted on is re-verified at startup; an already-active exact plugin avoids a
        // restart, while a missing/inactive deployment is applied at the next safe boundary.
        machine.state = State::WaitingEnable {
            reason: EnableWait::Startup,
            retry_at: Instant::now(),
            mode: EnableMode::Startup,
        };
    }
    bump(machine);
}

fn desired_on(state: State) -> bool {
    matches!(
        state,
        State::WaitingEnable { .. }
            | State::Enabling { .. }
            | State::On { .. }
            | State::Verifying { .. }
    )
}

fn view_for(state: State) -> StatusView {
    let desired = desired_on(state);
    let (kind, can_toggle, can_disable) = match state {
        State::Checking => (StatusKind::Checking, false, false),
        State::Off => (StatusKind::Off, true, false),
        State::WaitingEnable { reason, .. } => (
            match reason {
                EnableWait::Startup => StatusKind::PendingStartup,
                EnableWait::ActiveTurns => StatusKind::PendingActiveTurns,
                EnableWait::Service => StatusKind::PendingService,
                EnableWait::Account => StatusKind::PendingAccount,
            },
            true,
            true,
        ),
        State::Enabling { .. } => (StatusKind::Applying, true, true),
        State::On { .. } | State::Verifying { .. } => (StatusKind::On, true, true),
        State::WaitingDisable { reason, .. } => (
            match reason {
                DisableReason::ActiveTurns => StatusKind::CleanupActiveTurns,
                DisableReason::Cleanup | DisableReason::CleanupFailed | DisableReason::AfterFailure => {
                    StatusKind::CleanupRetrying
                }
            },
            true,
            false,
        ),
        State::Disabling { .. } => (StatusKind::TurningOff, false, false),
        State::CancellingEnable { .. } => (StatusKind::TurningOff, false, false),
        State::EnableFailed { reason } => (
            match reason {
                EnableFailure::Account => StatusKind::FailedAccount,
                EnableFailure::Integrity => StatusKind::FailedIntegrity,
                EnableFailure::Service => StatusKind::FailedService,
            },
            true,
            false,
        ),
    };
    StatusView { kind, desired_on: desired, can_toggle, can_disable }
}

fn status_message(kind: StatusKind) -> &'static str {
    match kind {
        StatusKind::Checking => "Checking setup.",
        StatusKind::Off => "Off. No read results are reused or omitted.",
        StatusKind::PendingStartup => "Pending. Checking the local workspace before applying.",
        StatusKind::PendingActiveTurns => {
            "Pending. Applies after active turns finish; no active turn is interrupted."
        }
        StatusKind::PendingService => "Pending. Waiting for the local workspace service.",
        StatusKind::PendingAccount => "Pending. Sign in to Athelia to apply this setting.",
        StatusKind::Applying => {
            "Applying. Safely restarting the local workspace and verifying the bundled plugin."
        }
        StatusKind::On => {
            "On. Verified active for trusted workspaces with the signed-in Athelia account."
        }
        StatusKind::TurningOff => "Turning off. Reuse is disabled while cleanup finishes.",
        StatusKind::CleanupActiveTurns => {
            "Off. Safety disabled immediately; cleanup waits for active turns to finish."
        }
        StatusKind::CleanupRetrying => {
            "Off. Safety disabled immediately; background cleanup will retry."
        }
        StatusKind::FailedAccount => {
            "Could not enable. Sign in to Athelia first; the feature was reverted to off."
        }
        StatusKind::FailedIntegrity => {
            "Could not enable. The bundled plugin failed its integrity check; the feature was reverted to off."
        }
        StatusKind::FailedService => {
            "Could not enable. The local workspace could not apply it; the feature was reverted to off."
        }
    }
}

fn status_label(kind: StatusKind) -> &'static str {
    match kind {
        StatusKind::Checking => "Checking",
        StatusKind::Off | StatusKind::CleanupActiveTurns | StatusKind::CleanupRetrying => "Off",
        StatusKind::PendingStartup
        | StatusKind::PendingActiveTurns
        | StatusKind::PendingService
        | StatusKind::PendingAccount => "Pending",
        StatusKind::Applying | StatusKind::TurningOff => "Applying",
        StatusKind::On => "On",
        StatusKind::FailedAccount | StatusKind::FailedIntegrity | StatusKind::FailedService => {
            "Reverted"
        }
    }
}

/// Prevents a stale enable worker from publishing consent after a disable request.
pub(crate) fn allow_enable_attempt(attempt: u64) -> Result<(), String> {
    let mut machine = lock_machine();
    match machine.state {
        State::Enabling { attempt: current, .. } if current == attempt => {
            publish_consent(true).map_err(|_| "reversible_consent_publish_failed".to_owned())
        }
        _ => Err("reversible_cancelled".to_owned()),
    }
}

fn request_enable() -> bool {
    let mut machine = lock_machine();
    initialize(&mut machine);
    let next = match machine.state {
        State::Off | State::EnableFailed { .. } | State::WaitingDisable { .. } => {
            persist(true);
            State::WaitingEnable {
                reason: EnableWait::Startup,
                retry_at: Instant::now(),
                mode: EnableMode::User,
            }
        }
        State::Disabling { .. } | State::CancellingEnable { .. } | State::Checking => {
            return false;
        }
        State::WaitingEnable { .. }
        | State::Enabling { .. }
        | State::On { .. }
        | State::Verifying { .. } => return false,
    };
    machine.state = next;
    bump(&mut machine);
    true
}

fn request_disable() -> bool {
    let mut machine = lock_machine();
    initialize(&mut machine);
    let next = match machine.state {
        State::Off => return false,
        State::EnableFailed { .. } => State::Off,
        State::WaitingEnable { .. } => {
            revoke_consent_now();
            persist(false);
            State::Off
        }
        State::Enabling { attempt, .. } | State::Verifying { attempt } => {
            revoke_consent_now();
            persist(false);
            State::CancellingEnable { attempt }
        }
        State::On { .. } => {
            revoke_consent_now();
            persist(false);
            State::WaitingDisable {
                reason: DisableReason::Cleanup,
                retry_at: Instant::now(),
                notice: None,
            }
        }
        State::WaitingDisable { .. }
        | State::Disabling { .. }
        | State::CancellingEnable { .. }
        | State::Checking => return false,
    };
    machine.state = next;
    bump(&mut machine);
    true
}

fn toggle_from_settings(_s: &mut App, tx: &mut Tx) {
    let wants_on = {
        let mut machine = lock_machine();
        initialize(&mut machine);
        desired_on(machine.state)
    };
    let changed = if wants_on { request_disable() } else { request_enable() };
    if changed {
        wake_windows();
        tx.instant();
    }
}

fn disable_from_settings(_s: &mut App, tx: &mut Tx) {
    if request_disable() {
        wake_windows();
        tx.instant();
    }
}

fn enable_worker(attempt: u64) -> EnableResult {
    if !ief_plugin::reversible_account_available() {
        return EnableResult::AccountRequired;
    }
    if !ief_plugin::ensure_reversible_assets() {
        return EnableResult::IntegrityUnavailable;
    }
    if ief_plugin::reversible_plugin_active() && super::super::ief_snapshot::reversible_consent_enabled() {
        return EnableResult::Applied;
    }
    // `reload` requires the current attempt and publishes consent only after the final idle check.
    match reload::reload_for_reversible_enable(attempt) {
        Ok(ReloadOutcome::Applied) => {
            if wait_until(|| active_verified(), Duration::from_secs(12)) {
                EnableResult::Applied
            } else {
                EnableResult::Failed
            }
        }
        Ok(ReloadOutcome::Busy) => EnableResult::Busy,
        Err(code) if code == "reversible_cancelled" => EnableResult::Cancelled,
        Err(code) if code == "reversible_account_required" => EnableResult::AccountRequired,
        Err(code) if code == "reversible_integrity_unavailable" => EnableResult::IntegrityUnavailable,
        Err(code) if code == "managed_service_unavailable" || code == "local_service_unavailable" => {
            EnableResult::ServiceUnavailable
        }
        Err(_) => EnableResult::Failed,
    }
}

fn wait_until(mut ready: impl FnMut() -> bool, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        if ready() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn active_verified() -> bool {
    ief_plugin::reversible_plugin_active()
        && ief_plugin::reversible_account_available()
        && ief_plugin::ensure_reversible_assets()
}

fn disable_worker() -> DisableResult {
    if super::super::current().is_none() {
        ief_plugin::cleanup_reversible_deployment();
        return if ief_plugin::reversible_plugin_loaded() {
            DisableResult::Failed
        } else {
            DisableResult::Applied
        };
    }
    match reload::reload_provider() {
        Ok(ReloadOutcome::Busy) => DisableResult::Busy,
        Ok(ReloadOutcome::Applied) => {
            if wait_until(|| !ief_plugin::reversible_plugin_loaded(), Duration::from_secs(8)) {
                DisableResult::Applied
            } else {
                DisableResult::Failed
            }
        }
        Err(_) => DisableResult::Failed,
    }
}

fn retry_wait(reason: EnableWait, wait: Duration, mode: EnableMode) -> State {
    State::WaitingEnable {
        reason,
        retry_at: Instant::now() + wait,
        mode,
    }
}

fn finish_enable_outcome(mode: EnableMode, result: EnableResult) -> State {
    match result {
        EnableResult::Applied => State::On { verify_at: Instant::now() + RETRY_VERIFY },
        EnableResult::Busy => retry_wait(EnableWait::ActiveTurns, RETRY_ACTIVE, mode),
        EnableResult::ServiceUnavailable => retry_wait(EnableWait::Service, RETRY_SERVICE, mode),
        EnableResult::AccountRequired if mode == EnableMode::User => {
            revoke_consent_now();
            persist(false);
            State::EnableFailed { reason: EnableFailure::Account }
        }
        EnableResult::AccountRequired => {
            revoke_consent_now();
            retry_wait(EnableWait::Account, RETRY_ACCOUNT, mode)
        }
        EnableResult::IntegrityUnavailable => {
            revoke_consent_now();
            persist(false);
            State::EnableFailed { reason: EnableFailure::Integrity }
        }
        EnableResult::Failed if mode == EnableMode::User => {
            revoke_consent_now();
            persist(false);
            State::WaitingDisable {
                reason: DisableReason::AfterFailure,
                retry_at: Instant::now() + RETRY_ACTIVE,
                notice: Some(EnableFailure::Service),
            }
        }
        EnableResult::Failed => {
            revoke_consent_now();
            retry_wait(EnableWait::Service, RETRY_SERVICE, mode)
        }
        EnableResult::Cancelled => {
            revoke_consent_now();
            persist(false);
            State::Off
        }
    }
}

fn finish_enable(attempt: u64, result: EnableResult) {
    let mut machine = lock_machine();
    let state = machine.state;
    let next = match state {
        State::Enabling { attempt: current, mode } if current == attempt => {
            finish_enable_outcome(mode, result)
        }
        State::Verifying { attempt: current } if current == attempt => {
            finish_enable_outcome(EnableMode::Verify, result)
        }
        State::CancellingEnable { attempt: current } if current == attempt => {
            revoke_consent_now();
            persist(false);
            State::WaitingDisable {
                reason: DisableReason::AfterFailure,
                retry_at: Instant::now(),
                notice: None,
            }
        }
        state => state,
    };
    if next != state {
        machine.state = next;
        bump(&mut machine);
    }
}

fn finish_disable(attempt: u64, result: DisableResult) {
    let mut machine = lock_machine();
    let state = machine.state;
    let next = match (state, result) {
        (State::Disabling { attempt: current, notice }, result) if current == attempt => match result {
            DisableResult::Applied => match notice {
                Some(reason) => State::EnableFailed { reason },
                None => State::Off,
            },
            DisableResult::Busy => State::WaitingDisable {
                reason: DisableReason::ActiveTurns,
                retry_at: Instant::now() + RETRY_ACTIVE,
                notice,
            },
            DisableResult::Failed => State::WaitingDisable {
                reason: DisableReason::CleanupFailed,
                retry_at: Instant::now() + RETRY_CLEANUP,
                notice,
            },
        },
        (state, _) => state,
    };
    if next != state {
        machine.state = next;
        bump(&mut machine);
    }
}

fn spawn(run: Run) {
    let spawned = rune::task::spawn("athelia-ief-reversible", move || {
        match run {
            Run::Enable(attempt) => {
                let result = enable_worker(attempt);
                finish_enable(attempt, result);
            }
            Run::Disable(attempt) => {
                let result = disable_worker();
                finish_disable(attempt, result);
            }
        }
        wake_windows();
    });
    if spawned.is_err() {
        match run {
            Run::Enable(attempt) => finish_enable(attempt, EnableResult::Failed),
            Run::Disable(attempt) => finish_disable(attempt, DisableResult::Failed),
        }
        wake_windows();
    }
}

fn advance(machine: &mut Machine, verify_on: bool) -> Option<Run> {
    initialize(machine);
    let now = Instant::now();
    match machine.state {
        State::On { verify_at } if verify_on && now >= verify_at => {
            let attempt = machine.next_attempt;
            machine.next_attempt = machine.next_attempt.wrapping_add(1);
            machine.state = State::Verifying { attempt };
            bump(machine);
            Some(Run::Enable(attempt))
        }
        State::WaitingEnable { retry_at, mode, .. } if now >= retry_at => {
            let attempt = machine.next_attempt;
            machine.next_attempt = machine.next_attempt.wrapping_add(1);
            machine.state = State::Enabling { attempt, mode };
            bump(machine);
            Some(Run::Enable(attempt))
        }
        State::WaitingDisable { retry_at, notice, .. } if now >= retry_at => {
            let attempt = machine.next_attempt;
            machine.next_attempt = machine.next_attempt.wrapping_add(1);
            machine.state = State::Disabling { attempt, notice };
            bump(machine);
            Some(Run::Disable(attempt))
        }
        _ => None,
    }
}

fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let verify_on = s.settings_open();
    let (run, wait, generation) = {
        let mut machine = lock_machine();
        let run = advance(&mut machine, verify_on);
        let wait = match machine.state {
            State::WaitingEnable { retry_at, .. } | State::WaitingDisable { retry_at, .. } => {
                Some(retry_at.saturating_duration_since(Instant::now()))
            }
            State::On { verify_at } if verify_on => {
                Some(verify_at.saturating_duration_since(Instant::now()))
            }
            _ => None,
        };
        let generation = machine.generation;
        (run, wait, generation)
    };
    if let Some(run) = run {
        spawn(run);
    }
    if let Some(wait) = wait {
        if !wait.is_zero() {
            tx.wake_after(wait);
        }
    }
    let mut changed = false;
    if let Some(seen) = s.kernel.slots.try_get_mut(&SEEN) {
        if *seen != generation {
            *seen = generation;
            changed = true;
        }
    }
    changed
}

/// Built-in Settings section for the reversible context extension.
pub(crate) fn settings_section(_s: &App, p: &Pal) -> Option<El> {
    if !super::super::provider_injection_supported() {
        return None;
    }
    let view = {
        let mut machine = lock_machine();
        initialize(&mut machine);
        view_for(machine.state)
    };
    let mut toggle = crate::settings::switch(p, SWITCH_KEY, view.desired_on)
        .on_press(|s: &mut App, tx: &mut Tx| toggle_from_settings(s, tx));
    if !view.can_toggle {
        toggle = toggle.disabled(true).opacity(0.5);
    }
    let toggle_row = crate::settings::setting(
        p,
        TOGGLE_KEY,
        "Reuse identical read results",
        "Off by default. Reuses only identical, complete, fresh read observations from the current turn. Never edits chats or files. Applies only in trusted workspaces with the signed-in Athelia account.",
        toggle,
    );
    let chip_color = match view.kind {
        StatusKind::On => p.accent,
        StatusKind::FailedAccount | StatusKind::FailedIntegrity | StatusKind::FailedService => p.warning,
        _ => p.muted,
    };
    let chip = crate::view::athelia_design::tonal_chip(
        p,
        status_label(view.kind).to_owned(),
        chip_color,
    );
    let disable = widgets::button("Disable", ButtonVariant::Neutral)
        .disabled(!view.can_disable)
        .on_press(|s: &mut App, tx: &mut Tx| disable_from_settings(s, tx))
        .build(&kit(p))
        .key(DISABLE_KEY)
        .label("Disable context reuse and roll back");
    let control = row().gap(8.0).center_y().child(chip).child(disable);
    let status_row = crate::settings::setting(
        p,
        STATUS_KEY,
        "Status",
        status_message(view.kind),
        control,
    );
    let list = crate::settings::list(p, "ief-reversible-settings-list", vec![toggle_row, status_row]);
    Some(
        crate::settings::section(p, "Athelia context reuse", list)
            .key("athelia-ief-reversible-settings")
            .role("region")
            .label("Athelia context reuse"),
    )
}

pub(crate) struct IefReversibleFeature;

impl Feature<App> for IefReversibleFeature {
    fn id(&self) -> &'static str {
        "feature.athelia-ief-reversible"
    }

    fn register(&self, builder: &mut KernelBuilder<App>) {
        builder.register_slot(&SEEN);
        builder.add_setup("athelia.ief.reversible.waker", |_s, waker| {
            let mut wakers = WAKERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if wakers.len() >= 16 {
                wakers.remove(0);
            }
            wakers.push(waker);
        });
        builder.schedule(crate::tick::stage::REACT_STATUS, "athelia.ief.reversible.poll", |s, _, tx| {
            poll(s, tx)
        });
    }
}
