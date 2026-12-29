//! Turn model and local projections for the execution strip (real transcript/tool state only).

use opencode_i18n::t;
use opencode_kit::model::{Message, Part, ToolPart, ToolStatus, Transcript};
use opencode_ui::focus::FocusExt;

use super::*;

#[derive(Clone, Debug)]
pub(super) struct FollowTarget {
    pub(super) op: String,
    pub(super) path: String,
    pub(super) lines: Option<(u32, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum StageKind {
    Read,
    Edit,
    Shell,
}

pub(super) struct Op {
    pub(super) label: String,
    pub(super) status: ToolStatus,
    pub(super) start: Option<i64>,
    pub(super) end: Option<i64>,
    step_completed: Option<i64>,
    pub(super) follow: Option<FollowTarget>,
    pub(super) tool: ToolPart,
}

pub(super) struct TurnView {
    pub(super) state: ExecState,
    pub(super) title: String,
    /// Stable identity of the displayed turn (`Message::User.id`). An open preview is bound to
    /// this so a new turn can never inherit a stale open detail from the previous one.
    pub(super) turn_id: String,
    /// Bounded tail of the latest turn's operations; `total_ops` keeps the honest total count.
    pub(super) ops: Vec<Op>,
    pub(super) total_ops: usize,
    /// Dropped operations outside the visible tail that failed or remained active, so the UI can
    /// keep older failures/waiting work truthful and point to the full transcript.
    pub(super) omitted_failed: usize,
    pub(super) omitted_active: usize,
    pub(super) elapsed_ms: Option<i64>,
    pub(super) check: Option<super::check_summary::CheckSummary>,
}

/// Keep only the latest operations for rendering while still reporting the true turn count.
const MAX_TURN_OPS: usize = 64;

pub(super) fn shorten(text: &str, max_chars: usize) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return String::new();
    }
    if line.chars().count() <= max_chars {
        return line.to_owned();
    }
    let mut out: String = line.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub(super) fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub(super) fn status_key(status: &ToolStatus) -> &'static str {
    match status {
        ToolStatus::Pending => "pending",
        ToolStatus::Running => "running",
        ToolStatus::Completed => "completed",
        ToolStatus::Error => "error",
    }
}

pub(super) fn op_stage_kind(tool: &ToolPart) -> Option<StageKind> {
    match tool.name.as_str() {
        "read" => Some(StageKind::Read),
        "edit" | "write" | "multiedit" | "patch" | "apply_patch" => Some(StageKind::Edit),
        "shell" | "bash" => Some(StageKind::Shell),
        _ => None,
    }
}

pub(super) fn tool_operation(tool: &ToolPart, awaiting_approval: bool) -> String {
    let name = tool.name.as_str();
    let raw_title = tool.title();
    let target = if raw_title.trim().is_empty() {
        shorten(name, 22)
    } else {
        shorten(&raw_title, 22)
    };
    let active = !matches!(tool.status, ToolStatus::Completed | ToolStatus::Error);
    match name {
        "read" => {
            if active {
                t!("rune.athelia.execution.proposed_read", target = target)
            } else {
                t!("rune.athelia.execution.read", target = target)
            }
        }
        "grep" | "glob" => {
            if active {
                t!("rune.athelia.execution.searching", target = target)
            } else {
                t!("rune.athelia.execution.search", target = target)
            }
        }
        "edit" | "write" | "multiedit" | "patch" | "apply_patch" | "notebook_edit" => {
            match tool.status {
                ToolStatus::Completed => t!("rune.athelia.execution.edited", target = target),
                ToolStatus::Error => t!("rune.athelia.execution.edit_failed", target = target),
                _ => t!("rune.athelia.execution.proposed_edit", target = target),
            }
        }
        "shell" | "bash" => {
            let summary = tool.payload.summary();
            let failed = tool.status == ToolStatus::Error
                || summary.timeout
                || summary.interrupted
                || summary.exit().is_some_and(|code| code != 0)
                || matches!(summary.meta_status(), Some("timeout" | "killed"))
                || summary.error().is_some();
            match tool.status {
                ToolStatus::Completed if !failed => {
                    t!("rune.athelia.execution.ran", target = target)
                }
                ToolStatus::Completed | ToolStatus::Error => {
                    t!("rune.athelia.execution.command_failed", target = target)
                }
                // A shell request held by a permission prompt has not started executing yet.
                _ if awaiting_approval => {
                    t!("rune.athelia.execution.awaiting_approval", target = target)
                }
                _ => t!("rune.athelia.execution.running_command", target = target),
            }
        }
        "task" | "subagent" => t!("rune.athelia.execution.started", target = target),
        "webfetch" => t!("rune.athelia.execution.fetched", target = target),
        _ => {
            let tool_name = opencode_kit::model::capitalize(name);
            t!(
                "rune.athelia.execution.tool",
                tool = tool_name,
                target = target
            )
        }
    }
}

