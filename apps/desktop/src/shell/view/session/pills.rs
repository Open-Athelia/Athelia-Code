//! Composer-activity pills above the timeline: isolated region caching and semantic hashing.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};

use rune::{El, el, row};

use crate::palette::Pal;
use crate::App;

use super::stack_region_key;

/// Deterministic semantic fingerprint of visible plugin composer pills for `id` (label, title,
/// icon, tone, rows, VM id, open menu state, and - only when a plugin pill is shown -
/// `pill_tip_ver`), keeping `session-content-{target}` warm across unchanged `plugin:goal` churn.
fn plugin_pills_semantic_hash(s: &App, id: &str, pill_tip_ver: u64) -> u64 {
    let plugins = rune::Tracked::untracked(&s.plugins);
    let mut h = DefaultHasher::new();
    let mut any_shown = false;
    for ((key, sid), entry) in plugins.pill_answers.borrow().iter() {
        if sid != id {
            continue;
        }
        let Some(view) = entry.value.as_ref() else {
            continue;
        };
        any_shown = true;
        (
            *key,
            entry.vm,
            view.label.as_str(),
            view.title.as_deref(),
            view.icon.as_deref(),
            view.tone.map(|t| t.as_str()),
        )
            .hash(&mut h);
        if let Some(rows) = view.rows.as_ref() {
            rows.len().hash(&mut h);
            for row in rows {
                (
                    row.id.as_str(),
                    row.label.as_str(),
                    row.icon.as_deref(),
                    row.tone.map(|t| t.as_str()),
                    row.detail.as_deref(),
                )
                    .hash(&mut h);
            }
        }
    }
    if !any_shown {
        return 0;
    }
    let open_pill = match &plugins.overlay {
        crate::plugin_host::Overlay::PillMenu {
            plugin,
            id: pill_id,
            anchor,
            ..
        } => Some((plugin.as_ref(), pill_id.as_str(), anchor.as_str())),
        _ => None,
    };
    (open_pill, pill_tip_ver).hash(&mut h);
    h.finish().max(1)
}

/// Isolates [`pills`] in its own `"session-pills-{id}"` region keyed without `shown_stamp` or
/// `s.line_hold` while LRU-caching exact pill count and semantic revision so empty frames skip
/// mounting an empty pill group and unchanged pill frames keep `session-content-{target}` warm.
pub(super) fn pills_region(
    s: &App,
    p: &Pal,
    id: &str,
    pills_inputs: impl std::hash::Hash,
    native_pills_inputs: impl std::hash::Hash,
    pill_tip_ver: u64,
) -> (usize, Vec<El>, u64) {
    const CAP: usize = 32;
    thread_local! {
        static PRESENT: RefCell<VecDeque<(u64, usize, u64)>> = const { RefCell::new(VecDeque::new()) };
    }
    let store_present = |key: u64, n: usize, rev: u64| {
        PRESENT.with_borrow_mut(|entries| {
            if let Some(pos) = entries.iter().position(|(k, _, _)| *k == key) {
                entries.remove(pos);
            } else if entries.len() >= CAP {
                entries.pop_front();
            }
            entries.push_back((key, n, rev));
        });
    };
    let semantic_rev = |n: usize| -> u64 {
        if n == 0 {
            return 0;
        }
        let mut sh = DefaultHasher::new();
        (
            n,
            &native_pills_inputs,
            plugin_pills_semantic_hash(s, id, pill_tip_ver),
        )
            .hash(&mut sh);
        sh.finish().max(1)
    };
    // Keep enclosing `page` subscribed to `SHELLS` and `TODO_OPEN` even on cached-empty
    // early returns so pill openings/toggles always invalidate.
    let _ = (
        s.kernel.slots.get(&crate::subagents::SHELLS),
        s.kernel.slots.get(&crate::todos::TODO_OPEN),
    );
    let mut h = DefaultHasher::new();
    pills_inputs.hash(&mut h);
    let key = h.finish();
    let cached = PRESENT.with_borrow_mut(|entries| {
        let pos = entries.iter().position(|(k, _, _)| *k == key)?;
        let entry = entries.remove(pos)?;
        entries.push_back(entry);
        Some((entry.1, entry.2))
    });
    if matches!(cached, Some((0, _))) {
        return (0, Vec::new(), 0);
    }
    let built_count = Cell::new(None);
    let (mut pills_key_buf, mut pills_key_owned) = ([0u8; 160], String::new());
    let pills_region_key = stack_region_key(
        &mut pills_key_buf,
        &mut pills_key_owned,
        "session-pills-",
        id,
    );
    let region_el = rune::region_with(pills_region_key, &pills_inputs, || {
        let built = pills(s, p, id);
        built_count.set(Some(built.len()));
        row()
            .key(pills_region_key)
            .shrink()
            .min_w(0.0)
            .center_y()
            .children(built)
    });
    let (count, rev) = match built_count.get() {
        Some(n) => {
            let rev = semantic_rev(n);
            store_present(key, n, rev);
            (n, rev)
        }
        None => match cached {
            Some((n, rev)) => (n, rev),
            None => {
                let n = pills(s, p, id).len();
                let rev = semantic_rev(n);
                store_present(key, n, rev);
                (n, rev)
            }
        },
    };
    if count > 0 {
        (count, vec![region_el], rev)
    } else {
        (0, Vec::new(), 0)
    }
}

/// The pills over the composer: the subagent capsule, then the todo pill beside it.
pub(super) fn pills(s: &App, p: &Pal, id: &str) -> Vec<El> {
    // Background activity's Hidden takes the running work's capsule away (`activity-chips.tsx`).
    let capsule = (s.settings.background_activity != crate::settings::BackgroundActivity::Off)
        .then(|| crate::subagents::capsule(s, p, id))
        .flatten();
    let gap = if capsule.is_some() {
        crate::jump::GAP
    } else {
        0.0
    };
    // The timeline's edge rises over their row first, so a pill fades in only once nothing is
    // under it, and goes at once so the edge can come back down (t1129).
    let enter = |pill: El| {
        pill.transition(rune::Transition::asymmetric(
            rune::Transition::opacity(),
            rune::Transition::none(),
        ))
        .enter_delay(PILL_WAIT)
    };
    let todo = crate::todos::pill(s, p, id).map(|t| t.ml(gap));
    let plugin_pills = crate::plugin_host::pill_views(s, p, id);
    let own_count = usize::from(capsule.is_some()) + usize::from(todo.is_some());
    let total = own_count + plugin_pills.len();
    if total == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(total);
    if let Some(c) = capsule {
        out.push(enter(c));
    }
    if let Some(t) = todo {
        out.push(enter(t));
    }
    // Plugins' pills follow the app's (`SessionPluginPills`), 8 apart.
    let gap = if own_count == 0 { 0.0 } else { 8.0 };
    // Keep each plugin pill's `region_with` placeholder unmodified for Rune's `same_root_el`
    // flattened-node reuse by applying margin and enter transition to a thin keyed wrapper.
    for (k, pill) in plugin_pills.into_iter().enumerate() {
        let wrap_key = pill.key_ref().map_or_else(
            || format!("plugin-pill-wrap-{id}-{k}"),
            |name| format!("{name}-wrap"),
        );
        out.push(enter(
            el().key(wrap_key)
                .shrink()
                .min_w(0.0)
                .ml(if k == 0 { gap } else { 8.0 })
                .child(pill),
        ));
    }
    out
}

/// How long the timeline's edge takes to clear the pills' row (the page's spring).
const PILL_WAIT: f32 = 0.3;
