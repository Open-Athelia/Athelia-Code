//! Observable Intelligence: Athelia's live execution surface for a session.
//!
//! Everything shown here comes from real transcript and run state:
//! - the Athelia state glyph reflects Idle / Processing / Executing / Waiting / Completed / Failed;
//! - the activity strip lists the latest turn's actual tool operations, their observed status,
//!   and durations only when both start and end timestamps exist in the transcript;
//! - the live stage under the strip follows the current operation with the real artifact it
//!   touches: the actual file content for reads, the real applied patch (or file content) for
//!   edits, and the actual command output for shell calls. It closes when the turn settles;
//! - operation history expands the same real operations, and follow mode only opens files that
//!   an actual read/edit touched, through the existing side-pane file infrastructure;
//! - no progress percentages, fabricated steps, reasoning text, or artificial delays are used.
//!
//! The strip sits under the session header and reserves a variable top inset in the timeline
//! (compact when Live activity is off) while its region rebuilds independently (1 Hz only while
//! an operation is live).

use rune::{AnimRate, LoopSpec};
use serde_json::json;

use super::*;

pub(crate) mod activity_preview;
mod activity_share;
mod check_summary;
mod turn;
mod stage_parse;
mod stage_view;
mod overlay;
pub(super) use turn::*;
pub(super) use stage_parse::*;
pub(super) use stage_view::*;
pub(super) use overlay::*;

/// Height reserved below the 48 pt header while detailed Live activity is present.
pub(super) const INSET: f32 = 104.0;
/// Height reserved when Live activity is off: essential status only.
pub(super) const COMPACT_INSET: f32 = 62.0;
/// Extra space reserved under the strip when the first authentic work event rail is visible.
pub(super) const LIVE_RAIL_INSET: f32 = 82.0;
const CARD_H: f32 = 74.0;
const CHECK_CARD_H: f32 = 90.0;
const COMPACT_CARD_H: f32 = 40.0;
const HISTORY_MAX_H: f32 = 210.0;
const STAGE_FILE_LINES: usize = 6;
const STAGE_DIFF_LINES: usize = 120;
const STAGE_SHELL_LINES: usize = 5;
const STAGE_OUTPUT_LIMIT: usize = 4096;

const GLOBAL: &str = "opencode.global.dat";
const VISIBILITY_KEY: &str = "athelia.execution.visibility";

const TITLE: TextStyle = TextStyle::new(13.0, 530.0).lh(18.0).tracking(-0.05);
const OP_FONT: TextStyle = TextStyle::new(12.0, 440.0).lh(16.0).tracking(-0.01);
const OP_ACTIVE: TextStyle = TextStyle::new(12.0, 530.0).lh(16.0).tracking(-0.01);
const META: TextStyle = TextStyle::new(11.0, 440.0)
    .lh(16.0)
    .tracking(0.02)
    .features("\"tnum\"");
const HISTORY_TITLE: TextStyle = TextStyle::new(12.0, 530.0).lh(16.0).tracking(-0.02);
const STAGE_PATH: TextStyle = TextStyle::new(12.0, 530.0).mono().lh(16.0);
const STAGE_CODE: TextStyle = TextStyle::new(11.5, 430.0).mono().lh(17.0);

/// Athelia's restrained intelligence mark: a fine ring, radial ticks, and a warm center point.
static ATHELIA_RING: Icon = Icon {
    name: "athelia-state-ring",
    view: 32.0,
    body: r##"<g fill="none" stroke="currentColor" stroke-linecap="round"><circle cx="16" cy="16" r="12" stroke-width="1" opacity="0.55"/><circle cx="16" cy="16" r="5.4" stroke-width="1" opacity="0.38"/><path d="M25.20 16.00L26.90 16.00M23.97 20.60L25.44 21.45M20.60 23.97L21.45 25.44M16.00 25.20L16.00 26.90M11.40 23.97L10.55 25.44M8.03 20.60L6.56 21.45M6.80 16.00L5.10 16.00M8.03 11.40L6.56 10.55M11.40 8.03L10.55 6.56M16.00 6.80L16.00 5.10M20.60 8.03L21.45 6.56M23.97 11.40L25.44 10.55" stroke-width="1.25" opacity="0.72"/></g>"##,
};

/// The brighter tick arc that turns slowly while Athelia is working (disabled for reduced motion).
static ATHELIA_ARC: Icon = Icon {
    name: "athelia-state-arc",
    view: 32.0,
    body: r##"<path d="M20.50 8.21L21.65 6.21M23.79 11.50L25.79 10.35M25.00 16.00L27.30 16.00M23.79 20.50L25.79 21.65M20.50 23.79L21.65 25.79" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>"##,
};

static ATHELIA_DOT: Icon = Icon {
    name: "athelia-state-dot",
    view: 32.0,
    body: r##"<circle cx="16" cy="16" r="2.35" fill="currentColor"/>"##,
};

static ATHELIA_DOT_SMALL: Icon = Icon {
    name: "athelia-state-dot-small",
    view: 32.0,
    body: r##"<circle cx="16" cy="16" r="1.6" fill="currentColor"/>"##,
};

static ATHELIA_CHECK: Icon = Icon {
    name: "athelia-state-check",
    view: 32.0,
    body: r##"<path d="M11.2 16.4L14.6 19.8L21.2 12.6" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"##,
};

static ATHELIA_BANG: Icon = Icon {
    name: "athelia-state-error",
    view: 32.0,
    body: r##"<path d="M16 11.4L16 16.8" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/><circle cx="16" cy="20.4" r="1.25" fill="currentColor"/>"##,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Visibility {
    pub live: bool,
    pub follow: bool,
    /// The active file is held while set; auto-follow will not replace the side tab.
    pub pinned: bool,
    /// The operation-history card below the strip is expanded.
    pub history: bool,
}

