//! Live activity timeline step previews for the real operations of the current turn.
//!
//! Every row and snippet is derived from genuine transcript `ToolPart` records and real pending
//! permission requests: shell commands show the redacted command/tail output with exit/failure/
//! cancellation/approval state, file changes show the redacted diff or recorded content, and reads
//! show the recorded content. Active work opens inline automatically when it has real content;
//! completed rows collapse to compact labeled rows that can be individually pinned open. One
//! explicit state machine tracks a manually pinned row or a dismissed auto-open row, bound to the
//! displayed session and turn id so navigation or a new turn never inherits stale detail. Motion
//! is a short bounded reveal/scale and is disabled under reduced motion.

use opencode_i18n::t;
use opencode_kernel::{Feature, KernelBuilder, Slot};
use opencode_kit::model::ToolStatus;
use opencode_ui::focus::FocusExt;
use rune::machine::Effects;
use rune::{El, Tx, col, icon, row, text};
use rune_theme_opencode::icons as ic;

use crate::{App, Route};
use crate::palette::Pal;

use super::{
    Op, StageKind, TurnView, control_button, file_stage, op_cancelled, op_stage_kind, open_follow,
    shell_stage, stage_card, stage_chip, toggle_history, HISTORY_TITLE, META, OP_FONT, STAGE_CODE,
};
use super::activity_share::{share_head_button, share_status};

const ACTIVITY_MAX_H: f32 = 320.0;

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub(super) enum Preview {
    /// No manual override: active/failed steps with real content auto-open, others stay compact.
    #[default]
    Auto,
    /// A row the reader explicitly opened/pinned; stays open across in-turn updates.
    Pinned { session: String, turn: String, key: String },
    /// A default-open active/failed row the reader explicitly closed.
    Dismissed { session: String, turn: String, key: String },
}

