//! Host-owned IEF turn binding and sanitized receipt intake.
//!
//! This is a transport/validation seam, not an authority: an observed receipt can show which
//! mechanisms a backend reported for one real turn, and never grants permissions, edits files,
//! changes prompts/providers or changes execution. The only receipt source accepted here is the
//! supported OpenCode server-plugin RPC event `rpc.athelia.ief.receipt` on the local live sidecar
//! stream, after the host has itself derived the session and turn (last real user message) and
//! correlated the exact shared sidecar revision. Fixture, remote-server and transcript/model text
//! paths are never sources.
//!
//! The desktop installs the host-owned plugin (`athelia-ief-records.js` + `athelia-ief-host.js`)
//! in an app-owned directory and adds it to the sidecar's `OPENCODE_CONFIG_CONTENT`. A receipt is
//! accepted only after the live
//! local sidecar's plugin inventory lists that exact directory from the embedded source under the
//! expected plugin id; a namespace registration alone is never trusted. Without that provenance
//! (no loader, an already-running unconfigured service, or a changed file) the turn stays
//! `Surface::Unknown` and no mechanism evidence is shown.
//!
//! Host revision rules: actual OpenCode 2.6.6 does not emit `session.prompted` /
//! `session.user.message`. A durable `session.execution.started` event binds the turn to the
//! transcript's last real user-message id and sets `revision` to that event's shared
//! `durable: { aggregateID, seq }` envelope (never a second local counter). A newer started event
//! for the same session invalidates an older receipt. Terminal `session.execution.succeeded` /
//! `failed` / `interrupted` events never advance the revision, rebind a turn, or invalidate an
//! observation, so a terminal event cannot relabel old evidence as current. Receipt events never
//! change the revision, and no event payload/content is retained.

use std::collections::{HashMap, VecDeque};

use opencode_kernel::{Feature, KernelBuilder, Slot};
#[cfg(not(target_arch = "wasm32"))]
use opencode_kit::client::PluginEndpoint;
#[cfg(not(target_arch = "wasm32"))]
use opencode_kit::model::{PluginSource, PluginState};
use opencode_kit::model::{Message, Transcript};
use serde_json::Value;

use crate::App;
use crate::session::events::StreamEvent;
#[cfg(not(target_arch = "wasm32"))]
use crate::workspace::servers::sidecar::ief_plugin;

const SCHEMA: &str = "athelia.ief.turn.v1";
const RECEIPT_EVENT: &str = "rpc.athelia.ief.receipt";
const READY_EVENT: &str = "rpc.athelia.ief.ready";
const HOST_SCHEMA: &str = "athelia.ief.host.v1";
const MAX_SESSIONS: usize = 32;
const MAX_MECHANISMS: usize = 16;
const MAX_METRICS: usize = 16;
const MAX_CODE_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MechanismState {
    Applied,
    Skipped,
    Blocked,
    Unknown,
}

impl MechanismState {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "applied" => Some(Self::Applied),
            "skipped" => Some(Self::Skipped),
            "blocked" => Some(Self::Blocked),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }

    /// Internal diagnostic spelling; ordinary UI must not render mechanism labels.
    #[allow(dead_code)]
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Skipped => "skipped",
            Self::Blocked => "blocked",
            Self::Unknown => "unknown",
        }
    }
}

/// Internal validated mechanism record (retained for provenance/diagnostics; not shown in
/// ordinary UI).
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mechanism {
    pub(crate) id: String,
    pub(crate) state: MechanismState,
    pub(crate) reason: String,
}