pub(super) fn follow_target(tool: &ToolPart, directory: &str) -> Option<FollowTarget> {
    let name = tool.name.as_str();
    if !matches!(name, "read" | "write" | "edit" | "multiedit") {
        return None;
    }
    let summary = tool.payload.summary();
    let raw = summary.input.raw_file_or_path()?;
    let path = crate::tool_open::relative(raw, directory)?;
    // Reads without an explicit offset still have a file target (their preview opens from the
    // top); only the jump range stays absent. Never drop the whole target on a missing offset.
    let lines = if name == "read" {
        summary.input.offset().map(|offset| {
            let start = offset.max(1) as u32;
            let limit = summary.input.limit().unwrap_or(1).max(1) as u32;
            (start, start.saturating_add(limit - 1))
        })
    } else {
        None
    };
    Some(FollowTarget {
        op: tool.id.to_string(),
        path,
        lines,
    })
}

pub(super) fn open_follow(s: &mut App, session: &str, target: &FollowTarget, tx: &mut Tx) {
    // Existing files-panel infrastructure: it preserves an already-open buffer/unsaved edits,
    // keeps the conversation's focus (steal_focus=false) and does not scroll the conversation.
    s.open_workspace_file_for_session(session, &target.path, false, target.lines, false, tx);
}

pub(super) fn turn_transcript<'a>(s: &'a App, session: &str) -> Option<&'a Transcript> {
    // Tracked read: the execution strip region subscribes to transcript updates so tool status
    // transitions (Pending -> Running -> Completed/Error) repaint immediately.
    s.transcripts.get(session)
}

/// Cheap indicator for layout space: does the latest turn contain any real tool operation?
/// Does not clone tool records or compute summaries, so `inset` can reserve the rail height
/// without duplicating the overlay's projection work.
pub(super) fn has_live_ops(s: &App, session: &str) -> bool {
    let Some(t) = turn_transcript(s, session) else {
        return false;
    };
    let Some(start) = t
        .messages
        .iter()
        .rposition(|m| matches!(m, Message::User { .. }))
    else {
        return false;
    };
    t.messages[start + 1..].iter().any(|m| match m {
        Message::Assistant(a) => a
            .parts
            .iter()
            .any(|part| matches!(part, Part::Tool(_))),
        _ => false,
    })
}

/// Whether the latest turn of `session` contains something the strip should show.
pub(in crate::shell::view) fn reserves(s: &App, session: &str) -> bool {
    let Some(t) = turn_transcript(s, session) else {
        return false;
    };
    let Some(start) = t
        .messages
        .iter()
        .rposition(|m| matches!(m, Message::User { .. }))
    else {
        return false;
    };
    // Show the strip immediately during an active turn (model processing before its first tool)
    // and keep it as a completed summary when the turn produced real tool operations.
    if s.family_requests(session).0.is_some()
        || s.session_busy(session)
        || s.session_executing(session)
    {
        return true;
    }
    t.messages[start + 1..].iter().any(|m| match m {
        Message::Assistant(a) => a.parts.iter().any(|part| matches!(part, Part::Tool(_))),
        _ => false,
    })
}

fn turn_state(
    attention: bool,
    has_running: bool,
    busy: bool,
    last_is_pending: bool,
    last_open: bool,
    last_error: bool,
    turn_end: Option<i64>,
) -> ExecState {
    if attention {
        ExecState::Waiting
    } else if has_running || (busy && last_is_pending) {
        ExecState::Executing
    } else if busy {
        ExecState::Processing
    } else if last_error {
        ExecState::Failed
    } else if !last_open || turn_end.is_some() {
        ExecState::Completed
    } else {
        ExecState::Processing
    }
}

