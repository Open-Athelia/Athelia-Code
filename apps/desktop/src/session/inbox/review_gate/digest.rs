//! Deterministic local digests binding a held desktop submission to its exact draft and prompt.
//! These are local binding values only: never durable server sequences or fabricate-able ids.

use sha2::{Digest, Sha256};
use serde_json::Value;

use opencode_kit::client::Prompt;
use opencode_kit::quote::PromptComment;

use crate::App;

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest.iter() {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Canonical digest of one composer draft as the user sees it: text, pills, inline files, path
/// attachments, context selections, quotes, attached secret metadata and the picked agent/model.
pub(crate) fn composer_digest(app: &App) -> String {
    let mut h = Sha256::new();
    feed_str(&mut h, &app.composer.text);
    for (range, id) in app.composer.pills() {
        feed_u64(&mut h, range.start as u64);
        feed_u64(&mut h, range.end as u64);
        feed_str(&mut h, id);
    }
    feed_u64(&mut h, app.composer_ext.attach.files.len() as u64);
    for file in &app.composer_ext.attach.files {
        feed_str(&mut h, &file.name);
        feed_str(&mut h, &file.mime);
        match &file.media {
            Some(media) => {
                feed_u64(&mut h, 1);
                feed_str(&mut h, media);
            }
            None => feed_u64(&mut h, 0),
        }
        feed_bytes(&mut h, &file.bytes);
    }
    feed_u64(&mut h, app.composer_ext.attach.paths.len() as u64);
    for path in &app.composer_ext.attach.paths {
        hash_value(&mut h, &path.json());
    }
    feed_u64(&mut h, app.composer_ext.attach.context.len() as u64);
    for context in &app.composer_ext.attach.context {
        feed_str(&mut h, &context.path);
        feed_u64(&mut h, u64::from(context.start));
        feed_u64(&mut h, u64::from(context.end));
    }
    let quotes = app
        .kernel
        .slots
        .try_untracked(&crate::quote::QUOTE)
        .map(|q| q.quotes())
        .unwrap_or_default();
    feed_u64(&mut h, quotes.len() as u64);
    for quote in &quotes {
        hash_value(&mut h, &quote.json());
    }
    let secrets = crate::session::composer::secrets::capture(app);
    feed_u64(&mut h, secrets.len() as u64);
    for secret in &secrets {
        hash_value(&mut h, &serde_json::to_value(secret).unwrap_or(Value::Null));
    }
    let (agent, model) = crate::pickers::PickerHost::picked_choice(app);
    match agent.as_deref() {
        Some(agent) => {
            feed_u64(&mut h, 1);
            feed_str(&mut h, agent);
        }
        None => feed_u64(&mut h, 0),
    }
    hash_value(&mut h, &serde_json::to_value(&model).unwrap_or(Value::Null));
    hex_finish(h)
}

/// Digest of one pending quote/comment card, used as the draft anchor for a held comment send.
pub(crate) fn comment_digest(comment: &PromptComment) -> String {
    let mut h = Sha256::new();
    hash_value(&mut h, &comment.json());
    hex_finish(h)
}

/// Digest of a built prompt's semantic fields (the id is bound separately), including the inline
/// attachment bytes that `serde(skip)` omits from the wire body.
pub(crate) fn prompt_digest(prompt: &Prompt) -> String {
    let mut h = Sha256::new();
    let mut value = serde_json::to_value(prompt).unwrap_or(Value::Null);
    if let Some(obj) = value.as_object_mut() {
        obj.remove("id");
    }
    hash_value(&mut h, &value);
    for file in &prompt.files {
        match &file.inline {
            Some(inline) => {
                feed_u64(&mut h, 1);
                feed_str(&mut h, &inline.mime);
                feed_bytes(&mut h, &inline.bytes);
            }
            None => feed_u64(&mut h, 0),
        }
    }
    hex_finish(h)
}

/// Exact request equality ignoring the regenerated prompt id: every user-visible and wire field
/// and every inline byte must match.
pub(crate) fn prompt_matches(held: &Prompt, candidate: &Prompt) -> bool {
    held.text == candidate.text
        && held.files == candidate.files
        && held.delivery == candidate.delivery
        && held.agents == candidate.agents
        && held.skills == candidate.skills
        && held.display_text == candidate.display_text
        && held.attachments == candidate.attachments
        && held.command == candidate.command
        && held.comments == candidate.comments
        && held.agent == candidate.agent
        && held.model == candidate.model
        && held.secrets == candidate.secrets
}

/// No typed text, attachments, context, quotes or attached secret metadata remain in the draft.
pub(crate) fn draft_is_empty(app: &App) -> bool {
    app.composer.text.is_empty()
        && app.composer_ext.attach.files.is_empty()
        && app.composer_ext.attach.paths.is_empty()
        && app.composer_ext.attach.context.is_empty()
        && !app.kernel.slots.untracked(&crate::quote::QUOTE).any()
        && crate::session::composer::secrets::capture(app).is_empty()
}

fn hash_value(h: &mut Sha256, value: &Value) {
    match value {
        Value::Null => feed_u64(h, 0),
        Value::Bool(flag) => {
            feed_u64(h, 1);
            feed_u64(h, u64::from(*flag));
        }
        Value::Number(number) => {
            feed_u64(h, 2);
            feed_str(h, &number.to_string());
        }
        Value::String(text) => {
            feed_u64(h, 3);
            feed_str(h, text);
        }
        Value::Array(items) => {
            feed_u64(h, 4);
            feed_u64(h, items.len() as u64);
            for item in items {
                hash_value(h, item);
            }
        }
        Value::Object(map) => {
            feed_u64(h, 5);
            feed_u64(h, map.len() as u64);
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_unstable();
            for key in keys {
                feed_str(h, key);
                if let Some(value) = map.get(key) {
                    hash_value(h, value);
                }
            }
        }
    }
}

fn feed_u64(h: &mut Sha256, value: u64) {
    h.update(value.to_le_bytes());
}

fn feed_bytes(h: &mut Sha256, bytes: &[u8]) {
    feed_u64(h, bytes.len() as u64);
    h.update(bytes);
}

fn feed_str(h: &mut Sha256, text: &str) {
    feed_bytes(h, text.as_bytes());
}

fn hex_finish(h: Sha256) -> String {
    let digest = h.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest.iter() {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}
