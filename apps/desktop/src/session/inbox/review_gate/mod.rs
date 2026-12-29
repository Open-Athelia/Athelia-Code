//! Native pre-outbox review hold for trusted host review proposals.
//!
//! Source of truth: `HARNESS-TO-TECH.md` H004/H005 and `FORK-UI-DEVELOPMENT-NOTES.md`.
//! Desktop owns only the native review hold and user authorization; technology owns governed
//! transport, admission, reservation and durable accounting. A proposal is accepted only from
//! the local live sidecar's `rpc.athelia.ief.review-proposal` event after the host-owned IEF
//! plugin provenance check (`session::ief`) proves the embedded host plugin is loaded. The
//! current embedded plugin does not emit that event, so no proposal exists at runtime today and
//! ordinary OpenCode sending is unchanged.
//!
//! Explicit state machine (`step` is the one pure transition function):
//! `Inactive -> Proposed -> AwaitingDecision -> Released | Invalidated -> Disposed`.
//! A held request keeps the composer draft untouched. Invalidation (revise, cancel, route/context
//! change, stream reset, deny or release rejection) ends the hold without sending and returns to
//! ordinary behavior on the next explicit send; the draft is never dropped (route switches use the
//! normal draft parking path). Approval releases the exact held prompt once through the original
//! send entry; a second approve has no effect because the state already left
//! `AwaitingDecision`. A genuine held request shows one ordinary consent dialog in the app's
//! standard modal style; no review UI, notice or prompt change appears while `Inactive`.

mod digest;
mod event;
mod proposal;
mod record;
mod scope;
mod view;

use opencode_kernel::{Feature, KernelBuilder, Slot};
use opencode_kit::client::Prompt;
use opencode_kit::servers::ServerKey;
use rune::Tx;
use rune::machine::Effects;
use serde_json::Value;

use crate::session::events::StreamEvent;
use crate::session::inbox::send::SubmitMode;
use crate::{App, Route, Source};

use event::{InvalidReason, Notice};
pub(crate) use event::{Effect, Event};
pub(crate) use proposal::Proposal;
pub(crate) use record::{AuthorizationRecord, PendingReview};
use scope::{
    anchor_current, current_scope, local_connection, pending_comment_digest, proposal_matches_current,
    proposal_matches_route, release_ready,
};

const PROPOSAL_EVENT: &str = "rpc.athelia.ief.review-proposal";
const WITHDRAW_EVENT: &str = "rpc.athelia.ief.review-withdraw";
const REVIEW_OVERLAY_ID: &str = "overlay.review_gate";

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Entry {
    Prompt { mode: SubmitMode, launch_from: Option<String>, clear_draft: bool },
    Comment { key: u64, alternate: bool, launch_from: Option<String> },
}

/// Where a held submission keeps the exact values that bind it to the displayed session and
/// workspace. The local submission id is an opaque desktop id, never a server/durable sequence.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) route: Route,
    pub(crate) session_id: String,
    pub(crate) directory: String,
    pub(crate) project_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Anchor {
    Composer,
    Comment { key: u64 },
}

#[derive(Clone, Debug)]
pub(crate) struct Hold {
    pub(crate) submission_id: String,
    pub(crate) proposal_digest: String,
    pub(crate) draft_digest: String,
    pub(crate) prompt_digest: String,
    pub(crate) proposal: Proposal,
    pub(crate) prompt: Prompt,
    pub(crate) scope: Scope,
    anchor: Anchor,
    pub(crate) entry: Entry,
}

#[derive(Clone, Debug)]
pub(crate) struct ReleasePlan {
    pub(crate) hold: Hold,
}

#[derive(Clone, Debug)]
pub(crate) struct BoundProposal {
    proposal: Proposal,
    digest: String,
    server: ServerKey,
    workspace: Option<(String, String)>,
}

#[allow(dead_code)]
#[derive(Default)]
pub(crate) enum State {
    #[default]
    Inactive,
    Proposed { bound: Box<BoundProposal> },
    AwaitingDecision { hold: Box<Hold> },
    Released { record: Box<AuthorizationRecord>, scope: Scope },
    Invalidated { scope: Scope, proposal_digest: String, submission_id: Option<String>, reason: InvalidReason },
    Disposed,
}

