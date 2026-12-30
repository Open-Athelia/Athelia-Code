//! Native Connect Athelia wizard, required-connection state, and Settings status surfaces.

use opencode_ui::dialog::TITLE;
use opencode_ui::focus::FocusExt;
use opencode_ui::palette::{kit, Pal};
use opencode_ui::widgets::{BODY, DialogKind, DialogSize, Fit, button, dialog_card, dialog_window, sized_modal};
use rune::{Cx, El, TextStyle, Tx, col, row, spacer, text};
use rune_kit::ButtonVariant;

use crate::App;
use crate::pickers::PickerHost as _;
use crate::view::athelia_design as design;

use super::types::*;
use super::{
    DeliveryBlock, INFERENCE_SLOT, cancel_connect, close_connect, continue_connect, dialog_open, disconnect, open_connect, reconcile_now,
};

const SMALL: TextStyle = TextStyle::new(12.0, 440.0).lh(17.0);
const LABEL: TextStyle = TextStyle::new(12.0, 530.0).lh(16.0);
const MONO: TextStyle = TextStyle::new(12.0, 520.0).lh(17.0).mono();

/// Tracked read of the inference slot for render-time status surfaces (the Settings account card,
/// the open Connect dialog, and the draft welcome card). Inference events write through
/// `try_get_mut`, so a tracked read here refreshes pending, denied, failed, cancelled, connected
/// and disconnected states without waiting for an unrelated account profile update. Background
/// helpers outside `view` keep using untracked reads.
fn ui_slot(s: &App) -> Option<&Inference> {
    s.kernel.slots.try_get(&INFERENCE_SLOT)
}

fn ui_state(s: &App) -> Option<&State> {
    ui_slot(s).map(|inf| &inf.state)
}

fn action_button(p: &Pal, key: &str, label: &str, primary: bool, disabled: bool, on_press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    let mut b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .focusable(!disabled)
        .h(28.0)
        .px(11.0)
        .center_y()
        .radius(7.0)
        .focus_inset(p)
        .child(
            text(label.to_owned())
                .font(LABEL)
                .color(if disabled { p.faint } else if primary { p.q.submit_text } else { p.text }),
        );
    if disabled {
        b = b.opacity(0.5).disabled(true);
    } else {
        b = b.on_press(on_press).hover(p.hover).press(p.pressed);
        b = if primary { b.fill(p.q.submit) } else { b.border(1.0, p.border_muted).fill(p.layer2) };
    }
    b
}

fn dialog_button(p: &Pal, key: &str, label: &str, variant: ButtonVariant, on_press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    let key = key.to_owned();
    let label = label.to_owned();
    button(label, variant)
        .on_press(move |s: &mut App, tx: &mut Tx| on_press(s, tx))
        .build(&kit(p))
        .key(key)
}

fn host_of(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_else(|| "configured browser page".to_owned())
}

fn maybe_notice(p: &Pal, notice: Option<&str>) -> Option<El> {
    notice.filter(|n| !n.trim().is_empty()).map(|n| {
        text(n.to_owned())
            .key("athelia-connect-notice")
            .font(SMALL)
            .color(p.warning)
            .wrap()
            .w_full()
    })
}

