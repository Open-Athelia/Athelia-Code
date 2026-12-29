//! User-driven work-activity preview for the real operations of the current turn.
//!
//! Every row and preview is derived from the genuine transcript `ToolPart` records and real
//! pending permission requests already used by the execution strip: shell commands show the
//! actual command and output with real exit/failure/approval state, file changes show the actual
//! diff or file content, and reads show the recorded content. No side panel is opened or closed
//! automatically, no terminal popup steals focus, and no canned animation or placeholder content
//! is shown. Pressing a row toggles its preview through one explicit state machine; the open row
//! is bound to the displayed session and turn id, so navigation or a new turn never shows a
//! stale detail. Motion is a short bounded scale on open/close and is disabled under reduced
//! motion.

use opencode_i18n::t;
use opencode_kernel::{Feature, KernelBuilder, Slot};
use opencode_kit::model::ToolStatus;
use opencode_ui::focus::FocusExt;
use rune::machine::Effects;
use rune::{El, Tx, col, icon, row, spacer, text};
use rune_theme_opencode::icons as ic;

use crate::{App, Route};
use crate::palette::Pal;

use super::{
    Op, StageKind, TurnView, control_button, file_stage, format_duration, op_mark, op_stage_kind,
    open_follow, shell_stage, stage_card, stage_chip, toggle_history, HISTORY_TITLE, META, OP_FONT,
};
use super::activity_share::{share_head_button, share_status};

const ACTIVITY_MAX_H: f32 = 320.0;

#[derive(Default)]
pub(super) enum Preview {
    #[default]
    Closed,
    Open { session: String, turn: String, key: String },
}