struct PendingProposal {
    connection: String,
    data: Value,
}

#[derive(Default)]
struct Gate {
    state: State,
    next_submission: u64,
    pending: Option<PendingProposal>,
}

static REVIEW_GATE: Slot<Gate> = Slot::new();

pub(crate) struct ReviewGateFeature;

impl Feature<App> for ReviewGateFeature {
    fn id(&self) -> &'static str {
        "feature.session-inbox-review-gate"
    }

    fn register(&self, builder: &mut KernelBuilder<App>) {
        use crate::tick::stage;
        builder.register_slot(&REVIEW_GATE);
        builder.register_overlay(
            opencode_kernel::OverlayRegistration::<App>::new(REVIEW_OVERLAY_ID)
                .with_render(crate::overlays::layer::ACTION_DIALOG, view::review_dialog)
                .with_dismiss(|s, tx| {
                    let _ = dismiss(s, tx);
                }),
        );
        builder.schedule(stage::REACT_SHELL, "review_gate.poll", |s, _, _| poll(s)).after("restore.show_draft");
    }
}

/// The one pure transition function. Effects are returned for the caller to perform.
pub(crate) fn step(state: &mut State, event: Event) -> Effects<Effect> {
    match event {
        Event::Offer { bound } => {
            let previous = std::mem::replace(state, State::Proposed { bound });
            if matches!(previous, State::AwaitingDecision { .. }) {
                Effects::one(Effect::Notice(Notice::Invalidated))
            } else {
                Effects::none()
            }
        }
        Event::Hold { hold } => {
            let matches = match &*state {
                State::Proposed { bound } => {
                    bound.digest == hold.proposal_digest && bound.proposal.session_id == hold.scope.session_id
                }
                _ => false,
            };
            if !matches {
                return Effects::none();
            }
            *state = State::AwaitingDecision { hold };
            Effects::one(Effect::Held)
        }
        Event::Approve { submission_id } => {
            let previous = std::mem::replace(state, State::Inactive);
            let hold = match previous {
                State::AwaitingDecision { hold } => hold,
                other => {
                    *state = other;
                    return Effects::none();
                }
            };
            if hold.submission_id != submission_id {
                *state = State::AwaitingDecision { hold };
                return Effects::none();
            }
            let hold = *hold;
            let record = AuthorizationRecord::new(&hold, "approve");
            let scope = hold.scope.clone();
            let plan = ReleasePlan { hold };
            *state = State::Released { record: Box::new(record.clone()), scope };
            Effects::two(Effect::Decision(Box::new(record)), Effect::Release(Box::new(plan)))
        }
        Event::Deny { submission_id } => {
            let previous = std::mem::replace(state, State::Inactive);
            let hold = match previous {
                State::AwaitingDecision { hold } => hold,
                other => {
                    *state = other;
                    return Effects::none();
                }
            };
            if hold.submission_id != submission_id {
                *state = State::AwaitingDecision { hold };
                return Effects::none();
            }
            let hold = *hold;
            let record = AuthorizationRecord::new(&hold, "deny");
            *state = State::Invalidated {
                scope: hold.scope,
                proposal_digest: hold.proposal_digest,
                submission_id: Some(hold.submission_id),
                reason: InvalidReason::Denied,
            };
            Effects::one(Effect::Decision(Box::new(record)))
        }
        Event::Revised => invalidate_awaiting(state, InvalidReason::Revised),
        Event::Cancel => invalidate_awaiting(state, InvalidReason::Cancelled),
        Event::ContextChanged => match &*state {
            State::Proposed { .. } => {
                *state = State::Inactive;
                Effects::none()
            }
            State::AwaitingDecision { .. } => invalidate_awaiting(state, InvalidReason::ContextChanged),
            _ => Effects::none(),
        },
        Event::StreamReset => match &*state {
            State::Proposed { .. } => {
                *state = State::Inactive;
                Effects::none()
            }
            State::AwaitingDecision { .. } => invalidate_awaiting(state, InvalidReason::StreamReset),
            _ => Effects::none(),
        },
        Event::Withdraw { session_id } => {
            let affected = match &*state {
                State::Proposed { bound } => bound.proposal.session_id == session_id,
                State::AwaitingDecision { hold } => hold.scope.session_id == session_id,
                State::Invalidated { scope, .. } | State::Released { scope, .. } => scope.session_id == session_id,
                State::Inactive | State::Disposed => false,
            };
            if !affected {
                return Effects::none();
            }
            let was_awaiting = matches!(&*state, State::AwaitingDecision { .. });
            *state = State::Inactive;
            if was_awaiting {
                Effects::one(Effect::Notice(Notice::Invalidated))
            } else {
                Effects::none()
            }
        }
        Event::SessionRemoved { session_id } => {
            let affected = match &*state {
                State::Proposed { bound } => bound.proposal.session_id == session_id,
                State::AwaitingDecision { hold } => hold.scope.session_id == session_id,
                State::Invalidated { scope, .. } | State::Released { scope, .. } => scope.session_id == session_id,
                State::Inactive | State::Disposed => false,
            };
            if !affected {
                return Effects::none();
            }
            let was_awaiting = matches!(&*state, State::AwaitingDecision { .. });
            *state = State::Disposed;
            if was_awaiting {
                Effects::one(Effect::Notice(Notice::Invalidated))
            } else {
                Effects::none()
            }
        }
        Event::Dispose => {
            let was_awaiting = matches!(&*state, State::AwaitingDecision { .. });
            *state = State::Disposed;
            if was_awaiting {
                Effects::one(Effect::Notice(Notice::Invalidated))
            } else {
                Effects::none()
            }
        }
        Event::ReleaseRejected { submission_id } => {
            let previous = std::mem::replace(state, State::Inactive);
            let (record, scope) = match previous {
                State::Released { record, scope } => (record, scope),
                other => {
                    *state = other;
                    return Effects::none();
                }
            };
            if record.submission_id != submission_id {
                *state = State::Released { record, scope };
                return Effects::none();
            }
            let proposal_digest = record.proposal_digest.clone();
            let submission_id = record.submission_id.clone();
            *state = State::Invalidated {
                scope,
                proposal_digest,
                submission_id: Some(submission_id),
                reason: InvalidReason::ReleaseRejected,
            };
            Effects::one(Effect::Notice(Notice::Invalidated))
        }
        Event::Resume => {
            if matches!(&*state, State::Invalidated { .. }) {
                *state = State::Inactive;
            }
            Effects::none()
        }
    }
}

