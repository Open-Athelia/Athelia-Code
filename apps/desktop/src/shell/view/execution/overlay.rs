//! Pinned execution strip overlay and opt-in operation-history card.

use opencode_i18n::t;
use opencode_kit::model::ToolStatus;

use super::*;

/// The pinned live execution strip, mounted under the session header when the latest turn has
/// real tool activity. Its `region_with` rebuilds independently from the timeline; active turns
/// subscribe to the 1 Hz clock for elapsed time only.
pub(in crate::shell::view) fn overlay(s: &App, p: &Pal, session: &str) -> El {
    let live = s.kernel.slots.get(&super::VISIBILITY).live;
    let base_inset = if live { INSET } else { COMPACT_INSET };
    let mut root = col()
        .key(format!("execution-panel-{session}"))
        .pin(
            Some(0.0),
            Some(session_view::style::HEADER_H),
            Some(0.0),
            None,
        )
        .paint_order(2)
        .w_full()
        .items_center();
    let Some(view) = build_turn(s, session) else {
        return root.child(
            col()
                .key("execution-strip-mask")
                .w_full()
                .h(base_inset)
                .fill(p.bg_base),
        );
    };
    let reduced = session_view::TimelineHost::reduced_motion(s);
    // While the model is thinking between tools, show elapsed time for that thinking phase;
    // otherwise show the turn's real elapsed duration.
    let elapsed_ms = if view.state == ExecState::Processing {
        let since = view
            .ops
            .last()
            .and_then(|op| op.end)
            .or(view.turn_start);
        since
            .zip(view.live_now_ms)
            .map(|(start, now)| (now - start).max(0))
    } else {
        view.elapsed_ms
    };
    let elapsed = elapsed_ms.map(format_duration);
    let meta = if view.state.active() {
        elapsed
    } else {
        Some(t!(
            "rune.athelia.execution.operations",
            count = view.total_ops
        ))
    };
    let check_line = super::check_summary::line(view.check.as_ref());
    let live_h = if check_line.is_some() { CHECK_CARD_H } else { CARD_H };
    let strip = if live {
        let shown_ops: Vec<(usize, &Op)> = view
            .ops
            .iter()
            .enumerate()
            .skip(view.ops.len().saturating_sub(3))
            .collect();
        let earlier = view.total_ops.saturating_sub(shown_ops.len());
        let last_idx = view.ops.len().saturating_sub(1);
        let active_status = view.state.active();
        let mut chips = row()
            .key("exec-ops")
            .gap(7.0)
            .center_y()
            .w_full()
            .min_w(0.0)
            .clip_x();
        if earlier > 0 {
            chips = chips.child(
                text(t!("rune.athelia.execution.earlier", count = earlier))
                    .font(META)
                    .color(p.faint)
                    .shrink(),
            );
        }
        for (pos, &(idx, op)) in shown_ops.iter().enumerate() {
            if earlier > 0 || pos > 0 {
                chips = chips.child(icon(&ic::CHEVRON_RIGHT, 11.0).color(p.icon_faint).shrink());
            }
            let highlight = idx == last_idx
                && (active_status
                    || matches!(
                        op.status,
                        ToolStatus::Running | ToolStatus::Pending | ToolStatus::Error
                    ));
            chips = chips.child(op_chip(p, session, op, idx, highlight));
        }
        let accessible = view
            .ops
            .iter()
            .map(|o| o.label.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let status_label = match &check_line {
            Some(line) => format!("{} - {} - {}", view.title, accessible, line),
            None => format!("{} - {}", view.title, accessible),
        };
        let check = super::check_summary::view(s, p, check_line.as_deref(), session, view.check.as_ref());
        row()
            .key("execution-card")
            .role("status")
            .label(status_label)
            .w_full()
            .max_w(720.0)
            .h(live_h)
            .px(14.0)
            .py(10.0)
            .gap(12.0)
            .center_y()
            .radius(8.0)
            .fill(p.layer1)
            .border(1.0, p.border_muted)
            .child(glyph(view.state, 30.0, reduced, p))
            .child(
                col()
                    .key("exec-copy")
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(5.0)
                    .child(
                        row()
                            .key("exec-head")
                            .w_full()
                            .center_y()
                            .gap(5.0)
                            .child(
                                text(view.title.clone())
                                    .font(TITLE)
                                    .color(p.text)
                                    .truncate()
                                    .grow(1.0)
                                    .shrink()
                                    .min_w(0.0),
                            )
                            .children(meta.map(|e| text(e).font(META).color(p.faint).shrink()))
                            .child(controls(s, p)),
                    )
                    .child(chips)
                    .children(check),
            )
    } else {
        row()
            .key("execution-card-compact")
            .role("status")
            .label(view.title.clone())
            .w_full()
            .max_w(720.0)
            .h(COMPACT_CARD_H)
            .px(14.0)
            .py(6.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .fill(p.layer1)
            .border(1.0, p.border_muted)
            .child(glyph(view.state, 22.0, reduced, p))
            .child(
                text(view.title.clone())
                    .font(TITLE)
                    .color(p.text)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .children(meta.map(|e| text(e).font(META).color(p.faint).shrink()))
            .child(
                control_button(
                    p,
                    "exec-live-show",
                    &ic::OUTLINE_EYE_SLASH,
                    t!("rune.athelia.execution.show").to_owned(),
                    t!("rune.athelia.execution.show_help").to_owned(),
                    false,
                )
                .on_press(|s: &mut App, tx: &mut Tx| toggle_live(s, tx)),
            )
    };
    // Only the strip reserves room and paints the opaque timeline mask. Live work previews stay
    // inline in the conversation (see `inline_stage` and the running turn's tail); no second
    // automatic "Latest work" overlay duplicates them or covers a preview. Operation history
    // remains the user-opened card below the strip.
    let strip_h = if live { live_h } else { COMPACT_CARD_H };
    let strip_pb = (base_inset - 8.0 - strip_h).max(6.0);
    let strip_wrap = col()
        .key("execution-strip-wrap")
        .w_full()
        .items_center()
        .fill(p.bg_base)
        .pt(8.0)
        .pb(strip_pb)
        .child(strip);
    root = root.child(strip_wrap);
    if live && s.kernel.slots.get(&super::VISIBILITY).history {
        root = root.child(super::activity_preview::card(s, p, session, &view).mt(6.0));
    }
    let follow = latest_follow(&view);
    let follow_session = session.to_owned();
    root = root.on_layout_tx(move |s: &mut App, _rect, tx: &mut Tx| {
        let vis = *s.kernel.slots.get(&super::VISIBILITY);
        if !vis.follow || vis.pinned {
            return;
        }
        let Some(target) = follow.as_ref() else {
            return;
        };
        if s.active_session_id() != Some(follow_session.as_str()) {
            return;
        }
        if s.kernel.slots.untracked(&super::FOLLOW).last.as_deref() == Some(target.op.as_str()) {
            return;
        }
        s.kernel.slots.get_mut(&super::FOLLOW).last = Some(target.op.clone());
        open_follow(s, &follow_session, target, tx);
    });
    root
}