/// Internal host-provenance surface for a turn (retained for diagnostics; ordinary UI shows only
/// real tool, permission and file outcomes).
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Surface {
    /// A host turn binding exists, but no matching versioned receipt has been observed.
    Unknown,
    /// A receipt matched the host's current session, turn and revision and passed sanitization.
    Observed(Vec<Mechanism>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Receipt {
    mechanisms: Vec<Mechanism>,
}

/// One bounded, sanitized receipt waiting for provenance. It contains no raw
/// event payload or text, only the parsed mechanisms and binding identity.
struct PendingReceipt {
    connection: String,
    session_id: String,
    turn_id: String,
    revision: u64,
    receipt: Receipt,
}

#[derive(Clone, Debug, Default)]
struct TurnState {
    turn_id: String,
    revision: u64,
    sequence_seen: bool,
    receipt: Option<(u64, Receipt)>,
}

#[derive(Default)]
struct Turns {
    by_session: HashMap<String, TurnState>,
    order: VecDeque<String>,
    producer: ProducerTrust,
    producer_ready: bool,
    pending: Option<PendingReceipt>,
    #[cfg(not(target_arch = "wasm32"))]
    provenance_in_flight: bool,
    #[cfg(not(target_arch = "wasm32"))]
    provenance_generation: u64,
}

/// Whether the live sidecar's plugin inventory proves the host-owned producer is
/// loaded. Receipts from an unverified namespace stay suppressed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ProducerTrust {
    #[default]
    Unchecked,
    Trusted,
    Untrusted,
}

impl Turns {
    fn touch(&mut self, sid: &str) {
        if let Some(pos) = self.order.iter().position(|seen| seen == sid) {
            self.order.remove(pos);
        }
        self.order.push_back(sid.to_owned());
        while self.by_session.len() > MAX_SESSIONS {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.by_session.remove(&oldest);
        }
    }

    fn advance(&mut self, sid: &str, turn_id: &str, revision: u64) -> bool {
        if let Some(turn) = self.by_session.get_mut(sid)
            && turn.turn_id == turn_id
        {
            if revision <= turn.revision {
                return false;
            }
            turn.sequence_seen = true;
            turn.revision = revision;
            turn.receipt = None;
            self.clear_pending_for(sid);
            return true;
        }
        self.by_session.insert(
            sid.to_owned(),
            TurnState {
                turn_id: turn_id.to_owned(),
                revision,
                sequence_seen: true,
                receipt: None,
            },
        );
        self.clear_pending_for(sid);
        self.touch(sid);
        true
    }

    fn clear_pending_for(&mut self, sid: &str) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.session_id == sid)
        {
            self.pending = None;
        }
    }

    fn clear(&mut self, sid: &str) -> bool {
        let existed = self.by_session.remove(sid).is_some();
        self.clear_pending_for(sid);
        if let Some(pos) = self.order.iter().position(|seen| seen == sid) {
            self.order.remove(pos);
        }
        existed
    }

    fn clear_all(&mut self) -> bool {
        let had = !self.by_session.is_empty() || !self.order.is_empty();
        self.by_session.clear();
        self.order.clear();
        self.producer = ProducerTrust::Unchecked;
        self.producer_ready = false;
        self.pending = None;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.provenance_in_flight = false;
            self.provenance_generation = self.provenance_generation.wrapping_add(1);
        }
        had
    }

    /// Strictly parse and retain one bounded sanitized receipt while provenance is
    /// pending. Raw event JSON is never retained.
    fn stage_receipt(&mut self, sid: &str, value: &Value, connection: &str) -> bool {
        let (turn_id, revision, execution_seen) = {
            let Some(turn) = self.by_session.get(sid) else {
                return false;
            };
            (turn.turn_id.clone(), turn.revision, turn.sequence_seen)
        };
        let request = Request {
            session_id: sid,
            turn_id: &turn_id,
            revision,
            execution_seen,
        };
        // The SSE reader adds host-side `eventLocation` to every located event; strip that
        // envelope-derived key before applying the receipt's strict allowlist.
        let mut payload = value.clone();
        if let Some(map) = payload.as_object_mut() {
            map.remove("eventLocation");
        }
        let Some(receipt) = parse_receipt(&payload, &request) else {
            return false;
        };
        self.pending = Some(PendingReceipt {
            connection: connection.to_owned(),
            session_id: sid.to_owned(),
            turn_id,
            revision,
            receipt,
        });
        true
    }

    /// Revalidates the one pending receipt against the same connection and current
    /// turn, then applies it. Any mismatch discards it.
    fn apply_pending(&mut self, connection: &str) -> bool {
        let Some(pending) = self.pending.take() else {
            return false;
        };
        if pending.connection != connection {
            return false;
        }
        let Some(turn) = self.by_session.get_mut(&pending.session_id) else {
            return false;
        };
        if turn.turn_id != pending.turn_id
            || turn.revision != pending.revision
            || !turn.sequence_seen
        {
            return false;
        }
        let next = Some((pending.revision, pending.receipt));
        if turn.receipt == next {
            false
        } else {
            turn.receipt = next;
            true
        }
    }

    fn discard_pending(&mut self) {
        self.pending = None;
    }

    #[allow(dead_code)]
    fn surface(&self, sid: &str, turn_id: &str) -> Option<Surface> {
        let turn = self.by_session.get(sid)?;
        if turn.turn_id != turn_id {
            return None;
        }
        if !turn.sequence_seen {
            return Some(Surface::Unknown);
        }
        match &turn.receipt {
            Some((revision, receipt)) if *revision == turn.revision => {
                Some(Surface::Observed(receipt.mechanisms.clone()))
            }
            _ => Some(Surface::Unknown),
        }
    }
}