fn state_actions(s: &App, p: &Pal) -> (String, String, Vec<El>) {
    let Some(state) = ui_state(s) else {
        return ("Sign in to Athelia".to_owned(), "Checking account and connection.".to_owned(), Vec::new());
    };
    match state {
        State::Checking | State::Restoring { .. } => (
            "Checking Athelia".to_owned(),
            "Verifying your saved account and connection.".to_owned(),
            Vec::new(),
        ),
        State::Disconnected { notice, .. } => {
            let configured = crate::account::http::configured_endpoint().is_some() && crate::account::http::configured_web_origin().is_some();
            let mut actions = Vec::new();
            if configured {
                actions.push(action_button(p, "athelia-connect-start", "Sign in with browser", true, false, |s, tx| continue_connect(s, tx)));
            }
            actions.push(action_button(p, "athelia-connect-close", "Not now", false, false, |s, tx| close_connect(s, tx)));
            (
                "Sign in to Athelia".to_owned(),
                notice.clone().unwrap_or_else(|| {
                    if configured {
                        "Sign in with your browser and approve Athelia inference. Your draft is kept; no message is sent yet.".to_owned()
                    } else {
                        "Athelia sign-in is unavailable: no trusted account address is configured. For local preview, launch with start-local-preview.cmd; otherwise set ATHELIA_ACCOUNT_URL to an explicit trusted endpoint.".to_owned()
                    }
                }),
                actions,
            )
        }
        State::StartingBrowser { .. } => (
            "Opening your browser".to_owned(),
            "Preparing a secure browser sign-in and consent page.".to_owned(),
            vec![action_button(p, "athelia-connect-cancel", "Cancel", false, false, |s, tx| cancel_connect(s, tx))],
        ),
        State::WaitingBrowser { flow, .. } => (
            "Finish signing in in your browser".to_owned(),
            format!(
                "Sign in or create your Athelia account and approve the consent page at {}. You do not need to type or copy a code.",
                host_of(&flow.authorize_url)
            ),
            vec![
                action_button(p, "athelia-connect-cancel", "Cancel", false, false, |s, tx| cancel_connect(s, tx)),
            ],
        ),
        State::Exchanging { .. } => (
            "Connecting Athelia".to_owned(),
            "Verifying the browser approval and securing your device connection.".to_owned(),
            vec![action_button(p, "athelia-connect-cancel", "Cancel", false, false, |s, tx| cancel_connect(s, tx))],
        ),
        State::Applying { pending, stage } => {
            let detail = match stage {
                ApplyStage::Reloading => "Preparing the Athelia provider for the managed local workspace.".to_owned(),
                ApplyStage::WaitingForIdle { .. } => {
                    "Your connection is secured. Setup will apply safely after the current response finishes; no active turn is interrupted.".to_owned()
                }
            };
            (
                if matches!(stage, ApplyStage::WaitingForIdle { .. }) { "Waiting for current response" } else { "Applying connection" }.to_owned(),
                format!("{} Key prefix: {}.", detail, pending.key.prefix),
                vec![action_button(p, "athelia-connect-hide", "Hide", false, false, |s, tx| close_connect(s, tx))],
            )
        }
        State::Connected { key, notice, .. } => (
            "Athelia connected".to_owned(),
            notice.clone().unwrap_or_else(|| format!("Connected with a separate device-bound key ({}). Requests use your existing plan limits and usage.", key.prefix)),
            vec![
                action_button(p, "athelia-connect-disconnect", "Disconnect", false, false, |s, tx| disconnect(s, tx)),
                action_button(p, "athelia-connect-close", "Done", true, false, |s, tx| close_connect(s, tx)),
            ],
        ),
        State::Blocked { kind, .. } => (
            "Athelia connection unavailable".to_owned(),
            kind.message().to_owned(),
            vec![
                action_button(p, "athelia-connect-retry", "Retry", true, false, |s, tx| reconcile_now(s, tx)),
                action_button(p, "athelia-connect-close", "Close", false, false, |s, tx| close_connect(s, tx)),
            ],
        ),
        State::Disconnecting { .. } => (
            "Disconnecting Athelia".to_owned(),
            "Revoking the inference key on the server. Your account sign-in is kept.".to_owned(),
            vec![action_button(p, "athelia-connect-hide", "Hide", false, false, |s, tx| close_connect(s, tx))],
        ),
    }
}