pub(super) fn build_turn(s: &App, session: &str) -> Option<TurnView> {
    let t = turn_transcript(s, session)?;
    let start = t
        .messages
        .iter()
        .rposition(|m| matches!(m, Message::User { .. }))?;
    let Message::User { id, .. } = &t.messages[start] else { return None };
    let turn_id = id.as_str();
    let user_start = opencode_kit::model::user_created(turn_id);
    let directory = s
        .session_untracked(session)
        .map(|i| i.directory.as_str())
        .unwrap_or("")
        .to_owned();
    let mut raw: Vec<Op> = Vec::with_capacity(MAX_TURN_OPS.min(8));
    let mut total_ops = 0usize;
    let mut omitted_failed = 0usize;
    let mut omitted_active = 0usize;
    let mut has_running = false;
    let mut turn_start: Option<i64> = user_start;
    let mut turn_end: Option<i64> = None;
    let mut last_open = false;
    let mut last_error = false;
    let attention = s.family_requests(session).0.is_some();
    for msg in &t.messages[start + 1..] {
        let Message::Assistant(a) = msg else { continue };
        if a.created > 0 {
            turn_start.get_or_insert(a.created);
        }
        let completed = a.completed.get();
        if let Some(c) = completed {
            turn_end = Some(c);
        }
        last_open = completed.is_none() && !a.has_error();
        last_error = a.has_error();
        for part in a.parts.iter() {
            let Part::Tool(tool) = part else { continue };
            total_ops = total_ops.saturating_add(1);
            if raw.len() == MAX_TURN_OPS {
                let dropped = raw.remove(0);
                if op_failed(&dropped) {
                    omitted_failed = omitted_failed.saturating_add(1);
                }
                if matches!(dropped.status, ToolStatus::Pending | ToolStatus::Running) {
                    omitted_active = omitted_active.saturating_add(1);
                }
            }
            let op_start = tool
                .payload
                .summary()
                .ran()
                .or((a.created > 0).then_some(a.created));
            let pending_op = matches!(tool.status, ToolStatus::Pending | ToolStatus::Running);
            has_running |= tool.status == ToolStatus::Running;
            raw.push(Op {
                label: tool_operation(tool, attention && pending_op),
                status: tool.status.clone(),
                start: op_start,
                end: None,
                step_completed: completed,
                follow: follow_target(tool, &directory),
                tool: (**tool).clone(),
            });
        }
    }
    let busy = s.session_busy(session) || s.session_executing(session);
    let last_is_pending = raw.last().is_some_and(|o| o.status == ToolStatus::Pending);
    let state = turn_state(attention, has_running, busy, last_is_pending, last_open, last_error, turn_end);
    if raw.is_empty() && !state.active() {
        return None;
    }
    for i in 0..raw.len() {
        let next_start = raw.get(i + 1).and_then(|o| o.start);
        let step_completed = raw[i].step_completed;
        raw[i].end = match (raw[i].start, next_start, step_completed) {
            (Some(s), Some(n), _) if n >= s => Some(n),
            (Some(s), _, Some(c)) if c >= s => Some(c),
            _ => None,
        };
    }
    let ops = raw;
    let title = match state {
        ExecState::Waiting => t!("rune.athelia.execution.waiting").to_owned(),
        ExecState::Executing => t!("rune.athelia.execution.executing").to_owned(),
        ExecState::Processing => t!("rune.athelia.execution.processing").to_owned(),
        ExecState::Failed => t!("rune.athelia.execution.failed").to_owned(),
        ExecState::Completed => {
            let duration = turn_start.zip(turn_end).map(|(s, e)| (e - s).max(0));
            match duration {
                Some(ms) if ms >= 100 => t!(
                    "rune.athelia.execution.completed",
                    duration = format_duration(ms)
                ),
                _ => t!("rune.athelia.execution.completed_summary").to_owned(),
            }
        }
        ExecState::Idle => t!("rune.athelia.execution.live").to_owned(),
    };
    // Live elapsed time uses the 1 Hz tracked clock only while work is actually ongoing, keeping
    // an idle/completed strip completely free of timer wakes.
    let live_now = if state.active() {
        Some(s.now_second_ms())
    } else {
        None
    };
    let elapsed_ms = turn_start.and_then(|s| {
        let end = if state.active() {
            live_now
        } else {
            turn_end.or_else(|| ops.iter().rev().find_map(|o| o.end))
        };
        end.map(|e| (e - s).max(0))
    });
    let check = super::check_summary::summarize(session, t);
    Some(TurnView {
        state,
        title,
        turn_id: turn_id.to_owned(),
        ops,
        total_ops,
        omitted_failed,
        omitted_active,
        elapsed_ms,
        check,
    })
}

