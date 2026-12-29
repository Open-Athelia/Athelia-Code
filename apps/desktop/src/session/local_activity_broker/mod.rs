//! Native host-owned read-only local activity broker (H009).
//!
//! Default OFF. The user must explicitly share one currently selected session; the host then
//! starts a minimal loopback listener (`127.0.0.1:0`) and generates a random one-time link code.
//! Exchanging that code from the authenticated local web backend (exact loopback `Origin` and
//! `Host` headers, exact desktop instance/window/work project/session binding, owner user id in
//! the body) yields one random short-lived bearer token scoped to that session and origin. The
//! listener serves only the sanitized in-memory `athelia.work-activity.v1` projection already
//! produced by [`crate::session::work_activity::project`]; it never reads or forwards tool
//! arguments, commands, output, paths, file content, prompts, service passwords or other
//! sessions. Expiry, explicit disable, session switch/close and window close revoke and close the
//! listener. This module never logs request data or secrets.
//!
//! Explicit lifecycle: `Off` (no slot runtime) -> `Running` whose shared pure state is
//! `AwaitingLink -> Granted -> Closed`. Every transition is [`protocol::step`].

#![forbid(unsafe_code)]

mod listener;
mod protocol;

use std::sync::{Arc, Mutex, PoisonError};

use opencode_kernel::{Feature, KernelBuilder, Slot};

use crate::{App, Route};

use listener::ListenerHandle;
use protocol::{
    AwaitingLink, Binding, CloseReason, Effect, Event, EXCHANGE_PATH, LINK_TTL_MS, LinkView, State,
    is_path_free_token, is_session_id, random_id, random_token, unix_now_ms,
};

/// Sanitized website projection refresh cadence while a grant is active; never a timer that
/// closes previews or performs I/O. Explicit sharing only.
const PROJECTION_REFRESH_MS: i64 = 100;

struct Shared {
    state: Mutex<State>,
}

impl Shared {
    fn new(state: State) -> Arc<Self> {
        Arc::new(Self { state: Mutex::new(state) })
    }

    fn step(&self, event: Event) -> Effect {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut last = Effect::Idle;
        for effect in protocol::step(&mut state, event) {
            last = effect;
        }
        last
    }

    fn is_closed(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        matches!(&*state, State::Closed(_))
    }

    fn is_granted(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        matches!(&*state, State::Granted(_))
    }

    fn binding(&self) -> Option<Binding> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match &*state {
            State::AwaitingLink(awaiting) => Some(awaiting.binding.clone()),
            State::Granted(granted) => Some(granted.binding.clone()),
            State::Closed(_) => None,
        }
    }

    fn link_view(&self) -> Option<LinkView> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match &*state {
            State::AwaitingLink(awaiting) => Some(awaiting.link_view()),
            State::Granted(_) | State::Closed(_) => None,
        }
    }
}

struct Running {
    shared: Arc<Shared>,
    handle: ListenerHandle,
    next_refresh_ms: i64,
}

enum SlotState {
    Off,
    Running(Box<Running>),
}

#[derive(Default)]
struct Broker {
    state: SlotState,
}

impl Default for SlotState {
    fn default() -> Self {
        Self::Off
    }
}

static BROKER: Slot<Broker> = Slot::new();

/// Kernel feature registration: one slot, one cheap scheduler poll, and a window close hook.
pub(crate) struct LocalActivityBrokerFeature;

impl Feature<App> for LocalActivityBrokerFeature {
    fn id(&self) -> &'static str {
        "feature.session-local-activity-broker"
    }

    fn register(&self, builder: &mut KernelBuilder<App>) {
        builder.register_slot(&BROKER);
        builder
            .schedule(crate::tick::stage::REACT_SHELL, "local_activity_broker.poll", |s, _, _| poll(s))
            .after("restore.show_draft");
        builder.add_close("local_activity_broker.close", |s| {
            dispose_window(s);
        });
    }
}