static IEF_TURNS: Slot<Turns> = Slot::new();

pub(crate) struct IefFeature;

impl Feature<App> for IefFeature {
    fn id(&self) -> &'static str {
        "feature.session-ief"
    }

    fn register(&self, builder: &mut KernelBuilder<App>) {
        builder.register_slot(&IEF_TURNS);
    }
}

struct Request<'a> {
    session_id: &'a str,
    turn_id: &'a str,
    revision: u64,
    execution_seen: bool,
}

fn valid_code(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_CODE_BYTES
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':'))
}

/// Strict sanitized parser for `athelia.ief.turn.v1`. Unknown keys (including any attempted raw
/// content, secret, permission or authority field) reject the whole receipt.
fn parse_receipt(value: &Value, request: &Request<'_>) -> Option<Receipt> {
    let obj = value.as_object()?;
    if obj.keys().any(|key| {
        !matches!(
            key.as_str(),
            "schema" | "sessionId" | "turnId" | "revision" | "mechanisms" | "metrics"
        )
    }) {
        return None;
    }
    if obj.get("schema")?.as_str()? != SCHEMA
        || obj.get("sessionId")?.as_str()? != request.session_id
        || obj.get("turnId")?.as_str()? != request.turn_id
        || obj.get("revision")?.as_u64()? != request.revision
    {
        return None;
    }
    if !request.execution_seen {
        return None;
    }
    let entries = obj.get("mechanisms")?.as_array()?;
    if entries.is_empty() || entries.len() > MAX_MECHANISMS {
        return None;
    }
    let mut ids: Vec<&str> = Vec::with_capacity(entries.len());
    let mut mechanisms = Vec::with_capacity(entries.len());
    for entry in entries {
        let item = entry.as_object()?;
        if item.len() != 3
            || !item.contains_key("id")
            || !item.contains_key("state")
            || !item.contains_key("reason")
        {
            return None;
        }
        let id = item.get("id")?.as_str()?;
        let state = MechanismState::parse(item.get("state")?.as_str()?)?;
        let reason = item.get("reason")?.as_str()?;
        if !valid_code(id) || !valid_code(reason) || ids.contains(&id) {
            return None;
        }
        ids.push(id);
        mechanisms.push(Mechanism {
            id: id.to_owned(),
            state,
            reason: reason.to_owned(),
        });
    }
    if let Some(metrics) = obj.get("metrics") {
        let map = metrics.as_object()?;
        if map.len() > MAX_METRICS {
            return None;
        }
        for (key, value) in map {
            if !valid_code(key) || !value.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0) {
                return None;
            }
        }
    }
    Some(Receipt { mechanisms })
}

/// The host accepts the sidecar's own durable sequence for the same session aggregate; never a
/// separately counted host value and never an event from another aggregate.
fn shared_seq(data: &Value, sid: &str) -> Option<u64> {
    if data.get("streamAggregateID")?.as_str()? != sid {
        return None;
    }
    data.get("streamSeq")?.as_u64()
}

/// A strict readiness marker from a build-owned producer. It is not evidence and
/// cannot be supplied by a derived receipt. Receipts are ignored until this
/// marker appears on the current stream.
fn ready_payload(data: &Value) -> bool {
    let Some(obj) = data.as_object() else {
        return false;
    };
    obj.len() == 2
        && obj.get("schema").and_then(Value::as_str) == Some(HOST_SCHEMA)
        && obj.get("producer").and_then(Value::as_str) == Some("athelia.ief.host")
}