impl Default for Visibility {
    fn default() -> Self {
        Self::load()
    }
}

impl Visibility {
    fn load() -> Self {
        let value = crate::storage::json(GLOBAL, VISIBILITY_KEY);
        let live = value
            .as_ref()
            .and_then(|v| v["live"].as_bool())
            .unwrap_or(true);
        let follow = value
            .as_ref()
            .and_then(|v| v["follow"].as_bool())
            .unwrap_or(false);
        Self {
            live,
            follow,
            pinned: false,
            history: false,
        }
    }

    fn persist(self, s: &App) {
        if s.persists() {
            crate::storage::set_json(
                GLOBAL,
                VISIBILITY_KEY,
                &json!({ "live": self.live, "follow": self.follow }),
            );
        }
    }
}

/// Per-window guards: the operation last auto-followed into the side pane, and the last live
/// stage file request (ensure/reload) already issued.
#[derive(Default)]
pub(crate) struct FollowState {
    pub last: Option<String>,
    pub stage: Option<String>,
}

/// Per-window execution visibility preferences, isolated in kernel state slots.
pub(crate) static VISIBILITY: opencode_kernel::Slot<Visibility> = opencode_kernel::Slot::new();
/// Per-window auto-follow guards, isolated in kernel state slots.
pub(crate) static FOLLOW: opencode_kernel::Slot<FollowState> = opencode_kernel::Slot::new();

fn mutate_visibility(s: &mut App, f: impl FnOnce(&mut Visibility)) {
    let mut value = *s.kernel.slots.get(&VISIBILITY);
    f(&mut value);
    *s.kernel.slots.get_mut(&VISIBILITY) = value;
    value.persist(s);
}

fn toggle_live(s: &mut App, tx: &mut Tx) {
    mutate_visibility(s, |v| {
        v.live = !v.live;
        if !v.live {
            v.history = false;
        }
    });
    tx.instant();
}

fn toggle_follow(s: &mut App, tx: &mut Tx) {
    mutate_visibility(s, |v| {
        v.follow = !v.follow;
        v.pinned = false;
    });
    s.kernel.slots.get_mut(&FOLLOW).last = None;
    tx.instant();
}

fn toggle_pin(s: &mut App, tx: &mut Tx) {
    mutate_visibility(s, |v| v.pinned = !v.pinned);
    tx.instant();
}

fn toggle_history(s: &mut App, tx: &mut Tx) {
    mutate_visibility(s, |v| v.history = !v.history);
    tx.instant();
}

fn return_to_conversation(s: &mut App, tx: &mut Tx) {
    s.focus_composer(tx);
}

/// Whether the first authentic work-event rail is visible under the strip for this session.
/// Uses a cheap tail scan rather than building the full turn projection reserved for the overlay.
pub(super) fn shows_live_rail(s: &App, session: &str) -> bool {
    let vis = *s.kernel.slots.get(&VISIBILITY);
    if !vis.live || vis.history {
        return false;
    }
    has_live_ops(s, session)
}

/// Height the timeline must reserve for the strip: detailed or compact essential status, plus
/// the first authentic work-event rail when it is visible without opening History.
pub(super) fn inset(s: &App, session: &str) -> f32 {
    if s.kernel.slots.untracked(&VISIBILITY).live {
        INSET + if shows_live_rail(s, session) { LIVE_RAIL_INSET } else { 0.0 }
    } else {
        COMPACT_INSET
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(super) enum ExecState {
    Idle,
    Processing,
    Executing,
    Waiting,
    Completed,
    Failed,
}

impl ExecState {
    fn key(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Processing => "processing",
            Self::Executing => "executing",
            Self::Waiting => "waiting",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    fn active(self) -> bool {
        matches!(self, Self::Processing | Self::Executing | Self::Waiting)
    }
}

/// The dynamic Athelia symbol. State changes are immediate and truthful; only the tick arc of
/// Processing/Executing turns, and only when reduced motion is off.
pub(super) fn glyph(state: ExecState, size: f32, reduced_motion: bool, p: &Pal) -> El {
    let ink = match state {
        ExecState::Idle => p.faint,
        ExecState::Processing | ExecState::Executing | ExecState::Completed => p.accent,
        ExecState::Waiting | ExecState::Failed => p.warning,
    };
    let mut mark = el()
        .key(format!("athelia-glyph-{}", state.key()))
        .size(size, size)
        .shrink()
        .child(icon(&ATHELIA_RING, size).absolute(0.0, 0.0).color(ink));
    match state {
        ExecState::Idle => {
            mark = mark.child(
                icon(&ATHELIA_DOT_SMALL, size)
                    .absolute(0.0, 0.0)
                    .color(p.faint),
            );
        }
        ExecState::Processing | ExecState::Executing => {
            let speed = if state == ExecState::Executing {
                2.2
            } else {
                1.35
            };
            let mut arc = icon(&ATHELIA_ARC, size).absolute(0.0, 0.0).color(ink);
            if !reduced_motion {
                arc = arc.looping(LoopSpec::rotation(speed).fps(AnimRate::DEFAULT_ICON_FPS));
            }
            mark = mark
                .child(arc)
                .child(icon(&ATHELIA_DOT, size).absolute(0.0, 0.0).color(ink));
        }
        ExecState::Waiting => {
            mark = mark.child(icon(&ATHELIA_DOT, size).absolute(0.0, 0.0).color(ink));
        }
        ExecState::Completed => {
            mark = mark.child(icon(&ATHELIA_CHECK, size).absolute(0.0, 0.0).color(ink));
        }
        ExecState::Failed => {
            mark = mark.child(icon(&ATHELIA_BANG, size).absolute(0.0, 0.0).color(ink));
        }
    }
    mark
}