pub(super) enum Event {
    Toggle { session: String, turn: String, key: String },
    /// The displayed session changed (or left a session page): a preview belongs to one session.
    SessionChanged { session: Option<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Effect {
    Opened,
    Closed,
}

/// One pure transition function for the activity-preview open state. Toggling the open row closes
/// it; toggling another row switches the preview; a session change invalidates a preview opened
/// for another session. A preview is also bound to the displayed turn id, so a new turn never
/// inherits a previous turn's open detail even when it reuses the same file key. Nothing closes
/// the preview on a timer or on an in-turn tool update.
pub(super) fn step(state: &mut Preview, event: Event) -> Effects<Effect> {
    match event {
        Event::Toggle { session, turn, key } => {
            let closing = match state {
                Preview::Open { session: open_session, turn: open_turn, key: open_key } => {
                    open_session.as_str() == session.as_str()
                        && open_turn.as_str() == turn.as_str()
                        && open_key.as_str() == key.as_str()
                }
                Preview::Closed => false,
            };
            if closing {
                *state = Preview::Closed;
                Effects::one(Effect::Closed)
            } else {
                *state = Preview::Open { session, turn, key };
                Effects::one(Effect::Opened)
            }
        }
        Event::SessionChanged { session } => {
            let stale = matches!(
                state,
                Preview::Open { session: open_session, .. }
                    if session.as_deref() != Some(open_session.as_str())
            );
            if stale {
                *state = Preview::Closed;
                Effects::one(Effect::Closed)
            } else {
                Effects::none()
            }
        }
    }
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
        Some(Preview::Open { session, .. }) if current != Some(session.as_str())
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

/// The open preview key only when it belongs to the displayed session and current turn.
fn preview_open_key(s: &App, session: &str, turn: &str) -> Option<String> {
    s.kernel
        .slots
        .try_get(&ACTIVITY_PREVIEW)
        .and_then(|slot| match &slot.state {
            Preview::Open { session: open_session, turn: open_turn, key }
                if open_session.as_str() == session && open_turn.as_str() == turn =>
            {
                Some(key.clone())
            }
            _ => None,
        })
}

fn toggle_preview(s: &mut App, tx: &mut Tx, session: &str, turn: &str, key: &str) {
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

fn activity_chip(p: &Pal, op: &Op, waiting: bool) -> Option<El> {
    let summary = op.tool.payload.summary();
    if summary.error().is_some() {
        return Some(stage_chip(p, t!("rune.athelia.execution.stage.failed").to_owned(), p.warning));
    }
    if op_stage_kind(&op.tool) == Some(StageKind::Shell) {
        let interrupted = summary.timeout
            || summary.interrupted
            || matches!(summary.meta_status(), Some("timeout" | "killed"));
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

/// The row mark stays consistent with the execution strip, including unknown/nonzero shell exits.
fn activity_mark(p: &Pal, op: &Op, open: bool) -> El {
    op_mark(p, op, open)
}

fn bounded_error(text: &str) -> String {
    let mut out = String::new();
    let mut lines = 0usize;
    let mut count = 0usize;
    let mut space = false;
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            if lines >= 2 {
                break;
            }
            if !out.is_empty() && !space {
                out.push(' ');
            }
            lines += 1;
            space = true;
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if ch.is_whitespace() {
            if space {
                continue;
            }
            space = true;
            if count >= 200 {
                break;
            }
            out.push(' ');
            count += 1;
            continue;
        }
        space = false;
        if count >= 200 {
            out.push('.');
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

fn plain_preview(op: &Op, p: &Pal, waiting: bool) -> El {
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
        let bounded = bounded_error(error);
        if !bounded.is_empty() {
            body = body.child(text(bounded).font(META).color(p.warning).wrap().w_full());
        }
    } else if !waiting {
        body = body.child(
            text(t!("rune.athelia.execution.activity_no_detail"))
                .font(META)
                .color(p.muted)
                .wrap()
                .w_full(),
        );
    }
    stage_card(op, p, header, body)
}

fn preview_detail(s: &App, p: &Pal, session: &str, op: &Op, waiting: bool) -> El {
    match op_stage_kind(&op.tool) {
        Some(StageKind::Shell) => shell_stage(p, op, waiting),
        Some(kind @ (StageKind::Read | StageKind::Edit)) => {
            file_stage(s, p, session, op, kind, waiting).unwrap_or_else(|| plain_preview(op, p, waiting))
        }
        None => plain_preview(op, p, waiting),
    }
}

struct DisplayRow<'a> {
    key: String,
    op: &'a Op,
}

/// One visible row per real operation, coalescing repeated file operations on the same relative
/// path (read then edit, repeated edits, duplicate file metadata) into the latest operation row.
/// Stable keys keep keyboard focus on the same row across async status changes and keep an open
/// file preview attached to the same path as it updates.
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

fn display_rows(view: &TurnView) -> Vec<DisplayRow<'_>> {
    let mut rows: Vec<DisplayRow<'_>> = Vec::new();
    for op in &view.ops {
        let file_key = match op_stage_kind(&op.tool) {
            Some(StageKind::Read | StageKind::Edit) => op.follow.as_ref().map(|target| format!("file:{}", target.path)),
            _ => None,
        };
        let key = file_key.unwrap_or_else(|| format!("tool:{}", op.tool.id));
        if let Some(position) = rows.iter().position(|row| row.key == key) {
            rows.remove(position);
        }
        rows.push(DisplayRow { key, op });
    }
    rows
}

/// First visible authentic work surface: the latest real event of the current turn is shown
/// immediately below the execution strip without opening History. Rows keep the same real
/// status/exit/approval truth as the full card; pressing the row expands the existing bounded
/// local detail, and "Details" still opens the full work-activity history. No fabricated rows,
/// timers or background panel changes.
pub(super) fn live_rail(s: &App, p: &Pal, session: &str, view: &TurnView) -> Option<El> {
    use crate::view::athelia_design as design;
    let rows = display_rows(view);
    let latest = rows.last()?;
    let open = preview_open_key(s, session, &view.turn_id);
    let reduced = session_view::TimelineHost::reduced_motion(s);
    // `build_turn` already computed Waiting from the real pending-request state; avoid rebuilding
    // the full sanitized work-activity projection on every overlay paint.
    let waiting = view.state == super::ExecState::Waiting;
    let op = latest.op;
    let key = latest.key.clone();
    let is_open = open.as_deref() == Some(key.as_str());
    let duration = op
        .start
        .zip(op.end)
        .map(|(start, end)| end - start)
        .filter(|ms| *ms >= 50)
        .map(format_duration);
    let help = if is_open {
        t!("rune.athelia.execution.activity_hide_help", target = op.label.clone())
    } else {
        t!("rune.athelia.execution.activity_show_help", target = op.label.clone())
    };
    let sid = session.to_owned();
    let turn = view.turn_id.clone();
    let toggle_key = key.clone();
    let mut row_el = row()
        .key(format!("exec-live-row-{key}"))
        .w_full()
        .h(28.0)
        .px(4.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .role("button")
        .label(op.label.clone())
        .help(help)
        .focusable(true)
        .hover(p.hover)
        .press(p.pressed)
        .focus_inset(p)
        .on_press(move |s: &mut App, tx: &mut Tx| toggle_preview(s, tx, &sid, &turn, &toggle_key));
    row_el = row_el
        .child(activity_mark(p, op, is_open))
        .child(
            text(op.label.clone())
                .font(OP_FONT)
                .color(p.text)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .children(activity_chip(p, op, waiting))
        .children(duration.map(|d| text(d).font(META).color(p.faint).shrink()))
        .child(
            icon(&ic::CHEVRON_DOWN, 12.0)
                .color(if is_open { p.icon } else { p.icon_faint })
                .icon_rotation(if is_open { 0.0 } else { -std::f32::consts::FRAC_PI_2 })
                .mirror_in_rtl()
                .shrink(),
        );
    let details = row()
        .key("exec-live-details")
        .role("button")
        .label(t!("rune.athelia.execution.history").to_owned())
        .help(t!("rune.athelia.execution.history_open").to_owned())
        .focusable(true)
        .h(22.0)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .radius(6.0)
        .hover(p.hover)
        .press(p.pressed)
        .focus_inset(p)
        .child(
            text(t!("rune.athelia.execution.history"))
                .font(META)
                .color(p.muted),
        )
        .on_press(|s: &mut App, tx: &mut Tx| toggle_history(s, tx));
    let count = view.total_ops;
    let mut surface = design::card_surface(p)
        .key("exec-live-activity")
        .w_full()
        .max_w(720.0)
        .padding(10.0)
        .gap(4.0)
        .child(
            row()
                .key("exec-live-activity-head")
                .w_full()
                .center_y()
                .gap(8.0)
                .child(
                    design::eyebrow_row(t!("rune.athelia.execution.live_activity"), p)
                        .grow(1.0),
                )
                .child(
                    text(t!("rune.athelia.execution.operations", count = count))
                        .font(META)
                        .color(p.faint)
                        .shrink(),
                )
                .child(details),
        )
        .children(earlier_work_row(p, session, view, true))
        .child(row_el);
    if is_open {
        let mut block = col()
            .key(format!("exec-live-preview-{key}"))
            .w_full()
            .pt(2.0)
            .gap(4.0)
            .transition(if reduced {
                rune::Transition::none()
            } else {
                rune::Transition::scale(0.985)
            });
        if let Some(target) = &op.follow {
            let sid = session.to_owned();
            let target = target.clone();
            block = block.child(
                row()
                    .key("exec-live-open-row")
                    .w_full()
                    .center_y()
                    .gap(6.0)
                    .child(spacer())
                    .child(
                        control_button(
                            p,
                            "exec-live-open-file",
                            &ic::OUTLINE_ARROW_UP_RIGHT,
                            t!("rune.athelia.execution.activity_open_file").to_owned(),
                            t!("rune.athelia.execution.activity_open_file_help", target = target.path.clone()),
                            false,
                        )
                        .on_press(move |s: &mut App, tx: &mut Tx| open_follow(s, &sid, &target, tx)),
                    ),
            );
        }
        surface = surface.child(block.child(preview_detail(s, p, session, op, waiting)));
    }
    Some(surface)
}

/// The expanded work-activity card: real operation rows with status/exit/approval chips, and an
/// inline preview toggled by the user for that operation. Rendering is source-driven only; it
/// opens no shell or file panel and steals no focus.
pub(super) fn card(s: &App, p: &Pal, session: &str, view: &TurnView) -> El {
    let open = preview_open_key(s, session, &view.turn_id);
    let reduced = session_view::TimelineHost::reduced_motion(s);
    let waiting = view.state == super::ExecState::Waiting;

    let mut rows = col()
        .key("exec-activity-rows")
        .w_full()
        .gap(1.0)
        .child_exit(if reduced { rune::Transition::none() } else { rune::Transition::scale(0.985) });
    let display = display_rows(view);
    if display.is_empty() {
        rows = rows.child(
            text(t!("rune.athelia.execution.activity_none"))
                .font(META)
                .color(p.muted)
                .px(6.0)
                .py(4.0),
        );
    }
    for item in display {
        let op = item.op;
        let key = item.key;
        let is_open = open.as_deref() == Some(key.as_str());
        let duration = op
            .start
            .zip(op.end)
            .map(|(start, end)| end - start)
            .filter(|ms| *ms >= 50)
            .map(format_duration);
        let help = if is_open {
            t!("rune.athelia.execution.activity_hide_help", target = op.label.clone())
        } else {
            t!("rune.athelia.execution.activity_show_help", target = op.label.clone())
        };
        let sid = session.to_owned();
        let turn = view.turn_id.clone();
        let toggle_key = key.clone();
        let mut row_el = row()
            .key(format!("exec-activity-row-{key}"))
            .w_full()
            .h(30.0)
            .px(4.0)
            .gap(8.0)
            .center_y()
            .radius(5.0)
            .role("button")
            .label(op.label.clone())
            .help(help)
            .focusable(true)
            .hover(p.hover)
            .press(p.pressed)
            .focus_inset(p)
            .on_press(move |s: &mut App, tx: &mut Tx| toggle_preview(s, tx, &sid, &turn, &toggle_key));
        row_el = row_el
            .child(activity_mark(p, op, is_open))
            .child(
                text(op.label.clone())
                    .font(OP_FONT)
                    .color(p.text)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .children(activity_chip(p, op, waiting))
            .children(duration.map(|d| text(d).font(META).color(p.faint).shrink()))
            .child(
                icon(&ic::CHEVRON_DOWN, 12.0)
                    .color(if is_open { p.icon } else { p.icon_faint })
                    .icon_rotation(if is_open { 0.0 } else { -std::f32::consts::FRAC_PI_2 })
                    .mirror_in_rtl()
                    .shrink(),
            );
        rows = rows.child(row_el);
        if is_open {
            let mut block = col()
                .key(format!("exec-activity-preview-{key}"))
                .w_full()
                .pt(4.0)
                .pb(2.0)
                .gap(4.0)
                .transition(if reduced {
                    rune::Transition::none()
                } else {
                    rune::Transition::scale(0.985)
                });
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
            block = block.child(preview_detail(s, p, session, op, waiting));
            rows = rows.child(block);
        }
    }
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

