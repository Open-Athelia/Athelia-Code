//! Live activity timeline over the current turn's real execution state.
//!
//! Steps are derived only from actual transcript tool parts and run state: Thinking (neutral
//! status + real elapsed time, never private reasoning), Opening/Reading/Editing a file, Running
//! commands, Checking results, and Done. Active/failed work auto-expands inline with a bounded
//! redacted snippet; completed successful steps collapse to compact individually reopenable rows
//! with truthful status and measured duration. Manual open/pin and dismissal overrides live in the
//! explicit [`super::activity_preview`] state machine, and no timers or placeholder progress are
//! invented. Fast tool calls that never produced streamable content stay compact from the start,
//! so they do not flash a card open and shut.

use crate::files::FilesHost as _;
use session_view::TimelineHost as _;
use opencode_i18n::t;
use opencode_kit::model::ToolStatus;
use opencode_ui::focus::FocusExt;
use rune::{El, Spring, TextStyle, Tx, col, icon, row, spacer, text};
use rune_theme_opencode::icons as ic;

use crate::palette::Pal;
use super::*;

/// Inline live timeline keeps the latest steps plus the active/Thinking step in view.
const INLINE_STEPS: usize = 4;
const TIMELINE_MAX_W: f32 = 720.0;
const TIMELINE_ROW_H: f32 = 28.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StepPhase {
    Thinking,
    Active,
    Waiting,
    Done,
    Failed,
    Cancelled,
}

impl StepPhase {
    fn live(self) -> bool {
        matches!(self, Self::Active | Self::Waiting | Self::Thinking)
    }
}

pub(super) struct TimelineStep {
    pub(super) key: String,
    pub(super) label: String,
    pub(super) phase: StepPhase,
    pub(super) duration_ms: Option<i64>,
    pub(super) op_index: Option<usize>,
}

fn op_phase(op: &Op, waiting: bool) -> StepPhase {
    match op.status {
        ToolStatus::Pending | ToolStatus::Running => {
            if waiting {
                StepPhase::Waiting
            } else {
                StepPhase::Active
            }
        }
        _ => {
            if op_cancelled(op) {
                StepPhase::Cancelled
            } else if op_failed(op) {
                StepPhase::Failed
            } else {
                StepPhase::Done
            }
        }
    }
}

/// Projects the current turn into ordered lifecycle steps, interleaving Thinking when the model
/// is actually processing between tool calls. No reasoning text is read.
pub(super) fn build_steps(view: &TurnView) -> Vec<TimelineStep> {
    let waiting = view.state == ExecState::Waiting;
    let mut steps = Vec::with_capacity(view.ops.len() + 2);
    let mut active_tool = false;
    let mut saw_command_or_edit = false;
    for (idx, op) in view.ops.iter().enumerate() {
        let phase = op_phase(op, waiting);
        active_tool |= matches!(phase, StepPhase::Active | StepPhase::Waiting);
        saw_command_or_edit |= matches!(op_stage_kind(&op.tool), Some(StageKind::Shell | StageKind::Edit));
        let duration_ms = if matches!(phase, StepPhase::Active | StepPhase::Waiting) {
            op.start
                .zip(view.live_now_ms)
                .map(|(start, now)| (now - start).max(0))
        } else {
            op.start
                .zip(op.end)
                .map(|(start, end)| (end - start).max(0))
        };
        let tool_key = if op.tool.id.is_empty() {
            format!("tool:anon:{idx}")
        } else {
            format!("tool:{}", op.tool.id)
        };
        steps.push(TimelineStep {
            key: tool_key,
            label: op.label.clone(),
            phase,
            duration_ms,
            op_index: Some(idx),
        });
    }
    if view.state.active() && !active_tool {
        let last = view.ops.last();
        let start = last
            .and_then(|op| op.end)
            .or_else(|| last.and_then(|op| op.start))
            .or(view.turn_start);
        let duration_ms = start
            .zip(view.live_now_ms)
            .map(|(start, now)| (now - start).max(0));
        let label = if saw_command_or_edit {
            t!("rune.athelia.execution.checking_results").to_owned()
        } else {
            t!("ui.sessionTurn.status.thinking").to_owned()
        };
        steps.push(TimelineStep {
            key: format!("thinking:{}:{}", view.ops.len(), start.unwrap_or(0)),
            label,
            phase: StepPhase::Thinking,
            duration_ms,
            op_index: None,
        });
    }
    if view.state == ExecState::Completed && !view.ops.is_empty() {
        steps.push(TimelineStep {
            key: format!("done:{}", view.turn_id),
            label: t!("rune.athelia.execution.stage.done").to_owned(),
            phase: StepPhase::Done,
            duration_ms: view.elapsed_ms,
            op_index: None,
        });
    }
    steps
}