fn invalidate_awaiting(state: &mut State, reason: InvalidReason) -> Effects<Effect> {
    let previous = std::mem::replace(state, State::Inactive);
    let hold = match previous {
        State::AwaitingDecision { hold } => *hold,
        other => {
            *state = other;
            return Effects::none();
        }
    };
    *state = State::Invalidated {
        scope: hold.scope,
        proposal_digest: hold.proposal_digest,
        submission_id: Some(hold.submission_id),
        reason,
    };
    Effects::one(Effect::Notice(Notice::Invalidated))
}

fn take_effects(app: &mut App, event: Event) -> Effects<Effect> {
    let was_awaiting = app
        .kernel
        .slots
        .try_untracked(&REVIEW_GATE)
        .is_some_and(|gate| matches!(gate.state, State::AwaitingDecision { .. }));
    let effects = {
        let Some(gate) = app.kernel.slots.try_get_mut(&REVIEW_GATE) else {
            return Effects::none();
        };
        step(&mut gate.state, event)
    };
    let now_awaiting = app
        .kernel
        .slots
        .try_untracked(&REVIEW_GATE)
        .is_some_and(|gate| matches!(gate.state, State::AwaitingDecision { .. }));
    if was_awaiting && !now_awaiting {
        opencode_kernel::AppOverlays::on_overlay_closed(app, REVIEW_OVERLAY_ID);
    } else if !was_awaiting && now_awaiting {
        opencode_kernel::AppOverlays::on_overlay_opened(app, REVIEW_OVERLAY_ID, Some("prompt".to_owned()));
    }
    effects
}

