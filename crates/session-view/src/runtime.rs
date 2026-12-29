//! Timeline region entry points, modal overlays and frame polling.

use rune::{Cx, El, Tx, col};

use crate::{
    TimelineHost, copied, diagram, disclosure, images, jump, line_reveal, palette, style,
    timeline, tools, turn_errors, working,
};

/// Full timeline region: virtualized message stack, stationary top/bottom edge overlays, live
/// overlay scroll bar, and floating `pills` + "Jump to latest" button. A session `header` is
/// hoisted as a stationary top-pinned overlay above `jump::over` so `scroll-{id}` stays sticky-free.
pub fn timeline_area<S: TimelineHost>(s: &S, p: &palette::Pal, id: &str, t: Option<&opencode_kit::model::Transcript>, pills: Vec<El>, header: Option<El>) -> El {
    style::set_content_w(s.content_width());
    let lane = jump::lane(!pills.is_empty());
    let top = if header.is_some() { style::HEADER_H } else { 0.0 };
    let body = jump::over(s, p, id, timeline::timeline_with_top(s, p, id, t, lane, top), pills, top);
    let Some(hdr) = header else { return body };
    col().key("timeline-stack").grow(1.0).shrink().min_h(0.0).w_full()
        .child(col().key("session-header-overlay").pin(Some(0.0), Some(0.0), Some(0.0), None).paint_order(1).corners([10.0, 10.0, 0.0, 0.0]).fill(p.bg_base).child(hdr))
        .child(body)
}

/// Read-only session timeline region (`timeline_area` with no composer activity pills).
pub fn read_only<S: TimelineHost>(s: &S, p: &palette::Pal, id: &str, t: Option<&opencode_kit::model::Transcript>) -> El {
    diagram::prepare(s);
    timeline_area(s, p, id, t, Vec::new(), None)
}

/// Modal overlays opened from timeline rows (full-size image viewer, Mermaid diagram lightbox and
/// Execute's View code dialog).
pub fn overlays<S: TimelineHost>(s: &S, p: &palette::Pal, cx: &mut Cx<S>) -> Vec<El> {
    let mut out = Vec::new();
    out.extend(images::viewer(s, p, cx));
    out.extend(diagram::view(s, p, cx));
    out.extend(tools::details_overlay(s, p, cx));
    out
}

/// A press with no modifier key held. A link to another session in the timeline opens only on
/// one: Desktop's `navigate` returns on `altKey || ctrlKey || metaKey || shiftKey`
/// (`tool-renderer.tsx`, `session-timeline-row.tsx`), and its window-open handler refuses the
/// app's own address a modified click would open.
pub(crate) fn plain_click(tx: &Tx) -> bool {
    let m = tx.mods();
    !(m.shift || m.alt || m.ctrl || m.cmd || m.logo)
}

/// Advances all shared timeline animations and timers for one frame.
pub fn poll<S: TimelineHost>(s: &mut S, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    changed |= turn_errors::poll(s, tx);
    changed |= disclosure::poll(s, now, tx);
    changed |= timeline::projection_poll(s, tx);
    changed |= line_reveal::poll(s, now, tx);
    changed |= working::sync(s, tx);
    changed |= copied::poll(s, now, tx);
    changed |= diagram::poll(s, now, tx);
    changed |= images::poll(s, now, tx);
    changed |= poll_math(s);
    changed
}

/// True on this window's frame after background LaTeX renders finish, so the rows that drew them
/// (only those: `rune_kit::math::version`) swap from the code fallback to the rendered equation
/// without waiting for user input.
pub fn poll_math<S: TimelineHost>(s: &S) -> bool {
    let changed = s.math_client().is_some_and(rune_kit::math::Client::changed);
    if changed {
        timeline::note_math_changed();
    }
    changed
}
