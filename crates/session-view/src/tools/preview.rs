//! Automatic transient inline previews under active tool lines.
//!
//! The preview is driven only by real tool status, real input/output payloads and the live shell
//! output stream the host already exposes. It never simulates progress or invents content. Each
//! call is scoped by `(session, call id)` and moves through an explicit state machine:
//!
//! - `Active`: shown automatically while the call is pending/running in a live turn.
//! - `Linger`: shown briefly after completion so fast results are readable, then auto-collapsed.
//! - `Collapsed`: hidden; a press on the tool row can still reopen the real result on demand.
//!
//! State is bounded to [`MAX_ENTRIES`] LRU entries in thread-local storage (no `App` fields), and
//! one keyed wake collapses lingering previews even when the rest of the app is idle. The cache
//! is trimmed at rest and when sessions close, alongside the other tool caches.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

use opencode_i18n::t;
use opencode_kit::model::ToolStatus;
use rune::{El, TextStyle, Tx, WakeKey, col, row, text};
use serde_json::Value;

use super::Call;
use crate::TimelineHost;
use crate::palette::Pal;
use crate::style::readable;

/// How long a finished call's real result stays visible before collapsing to its row/count.
const LINGER_MS: i64 = 1_200;
/// Maximum number of preview rows kept in the bounded LRU.
const MAX_ENTRIES: usize = 384;
/// Preview body limits: at most four single-line rows, each clipped to a bounded width.
const MAX_LINES: usize = 4;
const MAX_LINE_CHARS: usize = 132;
const PREVIEW_FONT: TextStyle = TextStyle::new(12.0, 430.0).mono().lh(18.0);
const STATUS_FONT: TextStyle = TextStyle::new(12.0, 440.0).lh(18.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Active,
    Linger { until_ms: i64 },
    Collapsed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Active,
    Terminal { now_ms: i64, recent: bool, first_seen: bool },
    Expire,
}

impl Phase {
    #[inline]
    fn visible(self) -> bool { !matches!(self, Self::Collapsed) }

    #[inline]
    fn due(self) -> Option<i64> {
        match self {
            Self::Linger { until_ms } => Some(until_ms),
            Self::Active | Self::Collapsed => None,
        }
    }