fn apply_simple_effects(app: &mut App, effects: Effects<Effect>) -> bool {
    let mut any = false;
    for effect in effects {
        any = true;
        match effect {
            Effect::Notice(kind) => show_notice(app, kind),
            Effect::Held | Effect::Decision(_) | Effect::Release(_) => {}
        }
    }
    any
}

fn run_event(app: &mut App, event: Event) -> bool {
    let effects = take_effects(app, event);
    apply_simple_effects(app, effects)
}

/// One natural notice when a genuine held request stops applying; never shown while `Inactive`.
fn show_notice(app: &mut App, _notice: Notice) {
    crate::status_toast::say(
        app,
        opencode_i18n::t!("rune.review.invalidated.title"),
        opencode_i18n::t!("rune.review.invalidated.description"),
    );
}

/// Called at the top of `send_prompt_inner` (after shell mode) before any composer consumption.
/// Returns true only while the same genuine held request still awaits the user's decision, or
/// after invalidating it on changed input (the changed input is not sent in this call; the
/// ordinary next explicit send resumes normally). No proposal means no work and no notice.
pub(crate) fn precheck(app: &mut App, entry: &Entry) -> bool {
    {
        let Some(gate) = app.kernel.slots.try_get(&REVIEW_GATE) else {
            return false;
        };
        if !matches!(gate.state, State::AwaitingDecision { .. } | State::Invalidated { .. }) {
            return false;
        }
    }
    let current = current_scope(app);
    enum Action {
        Pass,
        Awaiting,
        Event(Event),
    }
    let action = {
        let gate = app.kernel.slots.untracked(&REVIEW_GATE);
        match &gate.state {
            State::AwaitingDecision { hold } => {
                if !current.as_ref().is_some_and(|scope| *scope == hold.scope) {
                    Action::Event(Event::ContextChanged)
                } else {
                    // A different submission kind/card in the same session is a second submission
                    // while a decision is pending: block it without touching the held request.
                    let same_anchor = match (&hold.anchor, entry) {
                        (Anchor::Composer, Entry::Prompt { .. }) => true,
                        (Anchor::Comment { key: held }, Entry::Comment { key, .. }) => held == key,
                        _ => false,
                    };
                    if !same_anchor || anchor_current(app, hold) {
                        Action::Awaiting
                    } else if matches!(hold.anchor, Anchor::Composer) && digest::draft_is_empty(app) {
                        Action::Event(Event::Cancel)
                    } else {
                        Action::Event(Event::Revised)
                    }
                }
            }
            // A finished/invalidated hold has no current proposal: resume ordinary sending.
            State::Invalidated { .. } => Action::Event(Event::Resume),
            State::Proposed { .. } | State::Released { .. } | State::Inactive | State::Disposed => Action::Pass,
        }
    };
    match action {
        Action::Pass => false,
        Action::Awaiting => true,
        Action::Event(event) => {
            let was_awaiting = matches!(&app.kernel.slots.untracked(&REVIEW_GATE).state, State::AwaitingDecision { .. });
            run_event(app, event);
            // Invalidation caused by this same submission blocks that submission only; once the
            // hold is already invalidated, the next explicit send resumes ordinary behavior.
            was_awaiting
        }
    }
}

/// Whether a trusted proposal currently matches this submission's displayed session/workspace.
pub(crate) fn wants_hold(app: &App) -> bool {
    let Some(gate) = app.kernel.slots.try_get(&REVIEW_GATE) else {
        return false;
    };
    let State::Proposed { bound } = &gate.state else {
        return false;
    };
    proposal_matches_current(app, bound)
}