/// Host UI projection of the explicit sharing phase for the displayed session. The one-time link
/// JSON is exposed only to the native UI while awaiting exchange; it is never serialized to the
/// listener, logs or a URL query.
pub(crate) enum ShareState {
    Off,
    OtherSession,
    AwaitingLink { link_json: String },
    Granted,
}

/// Explicitly enables local sharing for the currently displayed session. Returns false (and
/// leaves the broker Off) if any binding, random source, loopback listener or thread setup fails.
pub(crate) fn enable_for_session(app: &mut App, session: &str) -> bool {
    if !is_session_id(session) {
        return false;
    }
    let Route::Session { id, .. } = &*app.route else {
        return false;
    };
    if id != session {
        return false;
    }
    let Some(info) = app.session_untracked(session) else {
        return false;
    };
    let work_project_id = info.project.as_str().to_owned();
    let window_id = app.window.id.clone();
    if !is_path_free_token(&work_project_id) || !is_path_free_token(&window_id) {
        return false;
    }
    if !matches!(app.kernel.slots.try_untracked(&BROKER).map(|broker| &broker.state), Some(SlotState::Off)) {
        return false;
    }
    let Some(desktop_instance_id) = random_id("inst_") else {
        return false;
    };
    let Some(run_id) = random_id("run_") else {
        return false;
    };
    let Some(link_code) = random_token() else {
        return false;
    };
    let Ok((listener, port)) = ListenerHandle::bind() else {
        return false;
    };
    let binding = Binding {
        desktop_instance_id,
        window_id,
        work_project_id,
        session_id: session.to_owned(),
    };
    if !binding.validate() {
        return false;
    }
    let issued_at_ms = unix_now_ms();
    let awaiting = AwaitingLink {
        binding,
        run_id,
        endpoint: format!("http://127.0.0.1:{port}{EXCHANGE_PATH}"),
        link_code,
        issued_at_ms,
        expires_at_ms: issued_at_ms.saturating_add(LINK_TTL_MS),
    };
    let shared = Shared::new(State::AwaitingLink(Box::new(awaiting)));
    let Ok(handle) = ListenerHandle::spawn(listener, port, Arc::clone(&shared)) else {
        return false;
    };
    let Some(broker) = app.kernel.slots.try_get_mut(&BROKER) else {
        return false;
    };
    if !matches!(&broker.state, SlotState::Off) {
        return false;
    }
    broker.state = SlotState::Running(Box::new(Running { shared, handle, next_refresh_ms: 0 }));
    true
}

/// Explicit user disable: revokes the grant/token/link and stops the listener.
pub(crate) fn disable(app: &mut App) -> bool {
    let Some(broker) = app.kernel.slots.try_get_mut(&BROKER) else {
        return false;
    };
    let previous = std::mem::replace(&mut broker.state, SlotState::Off);
    let SlotState::Running(mut running) = previous else {
        return false;
    };
    running.shared.step(Event::Revoke { reason: CloseReason::Disabled });
    running.handle.stop();
    true
}

/// Revokes a running sharing grant for one exact reason and tears down the listener.
fn revoke_running(app: &mut App, reason: CloseReason) -> bool {
    let Some(broker) = app.kernel.slots.try_get_mut(&BROKER) else {
        return false;
    };
    let previous = std::mem::replace(&mut broker.state, SlotState::Off);
    let SlotState::Running(mut running) = previous else {
        return false;
    };
    running.shared.step(Event::Revoke { reason });
    running.handle.stop();
    true
}

/// Stops a running slot whose shared state is already terminal (`Closed`), e.g. after expiry.
fn stop_running(app: &mut App) -> bool {
    let Some(broker) = app.kernel.slots.try_get_mut(&BROKER) else {
        return false;
    };
    let previous = std::mem::replace(&mut broker.state, SlotState::Off);
    let SlotState::Running(mut running) = previous else {
        return false;
    };
    running.handle.stop();
    true
}