fn turn_anchor(app: &App, sid: &str) -> Option<String> {
    let transcripts = rune::Tracked::untracked(&app.transcripts);
    let transcript: &Transcript = transcripts.get(sid)?;
    if transcript.session.as_str() != sid {
        return None;
    }
    let start = transcript
        .messages
        .iter()
        .rposition(|m| matches!(m, Message::User { .. }))?;
    let Message::User { id, .. } = &transcript.messages[start] else {
        return None;
    };
    (!id.trim().is_empty()).then(|| id.clone())
}

/// Starts one background inventory job through the app's existing job queue. Its
/// completion is applied on the UI thread and wakes the window; no per-frame poll
/// and no synchronous network on the event path.
#[cfg(not(target_arch = "wasm32"))]
fn maybe_start_provenance(app: &mut App) {
    let Some(connection) = app.live_server_ref().map(|server| server.base.clone()) else {
        return;
    };
    let (generation, dir) = {
        let Some(turns) = app.kernel.slots.try_get_mut(&IEF_TURNS) else {
            return;
        };
        if !turns.producer_ready
            || turns.producer != ProducerTrust::Unchecked
            || turns.provenance_in_flight
        {
            return;
        }
        let Some(dir) = ief_plugin::plugin_dir() else {
            turns.producer = ProducerTrust::Untrusted;
            return;
        };
        if !ief_plugin::is_current(&dir) {
            turns.producer = ProducerTrust::Untrusted;
            return;
        }
        turns.provenance_in_flight = true;
        (turns.provenance_generation, dir)
    };
    app.job(move |server| {
        let trusted = match server.list_plugins(None) {
            Ok(PluginEndpoint::Supported(plugins)) => plugins.iter().any(|plugin| {
                plugin.state == PluginState::Active
                    && matches!(&plugin.source, PluginSource::Local { path } if ief_plugin::same_directory(path, &dir))
                    && plugin
                        .id
                        .as_deref()
                        .is_none_or(|id| id == "athelia.ief.host")
            }),
            _ => false,
        };
        Box::new(move |app: &mut App, _tx: &mut rune::Tx| {
            apply_provenance(app, generation, &connection, trusted);
        })
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn apply_provenance(app: &mut App, generation: u64, connection: &str, trusted: bool) {
    let current = app
        .live_server_ref()
        .is_some_and(|server| server.base.as_str() == connection);
    let Some(turns) = app.kernel.slots.try_get_mut(&IEF_TURNS) else {
        return;
    };
    if turns.provenance_generation != generation {
        return;
    }
    turns.provenance_in_flight = false;
    if !current {
        turns.discard_pending();
        return;
    }
    turns.producer = if trusted {
        ProducerTrust::Trusted
    } else {
        // A completed inventory that does not prove the exact embedded producer is untrusted
        // until the stream resyncs (which resets provenance): leaving it Unchecked would launch
        // another background inventory request for every receipt or proposal.
        ProducerTrust::Untrusted
    };
    if trusted {
        turns.apply_pending(connection);
    } else {
        turns.discard_pending();
    }
}

/// Advances host turn/revision state from a real local live event, or consumes a versioned receipt
/// from the same stream. Returns whether the host binding changed.
pub(crate) fn observe(app: &mut App, event: &StreamEvent) -> bool {
    if !matches!(&*app.source, crate::Source::Live { server, .. } if server.is_local()) {
        return false;
    }
    let connection = match &*app.source {
        crate::Source::Live { server, .. } => server.base.clone(),
        crate::Source::Fixture => return false,
    };
    let ty = event.ty.as_str();
    let data: &Value = event.data.as_ref();
    if ty == READY_EVENT {
        if !ready_payload(data) {
            return false;
        }
        let mut changed = false;
        if let Some(turns) = app.kernel.slots.try_get_mut(&IEF_TURNS) {
            changed = !turns.producer_ready;
            turns.producer_ready = true;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            maybe_start_provenance(app);
        }
        return changed;
    }
    if ty == RECEIPT_EVENT {
        if !app
            .kernel
            .slots
            .try_get(&IEF_TURNS)
            .is_some_and(|turns| turns.producer_ready)
        {
            return false;
        }
        let Some(sid) = data
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return false;
        };
        let staged = app
            .kernel
            .slots
            .try_get_mut(&IEF_TURNS)
            .is_some_and(|turns| turns.stage_receipt(sid, data, &connection));
        if !staged {
            return false;
        }
        let trust = app
            .kernel
            .slots
            .try_get(&IEF_TURNS)
            .map(|turns| turns.producer);
        match trust {
            Some(ProducerTrust::Trusted) => {
                return app
                    .kernel
                    .slots
                    .try_get_mut(&IEF_TURNS)
                    .is_some_and(|turns| turns.apply_pending(&connection));
            }
            Some(ProducerTrust::Untrusted) => {
                if let Some(turns) = app.kernel.slots.try_get_mut(&IEF_TURNS) {
                    turns.discard_pending();
                }
                return false;
            }
            Some(ProducerTrust::Unchecked) | None => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    maybe_start_provenance(app);
                }
                return false;
            }
        }
    }
    let Some(sid) = data
        .get("sessionID")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    if matches!(ty, "session.deleted" | "session.revert.committed") {
        return app
            .kernel
            .slots
            .try_get_mut(&IEF_TURNS)
            .is_some_and(|turns| turns.clear(sid));
    }
    if ty != "session.execution.started" {
        return false;
    }
    let Some(revision) = shared_seq(data, sid) else {
        return false;
    };
    let Some(turn_id) = turn_anchor(app, sid) else {
        return false;
    };
    let Some(turns) = app.kernel.slots.try_get_mut(&IEF_TURNS) else {
        return false;
    };
    turns.advance(sid, &turn_id, revision)
}