/// Holds the exact built prompt without consuming the composer draft. Callers build the prompt
/// from clones while `wants_hold` is true, so invalidation/denial never drops attachments.
pub(crate) fn hold(app: &mut App, prompt: Prompt, entry: Entry) {
    let Some(scope) = current_scope(app) else {
        return;
    };
    let (anchor, draft_digest) = match &entry {
        Entry::Comment { key, .. } => match pending_comment_digest(app, *key) {
            Some(value) => (Anchor::Comment { key: *key }, value),
            None => return,
        },
        Entry::Prompt { .. } => (Anchor::Composer, digest::composer_digest(app)),
    };
    let prompt_digest = digest::prompt_digest(&prompt);
    let hold = {
        let Some(gate) = app.kernel.slots.try_get_mut(&REVIEW_GATE) else {
            return;
        };
        let State::Proposed { bound } = &gate.state else {
            return;
        };
        if !proposal_matches_route(bound, &scope) {
            return;
        }
        let proposal_digest = bound.digest.clone();
        let proposal = bound.proposal.clone();
        gate.next_submission = gate.next_submission.wrapping_add(1).max(1);
        let submission_id = format!("review-sub-{}", gate.next_submission);
        Hold { submission_id, proposal_digest, draft_digest, prompt_digest, proposal, prompt, scope, anchor, entry }
    };
    let effects = take_effects(app, Event::Hold { hold: Box::new(hold) });
    let _ = apply_simple_effects(app, effects);
}

/// Verifies a release against the already-`Released` submission and returns the exact held prompt
/// only when the displayed scope, draft anchor and rebuilt request payload all still match.
pub(crate) fn accept_release(app: &App, plan: &ReleasePlan, candidate: &Prompt) -> Option<Prompt> {
    let released = app.kernel.slots.try_get(&REVIEW_GATE).is_some_and(|gate| {
        matches!(&gate.state, State::Released { record, .. } if record.submission_id == plan.hold.submission_id)
    });
    if !released
        || !release_ready(app, &plan.hold)
        || digest::prompt_digest(candidate) != plan.hold.prompt_digest
        || !digest::prompt_matches(&plan.hold.prompt, candidate)
    {
        return None;
    }
    Some(plan.hold.prompt.clone())
}

/// A release attempt that could not be replayed (scope/draft/request mismatch) never sends; the
/// draft stays in the composer and the next explicit send resumes ordinary behavior.
pub(crate) fn release_rejected(app: &mut App, plan: &ReleasePlan) {
    let effects = take_effects(app, Event::ReleaseRejected { submission_id: plan.hold.submission_id.clone() });
    let _ = apply_simple_effects(app, effects);
}

/// User authorization from the native consent dialog (or a future genuinely host-owned surface):
/// `true` approves (authorization record + exactly one release through the original send entry),
/// `false` denies (authorization record only, no send). A second decision for a submission that
/// is no longer awaiting has no effect.
pub(crate) fn decide(app: &mut App, submission_id: &str, approve: bool, tx: &mut Tx) -> Option<AuthorizationRecord> {
    let event = if approve {
        Event::Approve { submission_id: submission_id.to_owned() }
    } else {
        Event::Deny { submission_id: submission_id.to_owned() }
    };
    let effects = take_effects(app, event);
    let mut record = None;
    for effect in effects {
        match effect {
            Effect::Decision(decision) => record = Some(*decision),
            Effect::Release(plan) => {
                if release_ready(app, &plan.hold) {
                    let entry = plan.hold.entry.clone();
                    app.release_prompt(entry, plan, tx);
                } else {
                    release_rejected(app, &plan);
                }
            }
            Effect::Notice(kind) => show_notice(app, kind),
            Effect::Held => {}
        }
    }
    record
}

/// Dismissing the consent dialog (Escape, outside press or Cancel) denies the held request: no
/// authorization to send, no prompt change, draft stays in the composer.
pub(super) fn dismiss(app: &mut App, tx: &mut Tx) -> bool {
    let Some(pending) = pending_review(app) else {
        return false;
    };
    if pending.phase != "awaiting_decision" {
        return false;
    }
    let Some(submission_id) = pending.submission_id else {
        return false;
    };
    decide(app, &submission_id, false, tx);
    true
}

