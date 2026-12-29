//! Compact, read-only projection of the current turn's real tool outcomes.
//!
//! Command/file outcomes below are a local projection, not an IEF verification receipt: they never
//! infer test success or verified edits from exit codes, model text, or a diff. Command exits
//! (`exit 0`, failed, pending, unknown) and changed paths remain separate observations; none is a
//! verified outcome. `ToolPart` carries no session or turn id in the transcript model, so this
//! module reads the real `Transcript` directly (keyed by `Transcript::session`) and delimits the
//! turn by the last `Message::User`. Host-owned IEF provenance/receipts remain internal in
//! `session::ief`; ordinary UI shows no mechanism labels or internal account/algorithm detail.
//!
//! When the turn recorded changed paths, the summary row offers a keyboard-accessible action that
//! opens the native Review surface for the same displayed session through the existing
//! `App::show_review` path (wide Review tab or narrow Changes view). This is navigation to the
//! native review surface only; it makes no verification or permission claim.

use opencode_i18n::t;
use opencode_kit::model::{Message, Part, ToolPart, ToolStatus, Transcript};
use opencode_ui::focus::FocusExt;
use rune::{El, TextStyle, Tx, icon, row, text};
use rune_theme_opencode::icons as ic;

use crate::App;
use crate::palette::Pal;

/// Matches the execution strip's compact metadata typography.
const META: TextStyle = TextStyle::new(11.0, 440.0)
    .lh(16.0)
    .tracking(0.02)
    .features("\"tnum\"");

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct CheckSummary {
    pub commands_exited_zero: usize,
    pub commands_failed: usize,
    pub commands_pending: usize,
    pub commands_missing: usize,
    pub changed_files: usize,
}

impl CheckSummary {
    fn append_parts(&self, parts: &mut Vec<String>) {
        if self.commands_exited_zero > 0 {
            parts.push(format!(
                "{} ({})",
                t!("rune.athelia.execution.stage.exit", code = 0),
                self.commands_exited_zero
            ));
        }
        if self.commands_failed > 0 {
            parts.push(format!(
                "{} ({})",
                t!("rune.athelia.execution.stage.failed"),
                self.commands_failed
            ));
        }
        if self.commands_pending > 0 {
            parts.push(format!(
                "{} ({})",
                t!("ui.message.pending"),
                self.commands_pending
            ));
        }
        if self.commands_missing > 0 {
            parts.push(format!(
                "{} ({})",
                t!(
                    "rune.athelia.execution.stage.exit",
                    code = t!("common.unknown")
                ),
                self.commands_missing
            ));
        }
        if self.changed_files > 0 {
            parts.push(opencode_i18n::plural!(
                "ui.sessionTurn.diffs.changed",
                self.changed_files
            ));
        }
    }

    fn has_signal(&self) -> bool {
        self.commands_exited_zero
            + self.commands_failed
            + self.commands_pending
            + self.commands_missing
            + self.changed_files
            > 0
    }
}

/// One localized line of real tool outcomes, or `None` when the turn has no command/file signal.
pub(super) fn line(summary: Option<&CheckSummary>) -> Option<String> {
    let empty = CheckSummary::default();
    let mut parts = Vec::new();
    summary.unwrap_or(&empty).append_parts(&mut parts);
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" \u{00b7} "))
    }
}

fn is_command(name: &str) -> bool {
    matches!(name, "shell" | "bash")
}

/// Matches `session_view::tools::is_file_tool`'s edit, write and patch identity; a read is never
/// counted as a change, even if a payload carries unrelated file metadata.
fn is_file_change(name: &str) -> bool {
    matches!(
        name,
        "edit" | "multiedit" | "write" | "patch" | "apply_patch"
    )
}

fn count_command(summary: &mut CheckSummary, tool: &ToolPart) {
    let payload = tool.payload.summary();
    let exit = payload.exit();
    let status = payload.meta_status();
    let failed = matches!(tool.status, ToolStatus::Error)
        || payload.timeout
        || payload.interrupted
        || matches!(status, Some("timeout" | "killed"))
        || exit.is_some_and(|code| code != 0);
    let pending = matches!(tool.status, ToolStatus::Pending | ToolStatus::Running)
        || status == Some("running");
    if failed {
        summary.commands_failed += 1;
    } else if pending {
        summary.commands_pending += 1;
    } else if matches!(tool.status, ToolStatus::Completed) && exit == Some(0) {
        summary.commands_exited_zero += 1;
    } else {
        summary.commands_missing += 1;
    }
}