    /// Explicit transition: active calls stay visible, terminal calls linger once then collapse.
    fn step(self, event: Event) -> (Self, bool) {
        match (self, event) {
            (_, Event::Active) => (Self::Active, !matches!(self, Self::Active)),
            (Self::Active, Event::Terminal { now_ms, .. }) => (Self::Linger { until_ms: now_ms + LINGER_MS }, true),
            (Self::Linger { until_ms }, Event::Terminal { now_ms, first_seen: false, .. }) => {
                if now_ms >= until_ms { (Self::Collapsed, true) } else { (self, false) }
            }
            (Self::Linger { until_ms }, Event::Terminal { now_ms, recent, first_seen: true }) => {
                if now_ms >= until_ms {
                    if recent { (Self::Linger { until_ms: now_ms + LINGER_MS }, true) } else { (Self::Collapsed, true) }
                } else {
                    (self, false)
                }
            }
            (Self::Collapsed, Event::Terminal { now_ms, recent, first_seen: true }) => {
                if recent { (Self::Linger { until_ms: now_ms + LINGER_MS }, true) } else { (Self::Collapsed, false) }
            }
            (Self::Collapsed, Event::Terminal { .. }) => (Self::Collapsed, false),
            (Self::Linger { .. }, Event::Expire) => (Self::Collapsed, true),
            (Self::Active | Self::Collapsed, Event::Expire) => (self, false),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WakeArmed {
    Disarmed,
    Armed { key: WakeKey, due_ms: i64 },
}

impl Default for WakeArmed {
    fn default() -> Self { Self::Disarmed }
}

struct Entry {
    key: String,
    phase: Phase,
}

#[derive(Default)]
struct Store {
    entries: VecDeque<Entry>,
    wake: WakeArmed,
}

thread_local! {
    static STORE: RefCell<Store> = RefCell::new(Store::default());
}

static GENERATION: AtomicU64 = AtomicU64::new(1);
static NEXT_WAKE: AtomicU64 = AtomicU64::new(0xD400_0000_0000_0002);

fn next_wake_key() -> WakeKey {
    WakeKey::new(NEXT_WAKE.fetch_add(2, Ordering::Relaxed))
}

fn bump_generation() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// Monotonic stamp for row memo keys: changes whenever any preview auto-opens or collapses.
#[inline]
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// Whether any preview is currently active or lingering (cheap group-default gate).
pub fn any_visible() -> bool {
    STORE.with(|cell| cell.try_borrow().map_or(false, |s| s.entries.iter().any(|e| e.phase.visible())))
}

fn key_for(session: &str, id: &str) -> String {
    let mut key = String::with_capacity(session.len() + 1 + id.len());
    key.push_str(session);
    key.push('\0');
    key.push_str(id);
    key
}

fn observe<S: TimelineHost>(s: &S, session: &str, c: &Call, live: bool) -> bool {
    let active = live && matches!(c.status, ToolStatus::Pending | ToolStatus::Running);
    let now_ms = (s.clock() * 1000.0).round() as i64;
    let recent = !active
        && live
        && c.summary()
            .ran()
            .is_none_or(|ran| ran <= 0 || s.now_ms_untracked().saturating_sub(ran) <= 8_000);
    let key = key_for(session, c.id);
    let mut changed = false;
    let visible = STORE.with(|cell| {
        let mut store = cell.borrow_mut();
        let pos = store.entries.iter().position(|e| e.key == key);
        let (mut entry, fresh) = match pos.and_then(|pos| store.entries.remove(pos)) {
            Some(entry) => (entry, false),
            None => (Entry { key: key.clone(), phase: Phase::Collapsed }, true),
        };
        let old = entry.phase;
        let event = if active {
            Event::Active
        } else {
            Event::Terminal { now_ms, recent, first_seen: fresh }
        };
        let (next, _) = old.step(event);
        // Never-store terminal calls that would stay collapsed: they have no preview to
        // show and storing them would only churn the bounded LRU with idle rows.
        if fresh && next == Phase::Collapsed {
            return false;
        }
        if next != old {
            entry.phase = next;
            changed = true;
        }
        let phase = entry.phase;
        store.entries.push_back(entry);
        while store.entries.len() > MAX_ENTRIES {
            store.entries.pop_front();
        }
        phase.visible()
    });
    if changed {
        bump_generation();
    }
    visible
}

/// Auto-visibility for a call: active calls are visible, completed calls linger briefly.
pub fn visible<S: TimelineHost>(s: &S, session: &str, c: &Call, live: bool) -> bool {
    observe(s, session, c, live)
}

/// Whether a preview-only tool row is open: automatic while active/lingering, or manually opened
/// by the reader (kept open on demand after the transient phase ends).
pub fn open_state<S: TimelineHost>(s: &S, session: &str, c: &Call, live: bool) -> bool {
    let auto = observe(s, session, c, live);
    crate::disclosure::is_open(s, &super::key(c.id), auto)
}

/// Sync the keyed wake to the earliest lingering deadline.
fn sync_wake(store: &mut Store, due_ms: Option<i64>, tx: &mut Tx) {
    match (store.wake, due_ms) {
        (WakeArmed::Disarmed, None) => {}
        (WakeArmed::Armed { key, .. }, None) => {
            store.wake = WakeArmed::Disarmed;
            tx.cancel_wake(key);
        }
        (WakeArmed::Armed { due_ms: armed, .. }, Some(next)) if armed == next => {}
        (WakeArmed::Armed { key, .. }, Some(next)) => {
            store.wake = WakeArmed::Armed { key, due_ms: next };
            tx.wake_at_key(key, next as f64 / 1000.0);
        }
        (WakeArmed::Disarmed, Some(next)) => {
            let key = next_wake_key();
            store.wake = WakeArmed::Armed { key, due_ms: next };
            tx.wake_at_key(key, next as f64 / 1000.0);
        }
    }
}

/// Collapses expired lingering previews and keeps one wake armed for the next deadline.
pub fn poll(now: f64, tx: &mut Tx) -> bool {
    let now_ms = (now * 1000.0).round() as i64;
    let mut changed = false;
    let mut due: Option<i64> = None;
    STORE.with(|cell| {
        let mut store = cell.borrow_mut();
        for entry in &mut store.entries {
            let Some(entry_due) = entry.phase.due() else { continue };
            if now_ms >= entry_due {
                let (next, phase_changed) = entry.phase.step(Event::Expire);
                if phase_changed {
                    entry.phase = next;
                    changed = true;
                }
            } else {
                due = Some(due.map_or(entry_due, |d| d.min(entry_due)));
            }
        }
        sync_wake(&mut store, due, tx);
    });
    if changed {
        bump_generation();
    }
    changed
}

pub fn rest_trim(full_rest: bool) {
    let mut changed = false;
    STORE.with(|cell| {
        let Ok(mut store) = cell.try_borrow_mut() else { return };
        if full_rest {
            changed = store.entries.iter().any(|e| e.phase.visible());
            store.entries.clear();
        } else {
            let before = store.entries.len();
            store.entries.retain(|e| e.phase.visible() || e.phase == Phase::Active);
            changed = store.entries.len() != before;
            store.entries.shrink_to_fit();
        }
    });
    if changed {
        bump_generation();
    }
}

pub fn forget_sessions(session_ids: &[String]) {
    let mut changed = false;
    STORE.with(|cell| {
        let Ok(mut store) = cell.try_borrow_mut() else { return };
        let before = store.entries.len();
        store.entries.retain(|e| !session_ids.iter().any(|sid| e.key.starts_with(sid.as_str()) && e.key.as_bytes().get(sid.len()) == Some(&0)));
        changed = store.entries.len() != before;
    });
    if changed {
        bump_generation();
    }
}

pub fn cache_bytes() -> usize {
    STORE.with(|cell| {
        cell.try_borrow()
            .map(|store| {
                store.entries.len().saturating_mul(std::mem::size_of::<Entry>())
                    + store.entries.iter().map(|e| e.key.capacity()).sum::<usize>()
            })
            .unwrap_or(0)
    })
}

// ---------------------------------------------------------------------------------------------
// Preview content

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Normal,
    Status,
    Add,
    Del,
}

struct PreviewLine {
    text: String,
    tone: Tone,
    status: bool,
}

impl PreviewLine {
    fn status(text: String) -> Self { Self { text, tone: Tone::Status, status: true } }
    fn mono(text: String, tone: Tone) -> Self { Self { text, tone, status: false } }
}

fn clip_line(text: &str, add_prefix: Option<char>) -> String {
    let cleaned = redact_line(text.trim_end());
    let mut out = String::with_capacity(cleaned.len() + 4);
    if let Some(prefix) = add_prefix {
        out.push(prefix);
    }
    let mut chars = cleaned.chars();
    let clipped: String = chars.by_ref().take(MAX_LINE_CHARS - out.chars().count()).collect();
    out.push_str(&clipped);
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

fn push_tail(out: &mut Vec<PreviewLine>, raw: &str, tail: bool, prefix: Option<char>) {
    let owned = super::plain::clean(raw);
    let mut lines: Vec<&str> = owned.lines().filter(|l| !l.trim().is_empty()).collect();
    if tail && lines.len() > MAX_LINES {
        lines = lines.split_off(lines.len() - MAX_LINES);
    } else if lines.len() > MAX_LINES {
        lines.truncate(MAX_LINES);
    }
    for line in lines {
        out.push(PreviewLine::mono(clip_line(line, prefix), prefix.map_or(Tone::Normal, |_| Tone::Add)));
    }
}

fn text_field(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn diff_lines(patch: &str) -> Vec<PreviewLine> {
    let mut lines: Vec<PreviewLine> = Vec::new();
    for line in patch.lines() {
        if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") || line.starts_with("Index:") || line.starts_with("===") {
            continue;
        }
        if let Some(rest) = line.strip_prefix('+') {
            lines.push(PreviewLine::mono(clip_line(rest, Some('+')), Tone::Add));
        } else if let Some(rest) = line.strip_prefix('-') {
            lines.push(PreviewLine::mono(clip_line(rest, Some('-')), Tone::Del));
        }
    }
    if lines.len() > MAX_LINES {
        lines.split_off(lines.len() - MAX_LINES)
    } else {
        lines
    }
}

fn edit_preview(c: &Call) -> Vec<PreviewLine> {
    let input = c.payload.input();
    match c.name {
        "edit" | "multiedit" => {
            let new_text = if c.name == "multiedit" {
                input
                    .get("edits")
                    .and_then(Value::as_array)
                    .and_then(|a| a.iter().rev().find_map(|e| text_field(e, "newString")))
            } else {
                text_field(&input, "newString")
            };
            let old_text = if c.name == "multiedit" {
                input
                    .get("edits")
                    .and_then(Value::as_array)
                    .and_then(|a| a.iter().rev().find_map(|e| text_field(e, "oldString")))
            } else {
                text_field(&input, "oldString")
            };
            let mut out = Vec::new();
            if let Some(text) = new_text.filter(|s| !s.trim().is_empty()) {
                push_tail(&mut out, &text, true, Some('+'));
                for line in &mut out {
                    line.tone = Tone::Add;
                }
            } else if let Some(text) = old_text.filter(|s| !s.trim().is_empty()) {
                push_tail(&mut out, &text, true, Some('-'));
                for line in &mut out {
                    line.tone = Tone::Del;
                }
            }
            out
        }
        "write" => {
            let mut out = Vec::new();
            if let Some(text) = text_field(&input, "content").filter(|s| !s.trim().is_empty()) {
                push_tail(&mut out, &text, true, Some('+'));
                for line in &mut out {
                    line.tone = Tone::Add;
                }
            }
            out
        }
        "patch" | "apply_patch" => {
            if let Some(file) = c.summary().files().iter().rev().find(|f| f.has_patch)
                && let Some(patch) = c.payload.file_patch(file.raw_index)
                && !patch.is_empty()
            {
                let lines = diff_lines(&patch);
                if !lines.is_empty() {
                    return lines;
                }
            }
            if let Some(patch) = text_field(&input, "patchText").filter(|s| !s.trim().is_empty()) {
                let lines = diff_lines(&patch);
                if !lines.is_empty() {
                    return lines;
                }
                let mut out = Vec::new();
                push_tail(&mut out, &patch, true, None);
                return out;
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn output_preview(c: &Call, tail: bool) -> Vec<PreviewLine> {
    let raw = if tail {
        c.payload.output_suffix(c.status, 2_048)
    } else {
        c.payload.output_prefix(c.status, 2_048)
    };
    let Some(raw) = raw else { return Vec::new() };
    let mut out = Vec::new();
    push_tail(&mut out, &raw, tail, None);
    out
}

fn shell_preview<S: TimelineHost>(s: &S, c: &Call) -> Vec<PreviewLine> {
    let live = super::console::current_output(s, c);
    if !live.is_empty() {
        let mut out = Vec::new();
        push_tail(&mut out, &live, true, None);
        if !out.is_empty() {
            return out;
        }
    }
    output_preview(c, true)
}

fn status_line<S: TimelineHost>(s: &S, session: &str, c: &Call, live: bool) -> Option<PreviewLine> {
    let active = live && matches!(c.status, ToolStatus::Pending | ToolStatus::Running);
    if !active {
        return None;
    }
    if s.session_waiting(session).is_some() {
        return Some(PreviewLine::status(t!("rune.athelia.execution.waiting").to_owned()));
    }
    let title = crate::turns::tool_title(c.name);
    Some(PreviewLine::status(format!("{title} · {}", t!("rune.athelia.execution.stage.running"))))
}

fn preview_lines<S: TimelineHost>(s: &S, session: &str, c: &Call, live: bool) -> Vec<PreviewLine> {
    let mut lines = match c.name {
        "shell" | "bash" | "execute" => shell_preview(s, c),
        "edit" | "multiedit" | "write" | "patch" | "apply_patch" => edit_preview(c),
        "read" | "list" | "glob" | "grep" | "skill" => output_preview(c, false),
        "webfetch" | "websearch" | "subagent" => output_preview(c, true),
        crate::turns::codemode::CODEMODE_SEARCH_TOOL => output_preview(c, false),
        _ => output_preview(c, true),
    };
    if lines.is_empty() {
        // No streaming content is available for this call (e.g. a read while its tool is still
        // running): show only the real tool/status, then the real result once it arrives.
        if let Some(status) = status_line(s, session, c, live) {
            lines.push(status);
        }
    }
    lines.truncate(MAX_LINES);
    lines
}

/// Whether this call currently has real preview content to show (status line while active, or a
/// bounded real snippet/result). Used so an auto-opened group never flashes open with nothing in it.
pub fn has_content<S: TimelineHost>(s: &S, session: &str, c: &Call, live: bool) -> bool {
    // Media tools draw their own progress/player cards and never an inline text preview.
    if super::media::media_tool(c.name).is_some() {
        return false;
    }
    // An active call always has at least its truthful status line; only terminal calls need to
    // inspect real output/input to decide whether a lingering preview would show anything.
    if live && matches!(c.status, ToolStatus::Pending | ToolStatus::Running) {
        return true;
    }
    !preview_lines(s, session, c, live).is_empty()
}

/// Builds the transient preview body for a visible call, or `None` when there is nothing real to
/// show. Pure view: does not mutate tool state or take focus.
pub fn view<S: TimelineHost>(s: &S, p: &Pal, session: &str, c: &Call, live: bool) -> Option<El> {
    let lines = preview_lines(s, session, c, live);
    if lines.is_empty() {
        return None;
    }
    let mut body = col()
        .key("inline-preview")
        .w_full()
        .pl(10.0)
        .pt(4.0)
        .pb(2.0)
        .gap(1.0)
        .border_sides([0.0, 0.0, 0.0, 1.0], p.border_muted);
    for (i, line) in lines.into_iter().enumerate() {
        let color = match line.tone {
            Tone::Normal => p.muted,
            Tone::Status => p.faint,
            Tone::Add => p.diff_add,
            Tone::Del => p.diff_del,
        };
        let font = if line.status { STATUS_FONT } else { PREVIEW_FONT };
        let row_el = row()
            .key(format!("preview-line-{i}"))
            .w_full()
            .min_h(18.0)
            .center_y()
            .child(
                readable(p, text(line.text).font(font).color(color).truncate_fade())
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            );
        body = body.child(row_el);
    }
    Some(body)
}

// ---------------------------------------------------------------------------------------------
// Redaction

fn is_sensitive_key(segment: &str) -> bool {
    let key = segment.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
    let key = key.trim_start_matches('-').to_ascii_lowercase();
    if matches!(
        key.as_str(),
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "set-cookie"
            | "token"
            | "access_token"
            | "refresh_token"
            | "id_token"
            | "password"
            | "passwd"
            | "secret"
            | "client_secret"
            | "api_key"
            | "apikey"
            | "api-key"
            | "x-api-key"
            | "private_key"
    ) {
        return true;
    }
    // Common provider/environment names (e.g. GITHUB_TOKEN, STRIPE_SECRET_KEY,
    // OPENAI_API_KEY, DB_PASSWORD, X-GOOG-API-KEY) are secret-bearing by suffix.
    [
        "_token",
        "-token",
        "_secret",
        "-secret",
        "_password",
        "-password",
        "_passwd",
        "_api_key",
        "_api-key",
        "-api-key",
        "_apikey",
        "_private_key",
        "_access_key",
        "_access_key_id",
        "_secret_access_key",
        "_session_token",
        "_client_secret",
    ]
    .iter()
    .any(|suffix| key.ends_with(*suffix))
}

fn is_sensitive_prefix(token: &str) -> bool {
    let token = token.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    token.len() >= 8
        && (token.starts_with("sk-")
            || token.starts_with("sk_")
            || token.starts_with("ghp_")
            || token.starts_with("gho_")
            || token.starts_with("github_pat_")
            || token.starts_with("AKIA")
            || token.starts_with("AIza")
            || token.starts_with("xoxb-")
            || token.starts_with("xoxp-")
            || token.starts_with("eyJ"))
}

fn redact_rest_of_line(out: &mut String, rest: &str) {
    let handled = if rest.trim_start().to_ascii_lowercase().starts_with("bearer ") { true } else { !rest.trim().is_empty() };
    if handled {
        out.push_str("[redacted]");
    }
}

pub fn redact_line(line: &str) -> String {
    // First pass: key/value credentials and bearer tokens.
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut copy_from = 0usize;
    let lower = line.to_ascii_lowercase();
    while i < bytes.len() {
        if !line.is_char_boundary(i) {
            i += 1;
            continue;
        }
        // Word/token prefixes (sk-..., ghp_..., Bearer <token>, etc.)
        if i == 0 || !bytes[i - 1].is_ascii_alphanumeric() {
            if lower[i..].starts_with("bearer ") {
                out.push_str(&line[copy_from..i]);
                out.push_str("Bearer [redacted]");
                i += 7;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'"' && bytes[i] != b'\'' && bytes[i] != b',' && bytes[i] != b';' {
                    i += 1;
                }
                copy_from = i;
                continue;
            }
            let token_end = bytes[i..]
                .iter()
                .position(|b| b.is_ascii_whitespace() || matches!(*b, b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}'))
                .map_or(bytes.len(), |n| i + n);
            let token = &line[i..token_end];
            if is_sensitive_prefix(token) {
                out.push_str(&line[copy_from..i]);
                out.push_str("[redacted]");
                i = token_end;
                copy_from = i;
                continue;
            }
        }
        // key=value / key: value (quoted or bare; quotes around a JSON key or value are skipped)
        if matches!(bytes[i], b'=' | b':') {
            let start = line[..i].rfind(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | '[' | '{')).map_or(0, |p| p + line[p..].chars().next().map_or(1, char::len_utf8));
            let key_seg = &line[start..i];
            if is_sensitive_key(key_seg) {
                let key = key_seg.trim().to_ascii_lowercase();
                out.push_str(&line[copy_from..i + 1]);
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] == b' ' { j += 1; }
                out.push_str(&line[i + 1..j]);
                let rest_start = j;
                if matches!(key.as_str(), "authorization" | "proxy-authorization" | "cookie" | "set-cookie") {
                    redact_rest_of_line(&mut out, &line[rest_start..]);
                    copy_from = line.len();
                    break;
                }
                if lower[rest_start..].starts_with("bearer ") {
                    out.push_str("Bearer [redacted]");
                    j = rest_start + 7;
                    while j < bytes.len() && !bytes[j].is_ascii_whitespace() && !matches!(bytes[j], b',' | b';' | b'&' | b'"' | b'\'') { j += 1; }
                } else if rest_start < bytes.len() && matches!(bytes[rest_start], b'"' | b'\'') {
                    // Quoted value: redact through the matching closing quote (or line end).
                    let quote = bytes[rest_start];
                    let mut k = rest_start + 1;
                    while k < bytes.len() && bytes[k] != quote { k += 1; }
                    if k < bytes.len() { k += 1; }
                    if k > rest_start + 1 { out.push_str("[redacted]"); } else { out.push_str(&line[rest_start..k]); }
                    j = k;
                } else {
                    while j < bytes.len() && !bytes[j].is_ascii_whitespace() && !matches!(bytes[j], b',' | b';' | b'&' | b'"' | b'\'' | b')' | b']' | b'}') { j += 1; }
                    if j > rest_start { out.push_str("[redacted]"); } else { out.push_str(&line[rest_start..j]); }
                }
                i = j;
                copy_from = j;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&line[copy_from..]);
    out
}