/// Whether a step has real content worth auto-expanding inline. Completed successes never
/// auto-open; errors do; active steps open only once they actually have evidence to show. Edits
/// open immediately while awaiting approval, or once a real running edit has exceeded a short
/// dwell, so a tool call that flips pending -> completed in a flash never opens and collapses.
pub(super) fn auto_open(s: &App, view: &TurnView, step: &TimelineStep) -> bool {
    const FLICKER_GUARD_MS: i64 = 180;
    if step.phase == StepPhase::Failed {
        return true;
    }
    if !matches!(step.phase, StepPhase::Active | StepPhase::Waiting) {
        return false;
    }
    let Some(idx) = step.op_index else {
        return false;
    };
    let Some(op) = view.ops.get(idx) else {
        return false;
    };
    let dwell_ok = op
        .start
        .is_none_or(|start| s.now_ms_untracked().saturating_sub(start) >= FLICKER_GUARD_MS);
    match op_stage_kind(&op.tool) {
        Some(StageKind::Edit) if step.phase == StepPhase::Waiting => true,
        Some(StageKind::Edit) => op.status == ToolStatus::Running && dwell_ok,
        Some(StageKind::Shell) => op.tool.payload.output_len(&op.status) > 0 && dwell_ok,
        Some(StageKind::Read) => op.tool.payload.output_len(&op.status) > 0 && dwell_ok,
        None => op.tool.payload.output_len(&op.status) > 0 && dwell_ok,
    }
}

fn fold_transition(reduced: bool) -> rune::Transition {
    if reduced {
        return rune::Transition::none();
    }
    let spring = Spring::new(0.20, 0.0);
    let mut t = rune::Transition::reveal(rune::Edge::Top)
        .springs(rune::SpringPair::new(spring, Spring::new(0.16, 0.0)));
    let wipe = Some(rune::Reveal {
        edge: rune::Edge::Top,
        feather: 10.0,
    });
    (t.insertion.reveal, t.removal.reveal) = (wipe, wipe);
    t.combined(rune::Transition::opacity())
}

fn status_text(p: &Pal, phase: StepPhase) -> Option<(String, rune::Color)> {
    match phase {
        StepPhase::Active => Some((t!("rune.athelia.execution.stage.running").to_owned(), p.accent)),
        StepPhase::Waiting => Some((
            t!("rune.athelia.execution.stage.awaiting_approval").to_owned(),
            p.warning,
        )),
        StepPhase::Done => Some((t!("rune.athelia.execution.stage.done").to_owned(), p.success)),
        StepPhase::Failed => Some((t!("rune.athelia.execution.stage.failed").to_owned(), p.warning)),
        StepPhase::Cancelled => Some((t!("ui.timeline.shell.stopped").to_owned(), p.muted)),
        StepPhase::Thinking => None,
    }
}

fn step_mark(p: &Pal, view: &TurnView, step: &TimelineStep, open: bool) -> El {
    if let Some(idx) = step.op_index
        && let Some(op) = view.ops.get(idx)
    {
        return op_mark(p, op, open);
    }
    match step.phase {
        StepPhase::Thinking => el()
            .key("dot")
            .size(5.0, 5.0)
            .radius(2.5)
            .fill(p.accent)
            .shrink(),
        StepPhase::Done => icon(&ic::CHECK, 11.0).color(p.success).shrink(),
        StepPhase::Failed => icon(&ic::WARNING, 11.0).color(p.warning).shrink(),
        StepPhase::Cancelled => icon(&ic::CLOSE, 11.0).color(p.muted).shrink(),
        StepPhase::Active | StepPhase::Waiting => el()
            .key("dot")
            .size(5.0, 5.0)
            .radius(2.5)
            .fill(p.accent)
            .shrink(),
    }
}

