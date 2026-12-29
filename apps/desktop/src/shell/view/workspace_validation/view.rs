//! Workspace-check UI: readiness summary, card, tags/buttons and runtime status rows.
//! Extracted from `workspace_validation.rs` without behavior changes.

use opencode_i18n::t;
use opencode_ui::focus::FocusExt;
use rune::{El, Icon, TextStyle, Tx, col, el, icon, row, spacer, text};
use rune_theme_opencode::icons as ic;

use crate::palette::Pal;
use crate::view::INSTANT;
use crate::App;

use super::report::{GitChange, WorkspaceReport, WsStatus, workspace_report};
use super::runtime_plugin::{RuntimeStatus, runtime_status};
use super::{refresh_workspace, revoke_workspace, trust_workspace};

const SECTION: TextStyle = TextStyle::new(10.5, 620.0).lh(14.0).tracking(0.08);
const BODY: TextStyle = TextStyle::new(11.5, 450.0).lh(16.0).tracking(-0.01);
const MONO: TextStyle = TextStyle::new(11.0, 440.0).mono().lh(16.0);
const CHIP: TextStyle = TextStyle::new(10.5, 570.0)
    .lh(14.0)
    .tracking(0.02)
    .features("\"tnum\"");

/// Compact runtime status rows for the workspace card. One-time install is attempted on the
/// first card render/refresh; later status calls only revalidate the target read-only (deletion,
/// disabled markers, shared/link changes) and never auto-reinstall. Without affirmative current
/// engine binding, state/policy/task/recovery snapshots are never parsed or shown.
fn runtime_rows(p: &Pal) -> Vec<El> {
    let mut out: Vec<El> = Vec::new();
    let (label, color, detail) = match runtime_status() {
        RuntimeStatus::Unavailable {
            install_error: Some(err),
        } => (
            t!("rune.athelia.workspace_check.runtime_unavailable").to_owned(),
            p.warning,
            t!(
                "rune.athelia.workspace_check.runtime_install_failed",
                error = err
            )
            .to_owned(),
        ),
        _ => (
            t!("rune.athelia.workspace_check.runtime_unavailable").to_owned(),
            p.muted,
            String::new(),
        ),
    };
    let head = row()
        .key("ws-runtime-head")
        .w_full()
        .gap(8.0)
        .center_y()
        .shrink()
        .child(
            text(t!("rune.athelia.workspace_check.runtime_title"))
                .font(SECTION)
                .color(p.muted),
        )
        .child(tag(p, "ws-runtime-tag", &label, color));
    out.push(head);
    if !detail.is_empty() {
        out.push(
            row()
                .key("ws-runtime-error")
                .w_full()
                .shrink()
                .child(text(detail).font(BODY).color(p.warning).truncate()),
        );
    }
    out
}

/// Honest readiness summary for the location row; the detailed card explains the facts.
pub(crate) fn location_summary(s: &App, dir: &str, p: &Pal) -> (String, rune::Color) {
    let r = workspace_report(s, dir);
    match r.status {
        WsStatus::Missing => (
            t!("rune.athelia.workspace_check.missing").to_owned(),
            p.danger,
        ),
        WsStatus::NotDirectory => (
            t!("rune.athelia.workspace_check.not_dir").to_owned(),
            p.danger,
        ),
        WsStatus::Unreadable => (
            t!("rune.athelia.workspace_check.unreadable").to_owned(),
            p.warning,
        ),
        WsStatus::Ready | WsStatus::NonGit => {
            if r.read_only {
                (
                    t!("rune.athelia.workspace_check.read_only").to_owned(),
                    p.warning,
                )
            } else if !r.trusted {
                (
                    t!("rune.athelia.workspace_check.preview").to_owned(),
                    p.muted,
                )
            } else if r.status == WsStatus::NonGit {
                (
                    t!("rune.athelia.workspace_check.ready_non_git").to_owned(),
                    p.accent,
                )
            } else {
                (
                    t!("rune.athelia.workspace_check.workspace_ready").to_owned(),
                    p.success,
                )
            }
        }
    }
}

fn tag(p: &Pal, key: &str, label: &str, color: rune::Color) -> El {
    row()
        .key(key)
        .h(18.0)
        .px(7.0)
        .gap(5.0)
        .center_y()
        .radius(9.0)
        .fill(color.alpha(0.10))
        .border(0.5, color.alpha(0.24))
        .child(el().key("dot").size(4.5, 4.5).radius(2.25).fill(color))
        .child(text(label.to_owned()).font(CHIP).color(color))
}

fn button(
    p: &Pal,
    key: &str,
    label: String,
    glyph: Option<&'static Icon>,
    color: rune::Color,
    filled: bool,
) -> El {
    let mut b = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .gap(5.0)
        .center_y()
        .radius(6.0)
        .focus_inset(p)
        .hover_motion(INSTANT, INSTANT);
    if filled {
        b = b
            .fill(color.alpha(0.12))
            .border(0.5, color.alpha(0.32))
            .hover(color.alpha(0.18))
            .press(color.alpha(0.24));
    } else {
        b = b.hover(p.hover).press(p.pressed);
    }
    if let Some(glyph) = glyph {
        b = b.child(icon(glyph, 13.0).color(color).shrink());
    }
    b.child(text(label).font(CHIP).color(color))
}