/// Lightweight memo inputs for the inline live stage. It mirrors `build_turn`'s state and
/// `stage_op` selection without cloning tool records or computing check summaries,
/// so the timeline region stamp does not rebuild the full turn projection on every frame.
pub(super) struct StageMemo {
    pub(super) state_tag: u8,
    pub(super) selected: Option<u64>,
}

struct StageCandidate<'a> {
    total_idx: usize,
    kind: Option<StageKind>,
    status: &'static str,
    tool_id: &'a str,
    tool: &'a ToolPart,
}

pub(super) fn stage_memo(s: &App, session: &str) -> Option<StageMemo> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let t = turn_transcript(s, session)?;
    let start = t
        .messages
        .iter()
        .rposition(|m| matches!(m, Message::User { .. }))?;
    let Message::User { id, .. } = &t.messages[start] else {
        return None;
    };
    if id.trim().is_empty() {
        return None;
    }
    let attention = s.family_requests(session).0.is_some();
    let mut total_ops = 0usize;
    let mut has_running = false;
    let mut last_is_pending = false;
    let mut last_open = false;
    let mut last_error = false;
    let mut turn_end: Option<i64> = None;
    let mut last_pending: Option<StageCandidate<'_>> = None;
    let mut last_completed: Option<StageCandidate<'_>> = None;
    for msg in &t.messages[start + 1..] {
        let Message::Assistant(a) = msg else { continue };
        let completed = a.completed.get();
        if let Some(c) = completed {
            turn_end = Some(c);
        }
        last_open = completed.is_none() && !a.has_error();
        last_error = a.has_error();
        for part in a.parts.iter() {
            let Part::Tool(tool) = part else { continue };
            let candidate = StageCandidate {
                total_idx: total_ops,
                kind: op_stage_kind(tool),
                status: status_key(&tool.status),
                tool_id: tool.id.as_ref(),
                tool: &**tool,
            };
            total_ops = total_ops.saturating_add(1);
            has_running |= tool.status == ToolStatus::Running;
            last_is_pending = tool.status == ToolStatus::Pending;
            if matches!(tool.status, ToolStatus::Pending | ToolStatus::Running) {
                last_pending = Some(candidate);
            } else if tool.status == ToolStatus::Completed && candidate.kind.is_some() {
                last_completed = Some(candidate);
            }
        }
    }
    let busy = s.session_busy(session) || s.session_executing(session);
    let state = turn_state(
        attention,
        has_running,
        busy,
        last_is_pending,
        last_open,
        last_error,
        turn_end,
    );
    let active = matches!(
        state,
        ExecState::Processing | ExecState::Executing | ExecState::Waiting
    );
    let offset = total_ops.saturating_sub(MAX_TURN_OPS);
    let selected = if active {
        match last_pending.filter(|c| c.total_idx >= offset) {
            Some(candidate) => match candidate.kind {
                Some(StageKind::Read) | None => None,
                Some(_) => Some(candidate),
            },
            None => last_completed.filter(|c| c.total_idx >= offset),
        }
    } else {
        None
    };
    let selected = selected.and_then(|candidate| {
        let idx = candidate.total_idx.checked_sub(offset)?;
        let mut h = DefaultHasher::new();
        (
            idx,
            candidate.tool_id,
            candidate.status,
            candidate.tool.payload.summary().metadata_hash,
            candidate.kind,
        )
            .hash(&mut h);
        Some(h.finish())
    });
    let state_tag = match state {
        ExecState::Idle => 0u8,
        ExecState::Processing => 1,
        ExecState::Executing => 2,
        ExecState::Waiting => 3,
        ExecState::Completed => 4,
        ExecState::Failed => 5,
    };
    Some(StageMemo { state_tag, selected })
}

pub(super) fn format_duration(ms: i64) -> String {
    let ms = ms.max(0);
    if ms < 10_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else if ms < 60_000 {
        format!("{}s", (ms as f64 / 1000.0).round() as i64)
    } else {
        format!("{}m {}s", ms / 60_000, (ms % 60_000) / 1000)
    }
}