fn detail_with_load(session: &str, op: &Op, kind: StageKind, el: El) -> El {
    let Some((key, path, force, ensure)) = stage_request(session, op, kind) else {
        return el;
    };
    let sid = session.to_owned();
    el.on_layout_tx(move |s: &mut App, _rect, _tx: &mut Tx| {
        let already = s
            .kernel
            .slots
            .untracked(&super::FOLLOW)
            .stage
            .iter()
            .any(|seen| seen == &key);
        if !already {
            let follow = s.kernel.slots.get_mut(&super::FOLLOW);
            if follow.stage.len() >= 32 {
                follow.stage.remove(0);
            }
            follow.stage.push(key.clone());
            if force {
                crate::files::read_file(s, &sid, &path, true);
            } else if ensure {
                s.ensure_file_loaded(&sid, &path);
            }
        }
    })
}

fn step_detail(
    s: &App,
    p: &Pal,
    session: &str,
    view: &TurnView,
    step: &TimelineStep,
    scope: &str,
) -> Option<El> {
    let idx = step.op_index?;
    let op = view.ops.get(idx)?;
    let waiting = view.state == ExecState::Waiting;
    let kind = op_stage_kind(&op.tool);
    let mut card = super::activity_preview::preview_detail(s, p, session, op, waiting);
    if let Some(kind) = kind {
        card = detail_with_load(session, op, kind, card);
    }
    let reduced = session_view::TimelineHost::reduced_motion(s);
    let mut block = col()
        .key(format!("{scope}-detail-{}", step.key))
        .w_full()
        .pt(4.0)
        .pb(2.0)
        .gap(4.0)
        .transition(fold_transition(reduced));
    if let Some(target) = &op.follow {
        let sid = session.to_owned();
        let target = target.clone();
        block = block.child(
            row()
                .key("exec-activity-open-row")
                .w_full()
                .center_y()
                .gap(6.0)
                .child(spacer())
                .child(
                    control_button(
                        p,
                        "exec-activity-open-file",
                        &ic::OUTLINE_ARROW_UP_RIGHT,
                        t!("rune.athelia.execution.activity_open_file").to_owned(),
                        t!("rune.athelia.execution.activity_open_file_help", target = target.path.clone()),
                        false,
                    )
                    .on_press(move |s: &mut App, tx: &mut Tx| open_follow(s, &sid, &target, tx)),
                ),
        );
    }
    Some(block.child(card))
}

fn render_step(
    s: &App,
    p: &Pal,
    session: &str,
    view: &TurnView,
    step: &TimelineStep,
    scope: &str,
) -> El {
    let reduced = session_view::TimelineHost::reduced_motion(s);
    let clickable = step.op_index.is_some();
    let default_open = auto_open(s, view, step);
    let open = clickable
        && super::activity_preview::is_open(s, session, &view.turn_id, &step.key, default_open);
    let status = status_text(p, step.phase);
    let duration = step.duration_ms.map(format_duration);
    let help = if open {
        t!("rune.athelia.execution.activity_hide_help", target = step.label.clone())
    } else {
        t!("rune.athelia.execution.activity_show_help", target = step.label.clone())
    };
    let mut accessible = step.label.clone();
    if let Some((word, _)) = &status {
        accessible.push_str(", ");
        accessible.push_str(word);
    }
    if let Some(dur) = &duration {
        accessible.push_str(", ");
        accessible.push_str(dur);
    }
    let mut header = row()
        .key(format!("{scope}-row-{}", step.key))
        .w_full()
        .h(TIMELINE_ROW_H)
        .px(4.0)
        .gap(8.0)
        .center_y()
        .radius(5.0)
        .label(accessible)
        .help(help);
    if clickable {
        let sid = session.to_owned();
        let turn = view.turn_id.clone();
        let key = step.key.clone();
        header = header
            .role("button")
            .focusable(true)
            .hover(p.hover)
            .press(p.pressed)
            .focus_inset(p)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                super::activity_preview::toggle_step(s, tx, &sid, &turn, &key, default_open);
            });
    } else {
        header = header.role("status");
    }
    header = header
        .child(step_mark(p, view, step, open))
        .child(
            text(step.label.clone())
                .font(if step.phase.live() { OP_ACTIVE } else { OP_FONT })
                .color(if step.phase == StepPhase::Failed {
                    p.warning
                } else {
                    p.text
                })
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    if let Some((word, color)) = status {
        header = header.child(text(word).font(META).color(color).shrink());
    }
    if let Some(dur) = duration {
        header = header.child(text(dur).font(META).color(p.faint).shrink());
    }
    if clickable {
        header = header.child(
            icon(&ic::CHEVRON_DOWN, 12.0)
                .color(if open { p.icon } else { p.icon_faint })
                .icon_rotation(if open { 0.0 } else { -std::f32::consts::FRAC_PI_2 })
                .mirror_in_rtl()
                .shrink(),
        );
    }
    let mut block = col()
        .key(format!("{scope}-step-{}", step.key))
        .w_full()
        .min_w(0.0)
        .child_exit(fold_transition(reduced))
        .child(header);
    if open && let Some(detail) = step_detail(s, p, session, view, step, scope) {
        block = block.child(detail);
    }
    block
}