fn icon_button(p: &Pal, key: &str, help: String) -> El {
    row()
        .key(key)
        .role("button")
        .label(help.clone())
        .help(help)
        .focusable(true)
        .size(24.0, 24.0)
        .center()
        .radius(6.0)
        .focus_inset(p)
        .hover(p.hover)
        .press(p.pressed)
        .child(icon(&ic::REFRESH, 13.0).color(p.icon_muted))
}

fn git_summary(p: &Pal, report: &WorkspaceReport) -> (String, rune::Color) {
    let Some(git) = &report.git else {
        return (
            t!("rune.athelia.workspace_check.non_git").to_owned(),
            p.muted,
        );
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(main) = &git.worktree_main {
        parts.push(t!(
            "rune.athelia.workspace_check.worktree",
            main = opencode_kit::path::basename(main).to_owned()
        ));
    }
    if let Some(branch) = &git.branch {
        parts.push(t!(
            "rune.athelia.workspace_check.branch",
            branch = branch.clone()
        ));
    } else if let Some(head) = &git.detached {
        parts.push(t!(
            "rune.athelia.workspace_check.detached",
            head = head.clone()
        ));
    }
    let changes = match &git.changes {
        GitChange::Clean => t!("rune.athelia.workspace_check.clean").to_owned(),
        GitChange::Dirty { changed, untracked } => t!(
            "rune.athelia.workspace_check.dirty",
            changed = *changed,
            untracked = *untracked
        ),
        GitChange::Skipped => t!("rune.athelia.workspace_check.changes_unknown").to_owned(),
        GitChange::Timeout => t!("rune.athelia.workspace_check.changes_timeout").to_owned(),
        GitChange::Unavailable => t!("rune.athelia.workspace_check.changes_unavailable").to_owned(),
    };
    parts.push(changes);
    let color = if matches!(git.changes, GitChange::Dirty { .. }) {
        p.warning
    } else {
        p.muted
    };
    (format!("Git · {}", parts.join(" · ")), color)
}

/// The workspace-check card shown under the homepage location row.
pub(crate) fn card(s: &App, p: &Pal) -> El {
    let dir = s.draft_dir().to_owned();
    let report = workspace_report(s, &dir);
    let canonical = report.canonical.clone();
    let (ready_label, ready_color) = match report.status {
        WsStatus::Missing => (
            t!("rune.athelia.workspace_check.missing").to_owned(),
            p.danger,
        ),
        WsStatus::NotDirectory => (
            t!("rune.athelia.workspace_check.not_dir").to_owned(),
            p.danger,
        ),
        WsStatus::Unreadable => (
            t!("rune.athelia.workspace_check.unreadable").to_owned(),
            p.warning,
        ),
        WsStatus::Ready | WsStatus::NonGit => {
            if report.read_only {
                (
                    t!("rune.athelia.workspace_check.read_only").to_owned(),
                    p.warning,
                )
            } else if !report.trusted {
                (
                    t!("rune.athelia.workspace_check.preview").to_owned(),
                    p.warning,
                )
            } else if report.status == WsStatus::NonGit {
                (
                    t!("rune.athelia.workspace_check.non_git").to_owned(),
                    p.muted,
                )
            } else {
                (
                    t!("rune.athelia.workspace_check.ready").to_owned(),
                    p.accent,
                )
            }
        }
    };
    let mut head = row()
        .key("ws-head")
        .w_full()
        .gap(8.0)
        .center_y()
        .shrink()
        .child(
            text(t!("rune.athelia.workspace_check.title"))
                .font(SECTION)
                .color(p.muted)
                .shrink(),
        )
        .child(tag(p, "ws-ready-tag", &ready_label, ready_color))
        .child(spacer());
    let valid_workspace = matches!(report.status, WsStatus::Ready | WsStatus::NonGit);
    if valid_workspace {
        if report.trusted {
            if let Some(canonical) = canonical.clone() {
                head = head.child(
                    button(
                        p,
                        "ws-revoke",
                        t!("rune.athelia.workspace_check.revoke").to_owned(),
                        Some(&ic::LOCK),
                        p.muted,
                        false,
                    )
                    .help(t!("rune.athelia.workspace_check.trust_help"))
                    .on_press(move |s: &mut App, tx: &mut Tx| revoke_workspace(s, &canonical, tx)),
                );
            }
        } else if let Some(canonical) = canonical.clone() {
            head = head.child(
                button(
                    p,
                    "ws-trust",
                    t!("rune.athelia.workspace_check.trust").to_owned(),
                    Some(&ic::LOCK),
                    p.accent,
                    true,
                )
                .help(t!("rune.athelia.workspace_check.trust_help"))
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    trust_workspace(s, canonical.clone(), tx)
                }),
            );
        }
        head = head.child(
            icon_button(
                p,
                "ws-refresh",
                t!("rune.athelia.workspace_check.refresh").to_owned(),
            )
            .on_press(|s: &mut App, tx: &mut Tx| refresh_workspace(s, tx)),
        );
    } else {
        head = head
            .child(
                button(
                    p,
                    "ws-choose",
                    t!("rune.athelia.workspace_check.choose").to_owned(),
                    Some(&ic::FOLDER),
                    p.accent,
                    true,
                )
                .help(t!("rune.athelia.workspace_check.missing_help"))
                .on_press(|s: &mut App, tx: &mut Tx| s.open_project_dialog(tx)),
            )
            .child(
                icon_button(
                    p,
                    "ws-refresh",
                    t!("rune.athelia.workspace_check.refresh").to_owned(),
                )
                .on_press(|s: &mut App, tx: &mut Tx| refresh_workspace(s, tx)),
            );
    }
    let mut card = col()
        .key("workspace-check")
        .w_full()
        .px(12.0)
        .pt(8.0)
        .pb(8.0)
        .gap(5.0)
        .radius(10.0)
        .fill(p.layer1.alpha(0.72))
        .border(1.0, p.border_muted)
        .shrink()
        .child(head);
    if !valid_workspace {
        let help = match report.status {
            WsStatus::Missing | WsStatus::NotDirectory => {
                t!("rune.athelia.workspace_check.missing_help").to_owned()
            }
            _ => t!("rune.athelia.workspace_check.unreadable_help").to_owned(),
        };
        card = card
            .child(
                text(
                    canonical
                        .clone()
                        .unwrap_or_else(|| report.requested.clone()),
                )
                .font(MONO)
                .color(p.muted)
                .truncate(),
            )
            .child(text(help).font(BODY).color(p.muted).truncate());
        return card;
    }
    let path = canonical
        .clone()
        .unwrap_or_else(|| report.requested.clone());
    let (git_text, git_color) = git_summary(p, &report);
    let (access, access_color) = if !report.access_known {
        (
            t!("rune.athelia.workspace_check.access_unchecked").to_owned(),
            p.muted,
        )
    } else if report.read_only {
        (
            t!("rune.athelia.workspace_check.read_only").to_owned(),
            p.warning,
        )
    } else {
        (
            t!("rune.athelia.workspace_check.readwrite").to_owned(),
            p.muted,
        )
    };
    let trust_label = if report.trusted {
        t!("rune.athelia.workspace_check.trusted").to_owned()
    } else {
        t!("rune.athelia.workspace_check.untrusted").to_owned()
    };
    let trust_color = if report.trusted { p.accent } else { p.warning };
    let sync_error = s.kernel.slots.get(&super::WORKSPACE).trust_sync_error.clone();
    card = card
        .child(
            row()
                .key("ws-path-row")
                .w_full()
                .gap(8.0)
                .center_y()
                .shrink()
                .child(
                    text(path.clone())
                        .font(MONO)
                        .color(p.text.alpha(0.90))
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .help(path.clone()),
                )
                .child(tag(p, "ws-access-tag", &access, access_color))
                .child(tag(p, "ws-trust-tag", &trust_label, trust_color)),
        )
        .child(
            row()
                .key("ws-facts-row")
                .w_full()
                .gap(10.0)
                .center_y()
                .shrink()
                .child(
                    text(git_text)
                        .font(BODY)
                        .color(git_color)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .child(spacer())
                .child(
                    text(t!(
                        "rune.athelia.workspace_check.detected",
                        list = report.languages.join(", ")
                    ))
                    .font(BODY)
                    .color(p.muted)
                    .truncate()
                    .shrink(),
                ),
        )
        .child({
            let tests = if report.tests.is_empty() {
                t!("rune.athelia.workspace_check.no_tests").to_owned()
            } else {
                t!(
                    "rune.athelia.workspace_check.test_candidate",
                    command = report.tests.join(" · ")
                )
            };
            let hint = if report.read_only {
                t!("rune.athelia.workspace_check.readonly_help").to_owned()
            } else if report.status == WsStatus::NonGit {
                format!(
                    "{} · {}",
                    t!("rune.athelia.workspace_check.non_git_help"),
                    tests
                )
            } else {
                tests
            };
            row()
                .key("ws-hint-row")
                .w_full()
                .gap(8.0)
                .center_y()
                .shrink()
                .child(
                    text(hint)
                        .font(BODY)
                        .color(p.faint)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
        });
    if let Some(err) = sync_error {
        card = card.child(
            row().key("ws-trust-sync-error").w_full().shrink().child(
                text(t!(
                    "rune.athelia.workspace_check.trust_sync_failed",
                    error = err
                ))
                .font(BODY)
                .color(p.warning)
                .truncate(),
            ),
        );
    }
    card = card.children(runtime_rows(p));
    card
}