pub(crate) fn pending_review(app: &App) -> Option<PendingReview> {
    let gate = app.kernel.slots.try_get(&REVIEW_GATE)?;
    match &gate.state {
        State::Proposed { bound } => Some(PendingReview {
            phase: "proposed",
            submission_id: None,
            session_id: bound.proposal.session_id.clone(),
            proposal_digest: bound.digest.clone(),
            draft_digest: None,
            source_count: bound.proposal.source_identities.len(),
        }),
        State::AwaitingDecision { hold } => Some(PendingReview {
            phase: "awaiting_decision",
            submission_id: Some(hold.submission_id.clone()),
            session_id: hold.scope.session_id.clone(),
            proposal_digest: hold.proposal_digest.clone(),
            draft_digest: Some(hold.draft_digest.clone()),
            source_count: hold.proposal.source_identities.len(),
        }),
        _ => None,
    }
}

/// Consumes one staged proposal once the host plugin provenance check has resolved to trusted.
fn apply_pending_proposal(app: &mut App) -> bool {
    let Some(pending) = app.kernel.slots.try_get_mut(&REVIEW_GATE).and_then(|gate| gate.pending.take()) else {
        return false;
    };
    let Some(proposal) = Proposal::parse(&pending.data) else {
        return false;
    };
    let digest = proposal.digest();
    if digest.is_empty() {
        return false;
    }
    let server = crate::servers::runtime::active(app).clone();
    let workspace = app
        .session_untracked(&proposal.session_id)
        .map(|info| (info.directory.as_str().to_owned(), info.project.as_str().to_owned()));
    let bound = BoundProposal { proposal, digest, server, workspace };
    let effects = take_effects(app, Event::Offer { bound: Box::new(bound) });
    let _ = apply_simple_effects(app, effects);
    true
}

/// Stream observer wired next to `session::ief::observe`. Accepts the review proposal event only
/// from the local live stream while the IEF producer is ready and finally trusted; proposals are
/// staged while provenance is pending (mirroring receipts) and dropped on failure/untrust.
pub(crate) fn observe(app: &mut App, event: &StreamEvent) -> bool {
    let Some(connection) = local_connection(app) else {
        return false;
    };
    let ty = event.ty.as_str();
    if ty == PROPOSAL_EVENT {
        if !crate::session::ief::producer_ready(app) {
            return false;
        }
        {
            let Some(gate) = app.kernel.slots.try_get_mut(&REVIEW_GATE) else {
                return false;
            };
            gate.pending = Some(PendingProposal { connection, data: (*event.data).clone() });
        }
        if crate::session::ief::producer_trusted(app) {
            return apply_pending_proposal(app);
        }
        if crate::session::ief::producer_untrusted(app) {
            if let Some(gate) = app.kernel.slots.try_get_mut(&REVIEW_GATE) {
                gate.pending = None;
            }
            return false;
        }
        crate::session::ief::ensure_provenance(app);
        return false;
    }
    if ty == WITHDRAW_EVENT {
        if !crate::session::ief::producer_trusted(app) {
            return false;
        }
        let Some(obj) = event.data.as_object() else {
            return false;
        };
        if obj.len() != 2 || obj.get("schema").and_then(Value::as_str) != Some(proposal::SCHEMA) {
            return false;
        }
        let Some(session_id) = obj.get("sessionId").and_then(Value::as_str).filter(|id| !id.is_empty() && id.len() <= 128) else {
            return false;
        };
        return run_event(app, Event::Withdraw { session_id: session_id.to_owned() });
    }
    if matches!(ty, "session.deleted" | "session.archived" | "session.revert.committed") {
        let Some(session_id) = event.data.get("sessionID").and_then(Value::as_str) else {
            return false;
        };
        return run_event(app, Event::SessionRemoved { session_id: session_id.to_owned() });
    }
    false
}

enum PollSnapshot {
    Proposed { server: ServerKey, session_id: String, workspace: Option<(String, String)> },
    Awaiting { scope: Scope, comment: Option<u64>, draft_digest: String },
}