/// Full operation-history timeline rows (user-opened history card), one row per real operation
/// including repeats and parallel calls, plus any synthetic Thinking/Done step.
pub(super) fn history_rows(s: &App, p: &Pal, session: &str, view: &TurnView) -> El {
    let reduced = session_view::TimelineHost::reduced_motion(s);
    let steps = build_steps(view);
    let mut rows = col()
        .key("exec-activity-rows")
        .w_full()
        .gap(1.0)
        .child_exit(if reduced {
            rune::Transition::none()
        } else {
            rune::Transition::scale(0.985)
        });
    if steps.is_empty() {
        return rows.child(
            text(t!("rune.athelia.execution.activity_none"))
                .font(META)
                .color(p.muted)
                .px(6.0)
                .py(4.0),
        );
    }
    for step in &steps {
        rows = rows.child(render_step(s, p, session, view, step, "history"));
    }
    rows
}

/// Inline live activity timeline rendered inside the running turn's tail (above Working). Shows
/// the latest real steps; active/failed work auto-expands inline with evidence and completed
/// steps stay compact and reopenable. No raw reasoning text is read or rendered.
pub(in crate::shell::view) fn inline_stage(s: &App, p: &Pal, session: &str) -> Option<El> {
    let vis = *s.kernel.slots.untracked(&super::VISIBILITY);
    // Live activity off -> no timeline; expanded history is an overlay under the strip, so the
    // inline timeline steps aside while it is open instead of duplicating it.
    if !vis.live || vis.history {
        return None;
    }
    let view = build_turn(s, session)?;
    if !view.state.active() {
        return None;
    }
    let steps = build_steps(&view);
    // Before the first real tool operation the overlay strip + tail already show the Thinking
    // status; the inline timeline starts once there is real work to sequence.
    if !steps.iter().any(|step| step.op_index.is_some()) {
        return None;
    }
    let skip = steps.len().saturating_sub(INLINE_STEPS);
    let shown = &steps[skip..];
    let mut list = col()
        .key("exec-timeline-steps")
        .w_full()
        .min_w(0.0)
        .gap(1.0);
    if skip > 0 {
        list = list.child(
            row()
                .key("exec-timeline-earlier")
                .w_full()
                .h(24.0)
                .px(4.0)
                .center_y()
                .child(
                    text(t!("rune.athelia.execution.earlier_omitted", count = skip))
                        .font(META)
                        .color(p.faint),
                ),
        );
    }
    for step in shown {
        list = list.child(render_step(s, p, session, &view, step, "inline"));
    }
    Some(
        col()
            .key(format!("execution-timeline-{session}"))
            .w_full()
            .max_w(TIMELINE_MAX_W)
            .gap(2.0)
            .role("group")
            .label(t!("rune.athelia.execution.activity_title"))
            .child(list),
    )
}

/// Memo stamp for the inline live timeline: refreshes when the turn/tool state changes, when
/// visible file documents load/refresh, or when a step is manually pinned/dismissed.
pub(in crate::shell::view) fn inline_stage_stamp(s: &App, session: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let vis = *s.kernel.slots.untracked(&super::VISIBILITY);
    let docs = s
        .files_untracked()
        .sessions
        .get(session)
        .map(|ws| ws.docs_rev)
        .unwrap_or(0);
    let preview_ver = s
        .kernel
        .slots
        .version(&super::activity_preview::ACTIVITY_PREVIEW);
    let Some(memo) = stage_memo(s, session) else {
        return docs ^ u64::from(vis.live) ^ preview_ver;
    };
    let selected = (vis.live && !vis.history).then_some(memo.selected).flatten();
    let mut h = DefaultHasher::new();
    (memo.state_tag, vis.live, vis.history, docs, selected, preview_ver).hash(&mut h);
    h.finish()
}
