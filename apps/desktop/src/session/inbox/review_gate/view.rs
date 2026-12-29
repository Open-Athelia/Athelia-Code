//! Native consent dialog for a genuine host-proposed review hold.
//!
//! Appears only while `review_gate` holds an exact submission in `AwaitingDecision`; renders
//! nothing in every ordinary state. Uses the app's standard dialog surface, keyboard focus and
//! cancel/approve controls with plain language only (no digests, mechanisms or debugging detail).

use opencode_i18n::t;
use opencode_ui::dialog::TITLE;
use opencode_ui::palette::{Pal, kit};
use opencode_ui::widgets::{BODY, DialogKind, DialogSize, Fit, button, dialog_card, dialog_window, sized_modal};
use rune::{Cx, El, Tx, col, row, spacer, text};
use rune_kit::ButtonVariant;

use crate::App;

use super::decide;

pub(super) fn review_dialog(s: &App, cx: &mut Cx<App>) -> Vec<El> {
    let Some(pending) = super::pending_review(s) else {
        return vec![];
    };
    if pending.phase != "awaiting_decision" {
        return vec![];
    }
    let Some(submission_id) = pending.submission_id else {
        return vec![];
    };
    let p: &Pal = &crate::palette::pal(s.dark(cx));
    let k = &kit(p);
    let title = t!("rune.review.dialog.title");
    let cancel_id = submission_id.clone();
    let cancel = button(t!("common.cancel"), ButtonVariant::Ghost)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            let _ = decide(s, &cancel_id, false, tx);
            tx.animated();
        })
        .build(k)
        .key("review-gate-cancel")
        .autofocus();
    let approve = button(t!("rune.review.dialog.approve"), ButtonVariant::Submit)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            let _ = decide(s, &submission_id, true, tx);
            tx.animated();
        })
        .build(k)
        .key("review-gate-approve");
    let card = dialog_card(p, DialogKind::Form)
        .key("review-gate-card")
        .role("dialog")
        .label(title.clone())
        .clip_soft(0.0)
        .modal_tx(true, |s: &mut App, tx: &mut Tx| {
            let _ = super::dismiss(s, tx);
            tx.animated();
        })
        .child(
            col()
                .key("review-gate-header")
                .w_full()
                .padding(16.0)
                .gap(4.0)
                .child(text(title).font(TITLE).color(p.text))
                .child(text(t!("rune.review.dialog.description")).font(BODY).color(p.muted).wrap().w_full()),
        )
        .child(row().key("review-gate-footer").w_full().padding(16.0).gap(8.0).child(spacer()).child(cancel).child(approve));
    sized_modal("review-gate", p, DialogSize::Normal, Fit::Content, dialog_window(cx, s.effective_zoom()), card)
}
