//! Retrying or editing a failed local prompt through the same native pre-outbox gate.

use super::{Phase, SendFailedHost, Sent, SlowSend, State, move_to_inbox, outbox};

/// Retry on a local prompt that failed: the same request, under its own id.
pub fn retry_send(host: &mut dyn SendFailedHost, id: &str) {
    let Some(sent) = host.unsent().get(id).filter(|s| s.state() == State::Failed).cloned() else { return };
    let Some(prompt) = sent.prompt.clone() else { return };
    if !host.is_fixture() && (!host.model_delivery_allowed() || !host.prompt_delivery_allowed(&prompt)) {
        host.on_model_delivery_blocked();
        return;
    }
    let write = host.send_write(&sent.session, prompt);
    if !host.is_fixture() && !host.write(write) {
        return;
    }
    if sent.inbox {
        move_to_inbox(host, &sent, false);
    }
    let by = host.peer_token();
    host.unsent_mut().note(Sent { phase: Phase::Sending { by, then: None, handoff: 0, slow: SlowSend::Unstamped }, ..sent });
}

/// Moves a local failed prompt back into an empty composer for editing.
pub fn edit_failed_send(host: &mut dyn SendFailedHost, id: &str) {
    let Some(sent) = host.unsent().get(id).filter(|s| s.state() == State::Failed).cloned() else { return };
    if !host.is_session_here(&sent.session) || !host.composer().text.is_empty() || host.composer_has_attachments() {
        return;
    }
    outbox::restore_draft(host, sent);
    host.composer_mut().focused = true;
}