pub(super) fn dialog(s: &App, cx: &mut Cx<App>) -> Vec<El> {
    // Gate while closed without subscribing the window region, then take a tracked slot read once
    // open so every inference transition repaints the dialog.
    let open = s.kernel.slots.try_untracked(&INFERENCE_SLOT).is_some_and(|inf| inf.dialog == Dialog::Open);
    if !open {
        return Vec::new();
    }
    let Some(inf) = ui_slot(s) else { return Vec::new() };
    let p: &Pal = &crate::palette::pal(s.dark(cx));
    let (title, body, actions) = state_actions(s, p);
    let mut content = col()
        .key("athelia-connect-content")
        .w_full()
        .gap(10.0)
        .padding(16.0)
        .child(
            col()
                .key("athelia-connect-header")
                .w_full()
                .gap(4.0)
                .child(text(title.clone()).font(TITLE).color(p.text))
                .child(text(body).font(BODY).color(p.muted).wrap().w_full()),
        );
    if matches!(inf.state, State::Disconnected { .. }) {
        let key_storage_copy = if crate::account::http::memory_credentials_enabled() {
            "This preview run keeps the key only in memory; it is cleared when you quit or disconnect, and is supplied only to this app's managed local service."
        } else {
            "The key is stored in your system credential store and supplied only to this app's managed local service, never in prompts, URLs, logs or config."
        };
        content = content.child(
            col()
                .key("athelia-connect-consent-copy")
                .w_full()
                .gap(3.0)
                .child(text("• Sign in or create your Athelia account in your browser.").font(SMALL).color(p.muted).wrap())
                .child(text("• One clear consent covers read-only account access and Athelia inference.").font(SMALL).color(p.muted).wrap())
                .child(text("• Inference uses a separate device-bound key with your existing plan limits, metering and billing; no billing change is made here.").font(SMALL).color(p.muted).wrap())
                .child(text(key_storage_copy).font(SMALL).color(p.muted).wrap()),
        );
    }
    if let State::Connected { key, .. } = &inf.state {
        content = content.child(
            row()
                .key("athelia-connect-key")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(design::tonal_chip(p, "Device-bound inference key".to_owned(), p.accent))
                .child(text(key.prefix.clone()).font(MONO).color(p.text)),
        );
    }
    let dismiss = dialog_button(p, "athelia-connect-dismiss", "Close", ButtonVariant::Ghost, |s, tx| close_connect(s, tx));
    let mut footer = row().key("athelia-connect-footer").w_full().padding(16.0).gap(8.0).child(dismiss).child(spacer());
    for action in actions {
        footer = footer.child(action);
    }
    let card = dialog_card(p, DialogKind::Form)
        .key("athelia-connect-card")
        .role("dialog")
        .label(title)
        .clip_soft(0.0)
        .modal_tx(true, |s, tx| close_connect(s, tx))
        .child(content)
        .child(footer);
    sized_modal("athelia-connect", p, DialogSize::Large, Fit::Content, dialog_window(cx, s.effective_zoom()), card)
}

fn shell_button(p: &Pal, key: &str, label: &str, primary: bool, disabled: bool, on_press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    action_button(p, key, label, primary, disabled, on_press)
}

/// Prominent first-run welcome card shown on the new-session surface until inference is connected.
pub(crate) fn welcome(s: &App, p: &Pal) -> Option<El> {
    let state = ui_state(s);
    if super::is_connected(s) {
        return None;
    }
    let (title, body) = if !s.live() || !crate::servers::sidecar::provider_injection_supported() {
        (
            "Sign in to Athelia".to_owned(),
            "Sign-in requires the managed local workspace with a valid trusted account address. Local browsing and files still work.".to_owned(),
        )
    } else {
        let (label, body, _) = state_actions(s, p);
        (label, body)
    };
    let connectable_state = matches!(state, Some(State::Disconnected { .. } | State::Blocked { .. }));
    let can_connect = connectable_state
        && s.live()
        && crate::servers::sidecar::provider_injection_supported()
        && crate::account::http::configured_endpoint().is_some()
        && crate::account::http::configured_web_origin().is_some();
    let button_label = if dialog_open(s) && !super::is_connected(s) { "Open sign-in" } else { "Sign in with browser" };
    let on_press: fn(&mut App, &mut Tx) = if dialog_open(s) || !can_connect { open_connect } else { continue_connect };
    let mut card = design::card_surface(p)
        .key("athelia-welcome-connect")
        .role("region")
        .label("Athelia sign-in".to_owned())
        .w_full()
        .padding(18.0)
        .gap(10.0)
        .child(
            row()
                .key("athelia-welcome-head")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(design::tonal_chip(p, "Athelia account".to_owned(), p.accent))
                .child(text(title).font(opencode_ui::style::UI_MED).color(p.text).grow(1.0)),
        )
        .child(text(body).font(BODY).color(p.muted).wrap().w_full())
        .child(
            text("Your browser handles sign-in (email, Google or GitHub) and one clear consent. There is no code to type, copy or compare.")
                .font(SMALL)
                .color(p.muted)
                .wrap()
                .w_full(),
        );
    if let Some(notice) = maybe_notice(p, match state {
        Some(State::Disconnected { notice, .. }) => notice.as_deref(),
        _ => None,
    }) {
        card = card.child(notice);
    }
    let mut actions = row().key("athelia-welcome-actions").w_full().gap(8.0).center_y();
    if can_connect {
        actions = actions.child(shell_button(p, "athelia-welcome-continue", button_label, true, false, on_press));
    }
    if dialog_open(s) {
        actions = actions.child(shell_button(p, "athelia-welcome-open", "Sign-in details", false, false, open_connect));
    }
    card = card.child(actions);
    Some(card)
}