fn poll_pending(app: &mut App) -> bool {
    let Some(pending_connection) = app.kernel.slots.try_untracked(&REVIEW_GATE).and_then(|gate| gate.pending.as_ref().map(|p| p.connection.clone())) else {
        return false;
    };
    let Some(connection) = local_connection(app) else {
        if let Some(gate) = app.kernel.slots.try_get_mut(&REVIEW_GATE) {
            gate.pending = None;
        }
        return true;
    };
    if pending_connection != connection {
        if let Some(gate) = app.kernel.slots.try_get_mut(&REVIEW_GATE) {
            gate.pending = None;
        }
        return true;
    }
    if crate::session::ief::producer_trusted(app) {
        return apply_pending_proposal(app);
    }
    if crate::session::ief::producer_untrusted(app)
        || !crate::session::ief::provenance_in_flight(app)
    {
        if let Some(gate) = app.kernel.slots.try_get_mut(&REVIEW_GATE) {
            gate.pending = None;
        }
        return true;
    }
    false
}

/// Per-frame schedule after draft restoration: resolves staged proposals and invalidates a hold
/// on route/session/workspace change, revision or cancel. O(1) when inactive.
pub(crate) fn poll(app: &mut App) -> bool {
    let Some(gate) = app.kernel.slots.try_untracked(&REVIEW_GATE) else {
        return false;
    };
    let has_pending = gate.pending.is_some();
    let snapshot = match &gate.state {
        State::Proposed { bound } => Some(PollSnapshot::Proposed {
            server: bound.server.clone(),
            session_id: bound.proposal.session_id.clone(),
            workspace: bound.workspace.clone(),
        }),
        State::AwaitingDecision { hold } => Some(PollSnapshot::Awaiting {
            scope: hold.scope.clone(),
            comment: match hold.anchor {
                Anchor::Comment { key } => Some(key),
                Anchor::Composer => None,
            },
            draft_digest: hold.draft_digest.clone(),
        }),
        _ => None,
    };
    if !has_pending && snapshot.is_none() {
        return false;
    }
    let mut changed = false;
    if has_pending {
        changed |= poll_pending(app);
    }
    match snapshot {
        Some(PollSnapshot::Proposed { server, session_id, workspace }) => {
            let stale = crate::servers::runtime::active(app) != &server
                || workspace.is_some_and(|(directory, project)| {
                    app.session_untracked(&session_id)
                        .is_some_and(|info| info.directory.as_str() != directory || info.project.as_str() != project)
                });
            if stale {
                let effects = take_effects(app, Event::ContextChanged);
                let _ = apply_simple_effects(app, effects);
                changed = true;
            }
        }
        Some(PollSnapshot::Awaiting { scope, comment, draft_digest }) => {
            let same_scope = current_scope(app).is_some_and(|current| current == scope);
            if !same_scope {
                changed |= run_event(app, Event::ContextChanged);
            } else {
                let unchanged = match comment {
                    Some(key) => pending_comment_digest(app, key).is_some_and(|value| value == draft_digest),
                    None => digest::composer_digest(app) == draft_digest,
                };
                if !unchanged {
                    let event = if comment.is_none() && digest::draft_is_empty(app) { Event::Cancel } else { Event::Revised };
                    changed |= run_event(app, event);
                }
            }
        }
        None => {}
    }
    changed
}

/// Stream resync/reopen: a stale proposal is dropped and an awaiting hold becomes invalidated
/// (fail-closed for its bound scope) while the draft stays in the composer.
pub(crate) fn stream_reset(app: &mut App) -> bool {
    let had_pending = app
        .kernel
        .slots
        .try_get_mut(&REVIEW_GATE)
        .is_some_and(|gate| gate.pending.take().is_some());
    let effects = take_effects(app, Event::StreamReset);
    apply_simple_effects(app, effects) || had_pending
}

/// Window/app exit: drop any staged proposal or hold. The normal draft save/park path runs
/// separately and keeps the composer draft; nothing is sent.
pub(crate) fn dispose_window(app: &mut App) {
    if let Some(gate) = app.kernel.slots.try_get_mut(&REVIEW_GATE) {
        gate.pending = None;
    }
    let effects = take_effects(app, Event::Dispose);
    let _ = apply_simple_effects(app, effects);
}

/// A session tab closed or its session removed/archived/reverted: dispose state bound to it.
pub(crate) fn on_session_closed(app: &mut App, session_id: &str) -> bool {
    run_event(app, Event::SessionRemoved { session_id: session_id.to_owned() })
}