/// Session tab closed or session removed/archived/reverted: revoke immediately when bound.
pub(crate) fn on_session_closed(app: &mut App, session_id: &str) -> bool {
    let matches_bound = app
        .kernel
        .slots
        .try_untracked(&BROKER)
        .and_then(|broker| match &broker.state {
            SlotState::Off => None,
            SlotState::Running(running) => running.shared.binding(),
        })
        .is_some_and(|binding| binding.session_id == session_id);
    if matches_bound {
        revoke_running(app, CloseReason::SessionClosed)
    } else {
        false
    }
}

/// Window close: revoke and stop the listener; nothing lives across window teardown.
pub(crate) fn dispose_window(app: &mut App) -> bool {
    let running = matches!(
        app.kernel.slots.try_untracked(&BROKER).map(|broker| &broker.state),
        Some(SlotState::Running(_))
    );
    if running {
        revoke_running(app, CloseReason::WindowClosed)
    } else {
        false
    }
}

/// Native UI projection for the current session; only the displayed bound session shows a link
/// or active status. Never exposes a token; link JSON is copied only on explicit user press.
pub(crate) fn share_state(app: &App, session: &str) -> ShareState {
    let Some(broker) = app.kernel.slots.try_untracked(&BROKER) else {
        return ShareState::Off;
    };
    let SlotState::Running(running) = &broker.state else {
        return ShareState::Off;
    };
    let Some(binding) = running.shared.binding() else {
        return ShareState::Off;
    };
    if binding.session_id != session {
        return ShareState::OtherSession;
    }
    if let Some(link) = running.shared.link_view() {
        return match serde_json::to_string(&link) {
            Ok(link_json) => ShareState::AwaitingLink { link_json },
            Err(_) => ShareState::Off,
        };
    }
    if running.shared.is_granted() {
        ShareState::Granted
    } else {
        ShareState::Off
    }
}

fn current_binding_state(app: &App, binding: &Binding) -> Result<(), CloseReason> {
    let Route::Session { id, .. } = &*app.route else {
        return Err(CloseReason::SessionChanged);
    };
    if id != &binding.session_id {
        return Err(CloseReason::SessionChanged);
    }
    if app.window.id != binding.window_id {
        return Err(CloseReason::WindowClosed);
    }
    let Some(info) = app.session_untracked(&binding.session_id) else {
        return Err(CloseReason::SessionClosed);
    };
    if info.project.as_str() != binding.work_project_id {
        return Err(CloseReason::SessionChanged);
    }
    Ok(())
}

/// Cheap scheduler poll: O(1) while Off; while running, enforces expiry, revokes on session/
/// window/workspace change, and refreshes the sanitized in-memory projection at a bounded cadence.
fn poll(app: &mut App) -> bool {
    let now = unix_now_ms();
    let Some((shared, binding, next_refresh_ms)) =
        app.kernel.slots.try_untracked(&BROKER).and_then(|broker| match &broker.state {
            SlotState::Off => None,
            SlotState::Running(running) => running.shared.binding().map(|binding| {
                (Arc::clone(&running.shared), binding, running.next_refresh_ms)
            }),
        })
    else {
        return false;
    };
    match shared.step(Event::Maintain { now_ms: now }) {
        Effect::Revoked => {
            stop_running(app);
            return true;
        }
        _ => {}
    }
    if shared.is_closed() {
        stop_running(app);
        return true;
    }
    if let Err(reason) = current_binding_state(app, &binding) {
        shared.step(Event::Revoke { reason });
        stop_running(app);
        return true;
    }
    if !shared.is_granted() || now < next_refresh_ms {
        return false;
    }
    let first_refresh = next_refresh_ms == 0;
    let projection = crate::session::work_activity::project(app, &binding.session_id);
    let changed = match shared.step(Event::Refresh { projection, now_ms: now }) {
        Effect::Revoked => {
            stop_running(app);
            true
        }
        Effect::Refresh { changed } => changed,
        _ => false,
    };
    if let Some(broker) = app.kernel.slots.try_get_mut(&BROKER)
        && let SlotState::Running(running) = &mut broker.state
        && Arc::ptr_eq(&running.shared, &shared)
    {
        running.next_refresh_ms = now.saturating_add(PROJECTION_REFRESH_MS);
    }
    changed || first_refresh
}