/// Drops all host bindings when the event stream resyncs or reopens: live events may have been
/// missed, so an old revision or receipt must never be shown as current.
pub(crate) fn invalidate_all(app: &mut App) -> bool {
    app.kernel
        .slots
        .try_get_mut(&IEF_TURNS)
        .is_some_and(|turns| turns.clear_all())
}

/// Internal diagnostic view of the host-owned IEF surface for `session`'s real turn id, when the
/// host observed a live local binding for that turn. `None` means no host binding
/// (fixture/remote/unseen historical turn), not verified; `Some(Surface::Unknown)` means bound but
/// no matching receipt. Kept outside ordinary UI rendering by product requirement.
#[allow(dead_code)]
pub(crate) fn surface(app: &App, session: &str, turn_id: &str) -> Option<Surface> {
    app.kernel
        .slots
        .try_get(&IEF_TURNS)?
        .surface(session, turn_id)
}

/// Whether the build-owned host plugin announced readiness on the current stream.
pub(crate) fn producer_ready(app: &App) -> bool {
    app.kernel
        .slots
        .try_get(&IEF_TURNS)
        .is_some_and(|turns| turns.producer_ready)
}

/// Whether the live local sidecar's plugin inventory proved the exact embedded host plugin is
/// loaded. Only this state permits other host-owned seams (the review proposal intake) to trust
/// stream events from the same provenance check.
pub(crate) fn producer_trusted(app: &App) -> bool {
    app.kernel
        .slots
        .try_get(&IEF_TURNS)
        .is_some_and(|turns| turns.producer_ready && turns.producer == ProducerTrust::Trusted)
}

/// Whether the provenance check resolved to an untrusted/absent host plugin.
pub(crate) fn producer_untrusted(app: &App) -> bool {
    app.kernel
        .slots
        .try_get(&IEF_TURNS)
        .is_some_and(|turns| turns.producer == ProducerTrust::Untrusted)
}

/// Whether a background plugin-inventory provenance job is still running.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn provenance_in_flight(app: &App) -> bool {
    app.kernel
        .slots
        .try_get(&IEF_TURNS)
        .is_some_and(|turns| turns.provenance_in_flight)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn provenance_in_flight(_: &App) -> bool {
    false
}

/// Starts the existing background provenance job without blocking the event path. A no-op when
/// readiness is absent, a result is already in flight, or a result was already recorded.
pub(crate) fn ensure_provenance(app: &mut App) {
    #[cfg(not(target_arch = "wasm32"))]
    maybe_start_provenance(app);
    #[cfg(target_arch = "wasm32")]
    let _ = app;
}