fn shell_failure(tool: &ToolPart) -> bool {
    let summary = tool.payload.summary();
    summary.timeout
        || summary.interrupted
        || summary.exit().is_some_and(|code| code != 0)
        || matches!(summary.meta_status(), Some("timeout" | "killed"))
        || summary.error().is_some()
}

fn op_failed(op: &Op) -> bool {
    matches!(op.status, ToolStatus::Error)
        || op.tool.payload.summary().error().is_some()
        || (op_stage_kind(&op.tool) == Some(StageKind::Shell) && shell_failure(&op.tool))
}

pub(super) fn op_mark(p: &Pal, op: &Op, active: bool) -> El {
    if op_failed(op) {
        return icon(&ic::WARNING, 11.0).color(p.warning).shrink();
    }
    // A completed shell call without a reported exit code is unknown, never success.
    if op_stage_kind(&op.tool) == Some(StageKind::Shell) && op.status == ToolStatus::Completed {
        let summary = op.tool.payload.summary();
        return if summary.exit().is_some() {
            icon(&ic::CHECK, 11.0)
                .color(if active { p.accent } else { p.icon_muted })
                .shrink()
        } else {
            el().key("dot")
                .size(5.0, 5.0)
                .radius(2.5)
                .border(1.25, p.icon_muted)
                .shrink()
        };
    }
    match op.status {
        ToolStatus::Completed => icon(&ic::CHECK, 11.0)
            .color(if active { p.accent } else { p.icon_muted })
            .shrink(),
        ToolStatus::Running => el()
            .key("dot")
            .size(5.0, 5.0)
            .radius(2.5)
            .fill(p.accent)
            .shrink(),
        ToolStatus::Pending => el()
            .key("dot")
            .size(5.0, 5.0)
            .radius(2.5)
            .border(1.25, if active { p.warning } else { p.icon_muted })
            .shrink(),
        ToolStatus::Error => icon(&ic::WARNING, 11.0).color(p.warning).shrink(),
    }
}

pub(super) fn op_chip(p: &Pal, session: &str, op: &Op, index: usize, highlight: bool) -> El {
    let ink = if highlight {
        p.text
    } else if op.status == ToolStatus::Error {
        p.warning
    } else {
        p.muted
    };
    let duration = op
        .start
        .zip(op.end)
        .map(|(s, e)| e - s)
        .filter(|ms| *ms >= 50)
        .map(format_duration);
    let mut chip = row()
        .key(format!("exec-op-{index}"))
        .gap(5.0)
        .center_y()
        .shrink()
        .min_w(0.0);
    if let Some(target) = &op.follow {
        let sid = session.to_owned();
        let target = target.clone();
        chip = chip
            .role("button")
            .label(op.label.clone())
            .help(t!(
                "rune.athelia.execution.open_evidence",
                target = target.path.clone()
            ))
            .focusable(true)
            .h(20.0)
            .px(3.0)
            .radius(4.0)
            .focus_inset(p)
            .hover(p.hover)
            .press(p.pressed)
            .on_press(move |s: &mut App, tx: &mut Tx| open_follow(s, &sid, &target, tx));
    }
    chip = chip.child(op_mark(p, op, highlight)).child(
        text(op.label.clone())
            .font(if highlight { OP_ACTIVE } else { OP_FONT })
            .color(ink)
            .truncate(),
    );
    chip.children(duration.map(|d| text(d).font(META).color(p.faint).shrink()))
}

pub(super) fn control_button(
    p: &Pal,
    key: &str,
    glyph: &'static Icon,
    label: String,
    help: String,
    active: bool,
) -> El {
    let mut button = row()
        .key(key)
        .role("button")
        .label(label)
        .help(help)
        .focusable(true)
        .h(24.0)
        .px(5.0)
        .center_y()
        .radius(6.0)
        .hover_motion(INSTANT, INSTANT)
        .focus_inset(p)
        .child(icon(glyph, 14.0).color(if active { p.accent } else { p.icon_muted }));
    if active {
        button = button.fill(p.layer2);
    } else {
        button = button.hover(p.hover).press(p.pressed);
    }
    button
}