/// Summarizes the current turn of `transcript`, rejecting empty or mismatched session identity
/// and anonymous tool ids. Duplicate stable tool ids keep their latest transcript state.
pub(super) fn summarize(session_id: &str, transcript: &Transcript) -> Option<CheckSummary> {
    if session_id.trim().is_empty() || transcript.session.as_str() != session_id {
        return None;
    }
    let start = transcript
        .messages
        .iter()
        .rposition(|m| matches!(m, Message::User { .. }))?;
    let Message::User { id, .. } = &transcript.messages[start] else {
        return None;
    };
    if id.trim().is_empty() {
        return None;
    }

    let mut tools: rustc_hash::FxHashMap<&str, &ToolPart> = rustc_hash::FxHashMap::default();
    for msg in &transcript.messages[start + 1..] {
        let Message::Assistant(a) = msg else { continue };
        for part in a.parts.iter() {
            let Part::Tool(tool) = part else { continue };
            let tool: &ToolPart = tool;
            let tool_id: &str = &tool.id;
            if tool_id.trim().is_empty() {
                return None;
            }
            tools.insert(tool_id, tool);
        }
    }

    let mut summary = CheckSummary::default();
    let mut changed_paths: rustc_hash::FxHashSet<String> = rustc_hash::FxHashSet::default();
    for tool in tools.into_values() {
        let payload = tool.payload.summary();
        if is_command(tool.name.as_str()) {
            count_command(&mut summary, tool);
        }
        if tool.status == ToolStatus::Completed && is_file_change(tool.name.as_str()) {
            for file in payload.files() {
                let path: &str = &file.file;
                if !path.trim().is_empty() {
                    changed_paths.insert(path.to_owned());
                }
            }
        }
    }
    summary.changed_files = changed_paths.len();
    summary.has_signal().then_some(summary)
}

/// Whether the current displayed session can reach the native Review surface: same
/// active/displayed session, a real workspace directory, a resolved project and an available
/// review plugin.
fn review_available(s: &App, session: &str) -> bool {
    if session.is_empty() {
        return false;
    }
    let Some(active) = s.active_session_id() else {
        return false;
    };
    if active != session || s.displayed_session(active) != Some(session) {
        return false;
    }
    let Some(info) = s.session_untracked(session) else {
        return false;
    };
    !info.directory.is_empty()
        && crate::plugin_host::services::session::session_project_id(s, info).is_some()
        && rune::Tracked::untracked(&s.plugins).plugin_available("review")
}

/// The compact row appended under the live execution card's operation chips. When this turn
/// recorded changed paths, an accessible "Open review" button opens the existing native Review
/// surface for the same displayed/routed session in wide and narrow windows; it never claims
/// verification.
pub(super) fn view(
    s: &App,
    p: &Pal,
    line: Option<&str>,
    session: &str,
    check: Option<&CheckSummary>,
) -> Option<El> {
    let line = line?;
    let changed_files = check.map_or(0, |summary| summary.changed_files);
    let mut row_el = row()
        .key("exec-check-summary")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .help(line.to_owned())
        .child(
            text(line.to_owned())
                .font(META)
                .color(p.muted)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    if changed_files > 0 && review_available(s, session) {
        let label = t!("plugin.review.command.open").to_owned();
        let sid = session.to_owned();
        let open = label.clone();
        row_el = row_el.child(
            row()
                .key("exec-check-review")
                .role("button")
                .label(label.clone())
                .help(label.clone())
                .focusable(true)
                .h(20.0)
                .px(4.0)
                .gap(4.0)
                .center_y()
                .radius(4.0)
                .shrink()
                .focus_inset(p)
                .hover(p.hover)
                .press(p.pressed)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    let same = s
                        .active_session_id()
                        .is_some_and(|id| id == sid && s.displayed_session(id) == Some(sid.as_str()));
                    if same {
                        s.show_review(&sid, tx);
                    }
                })
                .child(icon(&ic::REVIEW, 12.0).color(p.accent).shrink())
                .child(text(open).font(META).color(p.accent).shrink()),
        );
    }
    Some(row_el)
}