pub(super) enum Event {
    Toggle { session: String, turn: String, key: String, default_open: bool },
    /// The displayed session changed (or left a session page): a preview belongs to one session.
    SessionChanged { session: Option<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Effect {
    Opened,
    Closed,
}

fn matches_binding(state: &Preview, session: &str, turn: &str, key: &str) -> Option<bool> {
    match state {
        Preview::Pinned { session: s, turn: t, key: k }
            if s.as_str() == session && t.as_str() == turn && k.as_str() == key =>
        {
            Some(true)
        }
        Preview::Dismissed { session: s, turn: t, key: k }
            if s.as_str() == session && t.as_str() == turn && k.as_str() == key =>
        {
            Some(false)
        }
        _ => None,
    }
}

/// One pure transition function for a step's pinned/dismissed override. `default_open` is whether
/// that step would auto-open without an override; a toggle flips the currently visible state and
/// records the minimal override. One override key is remembered at a time, bound to session and
/// turn, so navigation or a new turn never inherits a stale preview. Nothing closes a pinned row
/// on a timer or on an in-turn tool update; auto-open rows fold by their own default changing.
pub(super) fn step(state: &mut Preview, event: Event) -> Effects<Effect> {
    match event {
        Event::Toggle { session, turn, key, default_open } => {
            let current_open = matches_binding(state, &session, &turn, &key).unwrap_or(default_open);
            let next = if current_open {
                if default_open {
                    Preview::Dismissed { session, turn, key }
                } else {
                    Preview::Auto
                }
            } else if default_open {
                Preview::Auto
            } else {
                Preview::Pinned { session, turn, key }
            };
            *state = next;
            Effects::one(if current_open { Effect::Closed } else { Effect::Opened })
        }
        Event::SessionChanged { session } => {
            let session_stale = |open_session: &str| session.as_deref() != Some(open_session);
            let stale = match state {
                Preview::Pinned { session: open, .. } | Preview::Dismissed { session: open, .. } => {
                    session_stale(open.as_str())
                }
                Preview::Auto => false,
            };
            if stale {
                *state = Preview::Auto;
                Effects::one(Effect::Closed)
            } else {
                Effects::none()
            }
        }
    }
}

/// Whether `key` currently shows its detail body, resolving manual pin/dismiss overrides against
/// the step's default auto-open state. Reads the tracked slot so pinned rows repaint immediately.
pub(super) fn is_open(s: &App, session: &str, turn: &str, key: &str, default_open: bool) -> bool {
    let state = s.kernel.slots.try_get(&ACTIVITY_PREVIEW).map(|slot| slot.state.clone());
    state
        .as_ref()
        .and_then(|state| matches_binding(state, session, turn, key))
        .unwrap_or(default_open)
}

#[derive(Default)]
pub(super) struct ActivityPreview {
    state: Preview,
}

pub(super) static ACTIVITY_PREVIEW: Slot<ActivityPreview> = Slot::new();

pub(crate) struct ActivityPreviewFeature;

impl Feature<App> for ActivityPreviewFeature {
    fn id(&self) -> &'static str {
        "feature.execution-activity-preview"
    }

    fn register(&self, builder: &mut KernelBuilder<App>) {
        builder.register_slot(&ACTIVITY_PREVIEW);
        builder
            .schedule(crate::tick::stage::REACT_SHELL, "activity_preview.poll", |s, _, _| poll(s))
            .after("restore.show_draft");
    }
}

/// Closes a preview left open for another session so no previous session's preview state lingers
/// after async navigation; the actual file/terminal panels are never touched. Reads untracked
/// and only touches the tracked slot when a stale preview is actually closed, so steady frames
/// do not invalidate the execution region just because the poll ran.
fn poll(s: &mut App) -> bool {
    let current = match &*s.route {
        Route::Session { id, .. } => Some(id.as_str()),
        _ => None,
    };
    let stale = matches!(
        s.kernel
            .slots
            .try_untracked(&ACTIVITY_PREVIEW)
            .map(|slot| &slot.state),
        Some(Preview::Pinned { session, .. } | Preview::Dismissed { session, .. })
            if current != Some(session.as_str())
    );
    if !stale {
        return false;
    }
    let Some(slot) = s.kernel.slots.try_get_mut(&ACTIVITY_PREVIEW) else {
        return false;
    };
    let effects = step(
        &mut slot.state,
        Event::SessionChanged {
            session: current.map(str::to_owned),
        },
    );
    effects.into_iter().next().is_some()
}

fn close_card(s: &mut App, tx: &mut Tx) {
    toggle_history(s, tx);
    // Return focus to the control that owns this card rather than dropping it when the card leaves.
    tx.focus("exec-history", false);
}

/// Toggle a step's pinned/auto-open override through the explicit state machine.
pub(super) fn toggle_step(
    s: &mut App,
    tx: &mut Tx,
    session: &str,
    turn: &str,
    key: &str,
    default_open: bool,
) {
    let reduced = session_view::TimelineHost::reduced_motion(s);
    let Some(slot) = s.kernel.slots.try_get_mut(&ACTIVITY_PREVIEW) else {
        return;
    };
    let effects = step(
        &mut slot.state,
        Event::Toggle {
            session: session.to_owned(),
            turn: turn.to_owned(),
            key: key.to_owned(),
            default_open,
        },
    );
    for effect in effects {
        match effect {
            Effect::Opened if !reduced => {
                tx.animated();
                tx.motion(opencode_ui::roll::SLIDE);
            }
            Effect::Opened | Effect::Closed => tx.instant(),
        }
    }
}

pub(super) fn activity_chip(p: &Pal, op: &Op, waiting: bool) -> Option<El> {
    let summary = op.tool.payload.summary();
    if op_cancelled(op) {
        return Some(stage_chip(
            p,
            t!("ui.timeline.shell.stopped").to_owned(),
            p.muted,
        ));
    }
    if summary.error().is_some() {
        return Some(stage_chip(p, t!("rune.athelia.execution.stage.failed").to_owned(), p.warning));
    }
    if op_stage_kind(&op.tool) == Some(StageKind::Shell) {
        let interrupted = summary.timeout
            || matches!(summary.meta_status(), Some("timeout"));
        let (label, color) = if interrupted {
            (t!("rune.athelia.execution.stage.failed").to_owned(), p.warning)
        } else {
            match op.status {
                ToolStatus::Completed => match summary.exit() {
                    Some(0) => (t!("rune.athelia.execution.stage.exit", code = 0).to_owned(), p.success),
                    Some(code) => (t!("rune.athelia.execution.stage.exit", code = code).to_owned(), p.warning),
                    None => (
                        t!("rune.athelia.execution.stage.exit", code = t!("common.unknown")).to_owned(),
                        p.muted,
                    ),
                },
                ToolStatus::Error => (t!("rune.athelia.execution.stage.failed").to_owned(), p.warning),
                ToolStatus::Running | ToolStatus::Pending if waiting => {
                    (t!("rune.athelia.execution.stage.awaiting_approval").to_owned(), p.warning)
                }
                _ => (t!("rune.athelia.execution.stage.running").to_owned(), p.accent),
            }
        };
        return Some(stage_chip(p, label, color));
    }
    match op.status {
        ToolStatus::Error => Some(stage_chip(p, t!("rune.athelia.execution.stage.failed").to_owned(), p.warning)),
        ToolStatus::Running | ToolStatus::Pending if waiting => Some(stage_chip(
            p,
            t!("rune.athelia.execution.stage.awaiting_approval").to_owned(),
            p.warning,
        )),
        ToolStatus::Pending => Some(stage_chip(p, t!("rune.athelia.execution.stage.running").to_owned(), p.accent)),
        _ => None,
    }
}

pub(super) fn plain_preview(op: &Op, p: &Pal, waiting: bool) -> El {
    let summary = op.tool.payload.summary();
    let header = row()
        .key("stage-head")
        .w_full()
        .px(12.0)
        .gap(8.0)
        .center_y()
        .shrink()
        .child(icon(&ic::BULLET_LIST, 13.0).color(p.icon_muted).shrink())
        .child(
            text(op.label.clone())
                .font(OP_FONT)
                .color(p.text)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .children(activity_chip(p, op, waiting));
    let mut body = col().key("stage-body").w_full().px(12.0).py(4.0).gap(2.0).shrink();
    if let Some(error) = summary.error() {
        let bounded = super::snippets::bounded_error(error);
        if !bounded.is_empty() {
            body = body.child(text(bounded).font(META).color(p.warning).wrap().w_full());
        }
    } else if !waiting {
        let lines = super::snippets::output_lines(op, 5, super::snippets::SNIPPET_LINE_CHARS);
        if lines.is_empty() {
            body = body.child(
                text(t!("rune.athelia.execution.activity_no_detail"))
                    .font(META)
                    .color(p.muted)
                    .wrap()
                    .w_full(),
            );
        } else {
            for (i, line) in lines.into_iter().enumerate() {
                body = body.child(
                    text(line)
                        .key(format!("plain-out-{i}"))
                        .font(STAGE_CODE)
                        .color(p.text.alpha(0.88))
                        .truncate(),
                );
            }
        }
    }
    stage_card(op, p, header, body)
}

pub(super) fn preview_detail(s: &App, p: &Pal, session: &str, op: &Op, waiting: bool) -> El {
    match op_stage_kind(&op.tool) {
        Some(StageKind::Shell) => shell_stage(p, op, waiting),
        Some(kind @ (StageKind::Read | StageKind::Edit)) => {
            file_stage(s, p, session, op, kind, waiting).unwrap_or_else(|| plain_preview(op, p, waiting))
        }
        None => plain_preview(op, p, waiting),
    }
}

/// A truthful bridge to work outside the bounded visible tail. The transcript still holds every
/// real operation; this row states how many older operations are omitted and surfaces any older
/// failure/active count, and its button reuses the existing message-navigation jump to the turn.
fn earlier_work_row(
    p: &Pal,
    session: &str,
    view: &TurnView,
    compact: bool,
) -> Option<El> {
    let omitted = view.total_ops.saturating_sub(view.ops.len());
    if omitted == 0 || (compact && view.omitted_failed == 0 && view.omitted_active == 0) {
        return None;
    }
    let mut line = row()
        .key("exec-earlier-work")
        .w_full()
        .center_y()
        .gap(6.0)
        .wrap()
        .child(
            text(t!("rune.athelia.execution.earlier_omitted", count = omitted))
                .font(META)
                .color(p.faint)
                .wrap(),
        );
    if view.omitted_failed > 0 {
        line = line.child(stage_chip(
            p,
            t!("rune.athelia.execution.earlier_failed", count = view.omitted_failed).to_owned(),
            p.warning,
        ));
    }
    if view.omitted_active > 0 {
        line = line.child(stage_chip(
            p,
            t!("rune.athelia.execution.earlier_active", count = view.omitted_active).to_owned(),
            p.warning,
        ));
    }
    let sid = session.to_owned();
    let turn = view.turn_id.clone();
    let jump = row()
        .key("exec-earlier-transcript")
        .role("button")
        .label(t!("rune.athelia.execution.earlier_transcript").to_owned())
        .help(t!("rune.athelia.execution.earlier_transcript_help").to_owned())
        .focusable(true)
        .h(22.0)
        .px(6.0)
        .center_y()
        .radius(6.0)
        .hover(p.hover)
        .press(p.pressed)
        .focus_inset(p)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            let _ = crate::message_nav::jump_to(s, &sid, &turn, tx);
        })
        .child(
            text(t!("rune.athelia.execution.earlier_transcript"))
                .font(META)
                .color(p.accent),
        );
    Some(line.child(jump))
}