/// Plain required-connection banner shown above composers/session docks. Never replaces or clears
/// the draft, and never sends a request.
pub(crate) fn required_banner(s: &App, p: &Pal) -> Option<El> {
    if super::is_connected(s) && !matches!(super::delivery_block(s, Some(&s.selection().model)), Some(DeliveryBlock::Connection | DeliveryBlock::Model)) {
        return None;
    }
    let block = super::delivery_block(s, Some(&s.selection().model))?;
    match block {
        DeliveryBlock::Limit => None,
        DeliveryBlock::Connection => {
            let (mut title, mut detail, can_connect) = super::required_connection_copy(s);
            let active_turn = matches!(&*s.route, crate::Route::Session { id, .. } if s.busy(id));
            if active_turn && matches!(s.kernel.slots.try_untracked(&INFERENCE_SLOT).map(|i| &i.state), Some(State::Disconnected { .. } | State::Blocked { .. })) {
                title = "Athelia connection required for the next message".to_owned();
                detail = "This response keeps running. Reconnect in your browser to send another message; your draft and history are preserved.".to_owned();
            }
            let busy = matches!(
                s.kernel.slots.try_untracked(&INFERENCE_SLOT).map(|i| &i.state),
                Some(State::Connected { .. } | State::Blocked { .. })
            );
            let mut banner = design::card_surface(p)
                .key("athelia-required-connection")
                .role("status")
                .w_full()
                .max_w(session_view::style::dock_w())
                .padding(10.0)
                .gap(4.0)
                .child(text(title).font(LABEL).color(p.text).wrap().w_full())
                .child(text(detail).font(SMALL).color(p.muted).wrap().w_full());
            if can_connect && s.live() {
                let label = if dialog_open(s) { "Open sign-in" } else { "Sign in with browser" };
                let on_press: fn(&mut App, &mut Tx) = if dialog_open(s) { open_connect } else { continue_connect };
                banner = banner.child(
                    row().key("athelia-required-actions").gap(8.0).child(shell_button(p, "athelia-required-continue", label, true, false, on_press)),
                );
            } else if busy && dialog_open(s) {
                banner = banner.child(
                    row().key("athelia-required-actions").gap(8.0).child(shell_button(p, "athelia-required-open", "Sign-in details", false, false, open_connect)),
                );
            }
            Some(banner)
        }
        DeliveryBlock::Model => Some(
            design::card_surface(p)
                .key("athelia-required-model")
                .role("status")
                .w_full()
                .max_w(session_view::style::dock_w())
                .padding(10.0)
                .gap(4.0)
                .child(text("Choose an Athelia model to send").font(LABEL).color(p.text))
                .child(
                    text("Only connected Athelia provider models can send requests in this build. Your draft is preserved.")
                        .font(SMALL)
                        .color(p.muted)
                        .wrap()
                        .w_full(),
                ),
        ),
    }
}

/// Settings account-card section for the inference connection.
pub(crate) fn settings_section(s: &App, p: &Pal) -> El {
    let (title, body, actions) = state_actions(s, p);
    let mut section = col()
        .key("athelia-inference-settings")
        .w_full()
        .gap(6.0)
        .pt(8.0)
        .child(
            row()
                .key("athelia-inference-head")
                .w_full()
                .center_y()
                .gap(8.0)
                .child(text("Athelia inference").font(LABEL).color(p.text).grow(1.0))
                .child(design::tonal_chip(
                    p,
                    if super::is_connected(s) { "Connected" } else { "Not connected" }.to_owned(),
                    if super::is_connected(s) { p.accent } else { p.muted },
                )),
        )
        .child(text(title).font(SMALL).color(p.text).wrap().w_full())
        .child(text(body).font(SMALL).color(p.muted).wrap().w_full());
    if let Some(notice) = maybe_notice(p, match ui_state(s) {
        Some(State::Connected { notice, .. }) => notice.as_deref(),
        _ => None,
    }) {
        section = section.child(notice);
    }
    if !actions.is_empty() {
        section = section.child(row().key("athelia-inference-actions").w_full().gap(8.0).wrap().children(actions));
    }
    section
}


