//! Explicit opt-in local sharing controls for the native work-activity card.
//! Default Off; the user presses Share activity on one displayed session to start the host-owned
//! read-only loopback broker. One-time link copying happens only on an explicit press and is
//! never logged or placed in a URL query; active status is truthful and token-free.

#[cfg(not(target_arch = "wasm32"))]
use opencode_i18n::t;
use opencode_ui::focus::FocusExt;
use rune::El;
#[cfg(not(target_arch = "wasm32"))]
use rune::{Tx, row, text};

use crate::palette::Pal;
use crate::App;

#[cfg(not(target_arch = "wasm32"))]
use super::{INSTANT, META};

/// Explicit local-sharing control shown only inside the user-opened work-activity card. Default
/// Off; pressing it starts or stops the native loopback broker for this displayed session.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn share_head_button(s: &App, p: &Pal, session: &str) -> Option<El> {
    use crate::session::local_activity_broker::{ShareState, share_state};
    let sharing = matches!(
        share_state(s, session),
        ShareState::AwaitingLink { .. } | ShareState::Granted
    );
    let label = if sharing {
        t!("rune.athelia.execution.share_stop")
    } else {
        t!("rune.athelia.execution.share")
    };
    let help = if sharing {
        t!("rune.athelia.execution.share_stop_help")
    } else {
        t!("rune.athelia.execution.share_help")
    };
    let sid = session.to_owned();
    let mut button = row()
        .key("exec-activity-share")
        .role("button")
        .label(label.clone())
        .help(help)
        .focusable(true)
        .h(24.0)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .radius(8.0)
        .hover_motion(INSTANT, INSTANT)
        .focus_inset(p)
        .child(
            text(label)
                .font(META)
                .color(if sharing { p.accent } else { p.muted }),
        )
        .on_press(move |s: &mut App, tx: &mut Tx| toggle_share(s, tx, &sid));
    if sharing {
        button = button.fill(p.layer2);
    } else {
        button = button.hover(p.hover).press(p.pressed);
    }
    Some(button)
}

#[cfg(target_arch = "wasm32")]
pub(super) fn share_head_button(_s: &App, _p: &Pal, _session: &str) -> Option<El> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn toggle_share(s: &mut App, tx: &mut Tx, session: &str) {
    use crate::session::local_activity_broker::{ShareState, disable, enable_for_session, share_state};
    let sharing = matches!(
        share_state(s, session),
        ShareState::AwaitingLink { .. } | ShareState::Granted
    );
    if sharing {
        disable(s);
    } else {
        disable(s);
        if !enable_for_session(s, session) {
            crate::status_toast::fail(
                s,
                t!("rune.athelia.execution.share_failed_title"),
                t!("rune.athelia.execution.share_failed_description"),
            );
        }
    }
    tx.instant();
}

/// One-time link copy row (secret copied only on explicit press, never displayed or logged) and
/// truthful active-sharing status. Nothing renders in the default Off state.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn share_status(s: &App, p: &Pal, session: &str) -> Option<El> {
    use crate::session::local_activity_broker::{ShareState, share_state};
    match share_state(s, session) {
        ShareState::Off | ShareState::OtherSession => None,
        ShareState::Granted => Some(
            row()
                .key("exec-activity-share-status")
                .w_full()
                .center_y()
                .gap(8.0)
                .padding(8.0)
                .radius(10.0)
                .fill(p.layer2)
                .child(
                    text(t!("rune.athelia.execution.share_active"))
                        .font(META)
                        .color(p.muted)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        ),
        ShareState::AwaitingLink { link_json } => {
            let copy = row()
                .key("exec-activity-share-copy")
                .role("button")
                .label(t!("rune.athelia.execution.share_copy_link").to_owned())
                .help(t!("rune.athelia.execution.share_copy_help").to_owned())
                .focusable(true)
                .h(24.0)
                .px(6.0)
                .center_y()
                .radius(8.0)
                .hover_motion(INSTANT, INSTANT)
                .focus_inset(p)
                .child(
                    text(t!("rune.athelia.execution.share_copy_link"))
                        .font(META)
                        .color(p.accent),
                )
                .hover(p.hover)
                .press(p.pressed)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    tx.copy(link_json.clone());
                    crate::status_toast::succeed(
                        s,
                        t!("rune.athelia.execution.share_copied_title"),
                        t!("rune.athelia.execution.share_copied_description"),
                    );
                });
            Some(
                row()
                    .key("exec-activity-share-status")
                    .w_full()
                    .center_y()
                    .gap(8.0)
                    .padding(8.0)
                    .radius(10.0)
                    .fill(p.layer2)
                    .child(
                        text(t!("rune.athelia.execution.share_link_ready"))
                            .font(META)
                            .color(p.muted)
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(copy),
            )
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) fn share_status(_s: &App, _p: &Pal, _session: &str) -> Option<El> {
    None
}