/// The expanded work-activity card: the live activity timeline with real steps, status/duration,
/// auto-expanded active/failed detail, and individually pinned completed rows. Rendering is
/// source-driven only; it opens no shell or file panel and steals no focus.
pub(super) fn card(s: &App, p: &Pal, session: &str, view: &TurnView) -> El {
    let rows = super::timeline::history_rows(s, p, session, view);
    let list = session_view::scroller::scroller("execution-activity-scroll").build::<App>(
        p,
        col().w_full().max_h(ACTIVITY_MAX_H).shrink().min_h(0.0),
        rows,
    );
    let mut head = row()
        .key("exec-activity-head")
        .w_full()
        .center_y()
        .gap(8.0)
        .child(
            text(t!("rune.athelia.execution.activity_title"))
                .font(HISTORY_TITLE)
                .color(p.text)
                .grow(1.0),
        );
    head = head.children(share_head_button(s, p, session));
    head = head.child(
        control_button(
            p,
            "exec-history-close",
            &ic::CLOSE,
            t!("rune.athelia.execution.history_close").to_owned(),
            t!("rune.athelia.execution.history_close").to_owned(),
            false,
        )
        .on_press(|s: &mut App, tx: &mut Tx| close_card(s, tx)),
    );
    col()
        .key("execution-activity")
        .w_full()
        .max_w(720.0)
        .padding(12.0)
        .gap(6.0)
        .radius(12.0)
        .fill(p.layer1)
        .border(1.0, p.border_muted)
        .box_shadow(Pal::ring_out(p.ring))
        .child(head)
        .children(share_status(s, p, session))
        .children(earlier_work_row(p, session, view, false))
        .child(list)
}