pub(super) fn follow_button(p: &Pal, following: bool) -> El {
    let label = if following {
        t!("rune.athelia.execution.following").to_owned()
    } else {
        t!("rune.athelia.execution.follow").to_owned()
    };
    let mut button = row()
        .key("exec-follow")
        .role("button")
        .label(label.clone())
        .help(t!("rune.athelia.execution.follow_help"))
        .focusable(true)
        .h(24.0)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .radius(6.0)
        .hover_motion(INSTANT, INSTANT)
        .focus_inset(p)
        .child(el().size(5.0, 5.0).radius(2.5).fill(if following {
            p.accent
        } else {
            p.icon_faint
        }))
        .child(
            text(label)
                .font(META)
                .color(if following { p.accent } else { p.muted }),
        )
        .on_press(|s: &mut App, tx: &mut Tx| toggle_follow(s, tx));
    if following {
        button = button.fill(p.layer2);
    } else {
        button = button.hover(p.hover).press(p.pressed);
    }
    button
}

pub(super) fn controls(s: &App, p: &Pal) -> El {
    let vis = *s.kernel.slots.get(&super::VISIBILITY);
    let (following, pinned, history) = (vis.follow, vis.pinned, vis.history);
    let mut c = row().key("exec-controls").gap(3.0).center_y().shrink();
    c = c.child(
        control_button(
            p,
            "exec-live",
            &ic::OUTLINE_EYE,
            t!("rune.athelia.execution.hide").to_owned(),
            t!("rune.athelia.execution.hide_help").to_owned(),
            true,
        )
        .on_press(|s: &mut App, tx: &mut Tx| toggle_live(s, tx)),
    );
    c = c.child(follow_button(p, following));
    if following {
        c = c.child(
            control_button(
                p,
                "exec-pin",
                &ic::LOCK,
                t!("rune.athelia.execution.pin").to_owned(),
                if pinned {
                    t!("rune.athelia.execution.unpin_help").to_owned()
                } else {
                    t!("rune.athelia.execution.pin_help").to_owned()
                },
                pinned,
            )
            .on_press(|s: &mut App, tx: &mut Tx| toggle_pin(s, tx)),
        );
        c = c.child(
            control_button(
                p,
                "exec-return",
                &ic::ARROW_LEFT,
                t!("rune.athelia.execution.conversation").to_owned(),
                t!("rune.athelia.execution.conversation_help").to_owned(),
                false,
            )
            .on_press(|s: &mut App, tx: &mut Tx| return_to_conversation(s, tx)),
        );
    }
    c.child(
        control_button(
            p,
            "exec-history",
            &ic::BULLET_LIST,
            t!("rune.athelia.execution.history").to_owned(),
            if history {
                t!("rune.athelia.execution.history_close").to_owned()
            } else {
                t!("rune.athelia.execution.history_open").to_owned()
            },
            history,
        )
        .on_press(|s: &mut App, tx: &mut Tx| toggle_history(s, tx)),
    )
}

pub(super) fn latest_follow(view: &TurnView) -> Option<FollowTarget> {
    view.ops.iter().rev().find_map(|op| match op.status {
        ToolStatus::Running | ToolStatus::Completed => op.follow.clone(),
        _ => None,
    })
}

/// The operation whose real artifact the live stage should show right now.
///
/// While an operation is active it drives the stage (edits and shell commands open at once; a
/// read opens when its reading is done). Between operations the last completed stageable result
/// stays visible while the turn is still running, and the stage closes as soon as the turn
/// settles. No timers or fabricated dwell times are involved.
pub(super) fn stage_op(view: &TurnView) -> Option<(usize, &Op, StageKind)> {
    if !matches!(
        view.state,
        ExecState::Processing | ExecState::Executing | ExecState::Waiting
    ) {
        return None;
    }
    if let Some((idx, op)) = view
        .ops
        .iter()
        .enumerate()
        .rev()
        .find(|(_, o)| matches!(o.status, ToolStatus::Pending | ToolStatus::Running))
    {
        let kind = op_stage_kind(&op.tool)?;
        // A read's file preview opens once the reading is done; while it runs the stage closes.
        if kind == StageKind::Read {
            return None;
        }
        return Some((idx, op, kind));
    }
    let (idx, op) = view
        .ops
        .iter()
        .enumerate()
        .rev()
        .find(|(_, o)| o.status == ToolStatus::Completed && op_stage_kind(&o.tool).is_some())?;
    Some((idx, op, op_stage_kind(&op.tool)?))
}


