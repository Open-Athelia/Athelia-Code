//! Inline work stage views and stage memo stamp for real shell/file operations.

use crate::files::FilesHost as _;
use opencode_i18n::t;
use opencode_kit::model::ToolStatus;

use super::*;

pub(super) fn stage_chip(p: &Pal, label: String, color: rune::Color) -> El {
    crate::view::athelia_design::tonal_chip(p, label, color)
}

pub(super) fn stage_card(op: &Op, p: &Pal, header: El, body: El) -> El {
    col()
        .key(format!("execution-stage-{}", op.tool.id))
        .w_full()
        .max_w(720.0)
        .pt(9.0)
        .pb(9.0)
        .gap(6.0)
        .radius(8.0)
        .fill(p.layer1)
        .border(1.0, p.border_muted)
        .role("region")
        .label(op.label.clone())
        .child(header)
        .child(body)
}

pub(super) fn file_line_row(
    p: &Pal,
    key: String,
    number: u32,
    line: &str,
    highlight: bool,
    lang: Option<&'static str>,
) -> El {
    let mut row_el = row()
        .key(key)
        .label(t!("rune.a11y.diff.line", line = number, code = line))
        .w_full()
        .h(17.0)
        .px(6.0)
        .gap(8.0)
        .center_y()
        .radius(4.0);
    if highlight {
        row_el = row_el.fill(p.accent.alpha(0.12));
    }
    let spans = super::snippets::line_spans(p, lang, line);
    row_el
        .child(
            text(format!("{number:>4}"))
                .font(STAGE_CODE)
                .color(if highlight { p.muted } else { p.faint })
                .shrink(),
        )
        .child(
            text(line.to_owned())
                .font(STAGE_CODE)
                .color(p.text)
                .spans(spans)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
}

pub(super) fn diff_line_row(
    p: &Pal,
    key: String,
    kind: DiffKind,
    number: Option<u32>,
    line: &str,
    lang: Option<&'static str>,
) -> El {
    let (fill, marker_color, text_color) = match kind {
        DiffKind::Added => (Some(p.diff.add_line), p.success, p.text),
        DiffKind::Removed => (Some(p.diff.del_line), p.danger, p.muted),
        DiffKind::Context => (None, p.faint, p.muted),
    };
    let marker = match kind {
        DiffKind::Added => "+",
        DiffKind::Removed => "-",
        DiffKind::Context => " ",
    };
    let num = number
        .map(|n| format!("{n:>4}"))
        .unwrap_or_else(|| "    ".to_owned());
    let label = match (kind, number) {
        (DiffKind::Added, Some(n)) => t!("rune.a11y.diff.added", line = n, code = line),
        (DiffKind::Removed, Some(n)) => t!("rune.a11y.diff.removed", line = n, code = line),
        (_, n) => t!("rune.a11y.diff.line", line = n.unwrap_or(0), code = line),
    };
    let spans = super::snippets::line_spans(p, lang, line);
    let mut row_el = row()
        .key(key)
        .label(label)
        .w_full()
        .h(17.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .radius(4.0);
    if let Some(fill) = fill {
        row_el = row_el.fill(fill);
    }
    row_el
        .child(text(marker).font(STAGE_CODE).color(marker_color).shrink())
        .child(
            text(num)
                .font(STAGE_CODE)
                .color(if kind == DiffKind::Added {
                    p.muted
                } else {
                    p.faint
                })
                .shrink(),
        )
        .child(
            text(line.to_owned())
                .font(STAGE_CODE)
                .color(text_color)
                .spans(spans)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
}

pub(super) fn file_stage(
    s: &App,
    p: &Pal,
    session: &str,
    op: &Op,
    kind: StageKind,
    waiting: bool,
) -> Option<El> {
    let path = op.follow.as_ref()?.path.clone();
    let lang = super::snippets::lang_for_path(&path);
    let display_path = super::snippets::clean_line(&path, 160);
    let (chip_label, chip_color) = match (kind, &op.status) {
        (StageKind::Read, _) => (t!("rune.athelia.execution.stage.read").to_owned(), p.accent),
        (StageKind::Edit, ToolStatus::Pending) => (
            t!("rune.athelia.execution.stage.proposed").to_owned(),
            p.warning,
        ),
        // While a permission request holds the edit, the tool is reported running; label it
        // honestly as the proposed edit that is still waiting for approval.
        (StageKind::Edit, ToolStatus::Running) if waiting => (
            t!("rune.athelia.execution.stage.proposed").to_owned(),
            p.warning,
        ),
        (StageKind::Edit, ToolStatus::Running) => (
            t!("rune.athelia.execution.stage.editing").to_owned(),
            p.accent,
        ),
        (StageKind::Edit, ToolStatus::Completed) => (
            t!("rune.athelia.execution.stage.edited").to_owned(),
            p.accent,
        ),
        (StageKind::Edit, ToolStatus::Error) => (
            t!("rune.athelia.execution.stage.failed").to_owned(),
            p.warning,
        ),
        _ => (String::new(), p.muted),
    };
    let mut meta_items: Vec<El> = Vec::new();
    let mut body = col().key("stage-body").w_full().px(6.0).gap(1.0).shrink();
    if let Some(error) = op.tool.payload.summary().error().filter(|e| !e.trim().is_empty()) {
        let bounded = super::snippets::bounded_error(error);
        if !bounded.is_empty() {
            body = body.child(
                text(bounded)
                    .key("stage-error")
                    .font(META)
                    .color(p.warning)
                    .wrap()
                    .w_full(),
            );
        }
    }
    let completed_edit = kind == StageKind::Edit && op.status == ToolStatus::Completed;
    let completed_read = kind == StageKind::Read && op.status == ToolStatus::Completed;
    let mut rendered = false;
    if completed_edit {
        let patch = all_file_patches(&op.tool);
        if let Some(diff) = diff_preview(&patch, STAGE_DIFF_LINES) {
            rendered = true;
            let files = op.tool.payload.summary().files();
            let (added, removed) = if files.is_empty() {
                (diff.added as u64, diff.removed as u64)
            } else {
                (
                    files.iter().map(|f| f.additions).sum::<u64>(),
                    files.iter().map(|f| f.deletions).sum::<u64>(),
                )
            };
            meta_items.push(
                text(format!("+{added} -{removed}"))
                    .font(META)
                    .color(p.muted)
                    .shrink(),
            );
            if diff.partial {
                meta_items.push(
                    text(t!(
                        "rune.athelia.execution.stage.diff_partial",
                        shown = diff.lines.len(),
                        total = diff.total_lines
                    ))
                    .font(META)
                    .color(p.warning)
                    .shrink(),
                );
            }
            let mut rows: Vec<El> = Vec::with_capacity(diff.lines.len());
            for (i, (diff_kind, number, content)) in diff.lines.iter().enumerate() {
                rows.push(diff_line_row(
                    p,
                    format!("stage-diff-{i}"),
                    *diff_kind,
                    *number,
                    content,
                    lang,
                ));
            }
            // Keep the stage card compact: long diffs scroll inside the card (full diff access)
            // instead of growing past the viewport and hiding the totals/partial badge.
            if rows.len() > 12 {
                let inner = col()
                    .key("stage-diff-body")
                    .w_full()
                    .gap(1.0)
                    .children(rows);
                let scrolled = session_view::scroller::scroller("stage-diff-scroll").build::<App>(
                    p,
                    col().w_full().max_h(238.0).shrink().min_h(0.0),
                    inner,
                );
                body = body.child(scrolled);
            } else {
                for row_el in rows {
                    body = body.child(row_el);
                }
            }
        }
    }
    // Completed reads show the content recorded with the operation (historical evidence),
    // independent of any later edits to the workspace file.
    if !rendered
        && completed_read
        && let Some(FilePreview::Text {
            lines,
            total,
            start,
            end,
            focus,
        }) = historical_read_preview(op)
    {
        rendered = true;
        meta_items.push(
            text(t!(
                "rune.athelia.execution.stage.lines",
                start = start,
                end = end,
                total = total
            ))
            .font(META)
            .color(p.muted)
            .shrink(),
        );
        for (number, content) in lines {
            let highlight = focus == Some(number);
            body = body.child(file_line_row(
                p,
                format!("stage-line-{number}"),
                number,
                &content,
                highlight,
                lang,
            ));
        }
    }
    if !rendered {
        // Live workspace document fallback (proposed edits, or when a completed operation's
        // recorded output cannot be parsed). Label it as the current file so it is never
        // mistaken for historical evidence.
        if kind == StageKind::Edit || completed_read {
            meta_items.push(
                text(t!("rune.athelia.execution.stage.current_file"))
                    .font(META)
                    .color(p.muted)
                    .shrink(),
            );
        }
        let focus = if kind == StageKind::Edit {
            edit_focus_string(&op.tool, completed_edit)
        } else {
            None
        };
        let hint = op.follow.as_ref().and_then(|f| f.lines.map(|(a, _)| a));
        match file_preview(s, session, &path, hint, focus.as_deref(), STAGE_FILE_LINES) {
            FilePreview::Loading => {
                body = body.child(
                    text(t!(
                        "rune.athelia.execution.stage.loading",
                        target = display_path.clone()
                    ))
                    .font(META)
                    .color(p.muted)
                    .px(6.0)
                    .py(3.0),
                );
            }
            FilePreview::Empty => {
                body = body.child(
                    text(t!("rune.athelia.execution.stage.empty"))
                        .font(META)
                        .color(p.muted)
                        .px(6.0)
                        .py(3.0),
                );
            }
            FilePreview::Binary => {
                body = body.child(
                    text(t!("rune.athelia.execution.stage.binary"))
                        .font(META)
                        .color(p.muted)
                        .px(6.0)
                        .py(3.0),
                );
            }
            FilePreview::Missing => {
                body = body.child(
                    text(t!("rune.athelia.execution.stage.missing"))
                        .font(META)
                        .color(p.muted)
                        .px(6.0)
                        .py(3.0),
                );
            }
            FilePreview::Failed => {
                body = body.child(
                    text(t!("rune.athelia.execution.stage.unavailable"))
                        .font(META)
                        .color(p.muted)
                        .px(6.0)
                        .py(3.0),
                );
            }
            FilePreview::Text {
                lines,
                total,
                start,
                end,
                focus,
            } => {
                meta_items.push(
                    text(t!(
                        "rune.athelia.execution.stage.lines",
                        start = start,
                        end = end,
                        total = total
                    ))
                    .font(META)
                    .color(p.muted)
                    .shrink(),
                );
                for (number, content) in lines {
                    let highlight = focus == Some(number);
                    body = body.child(file_line_row(
                        p,
                        format!("stage-line-{number}"),
                        number,
                        &content,
                        highlight,
                        lang,
                    ));
                }
            }
        }
    }
    let header = row()
        .key("stage-head")
        .w_full()
        .px(12.0)
        .gap(8.0)
        .center_y()
        .shrink()
        .child(icon(&ic::FILE_DOCUMENT, 13.0).color(p.icon_muted).shrink())
        .child(
            text(display_path)
                .font(STAGE_PATH)
                .color(p.text)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .children(meta_items)
        .child(stage_chip(p, chip_label, chip_color));
    Some(stage_card(op, p, header, body))
}

pub(super) fn shell_stage(p: &Pal, op: &Op, waiting: bool) -> El {
    let summary = op.tool.payload.summary();
    let command = summary
        .input
        .command()
        .or_else(|| summary.command())
        .map(|raw| super::snippets::clean_line(raw, 160))
        .unwrap_or_else(|| op.label.clone());
    let completed = op.status == ToolStatus::Completed;
    let cancelled = shell_cancelled(summary);
    let failed = !cancelled
        && (op.status == ToolStatus::Error
            || summary.timeout
            || summary.exit().is_some_and(|code| code != 0)
            || matches!(summary.meta_status(), Some("timeout"))
            || summary.error().is_some());
    let pending_approval =
        waiting && matches!(op.status, ToolStatus::Pending | ToolStatus::Running);
    let (chip_label, chip_color) = if cancelled {
        (
            t!("ui.timeline.shell.stopped").to_owned(),
            p.muted,
        )
    } else if failed {
        (
            t!("rune.athelia.execution.stage.failed").to_owned(),
            p.warning,
        )
    } else if completed {
        match summary.exit() {
            Some(0) => (
                t!("rune.athelia.execution.stage.exit", code = 0).to_owned(),
                p.success,
            ),
            Some(code) => (
                t!("rune.athelia.execution.stage.exit", code = code).to_owned(),
                p.warning,
            ),
            None => (
                t!("rune.athelia.execution.stage.exit", code = t!("common.unknown")).to_owned(),
                p.muted,
            ),
        }
    } else if pending_approval {
        (
            t!("rune.athelia.execution.stage.awaiting_approval").to_owned(),
            p.warning,
        )
    } else {
        (
            t!("rune.athelia.execution.stage.running").to_owned(),
            p.accent,
        )
    };
    // Genuine tail of the real output: failure messages at the end of long output stay visible.
    let raw = op
        .tool
        .payload
        .output_suffix(&op.status, STAGE_OUTPUT_LIMIT)
        .map(|c| c.into_owned())
        .unwrap_or_default();
    let truncated = op.tool.payload.output_len(&op.status) > STAGE_OUTPUT_LIMIT;
    let normalized = raw.replace('\r', "");
    let mut mask = super::snippets::SecretMask::new();
    let mut lines: Vec<String> = normalized
        .split('\n')
        .map(|l| mask.clean(l, super::snippets::SNIPPET_LINE_CHARS))
        .collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    if lines.len() > STAGE_SHELL_LINES {
        lines = lines.split_off(lines.len() - STAGE_SHELL_LINES);
    }
    let mut body = col().key("stage-body").w_full().px(12.0).gap(1.0).shrink();
    let mut shown_error = false;
    if failed
        && let Some(error) = summary.error().filter(|e| !e.trim().is_empty())
    {
        let bounded = super::snippets::bounded_error(error);
        if !bounded.is_empty() {
            shown_error = true;
            body = body.child(
                text(bounded)
                    .key("stage-error")
                    .font(STAGE_CODE)
                    .color(p.warning)
                    .wrap()
                    .w_full(),
            );
        }
    }
    if lines.is_empty() {
        if !shown_error {
            body = body.child(
                text(t!("rune.athelia.execution.stage.no_output"))
                    .font(STAGE_CODE)
                    .color(p.faint),
            );
        }
    } else {
        if truncated {
            body = body.child(
                text(t!("rune.athelia.execution.stage.truncated_earlier"))
                    .font(META)
                    .color(p.faint),
            );
        }
        for (i, line) in lines.iter().enumerate() {
            body = body.child(
                text(line.clone())
                    .key(format!("stage-out-{i}"))
                    .font(STAGE_CODE)
                    .color(if failed {
                        p.warning
                    } else {
                        p.text.alpha(0.88)
                    })
                    .truncate(),
            );
        }
    }
    let header = row()
        .key("stage-head")
        .w_full()
        .px(12.0)
        .gap(8.0)
        .center_y()
        .shrink()
        .child(icon(&ic::TERMINAL, 13.0).color(p.icon_muted).shrink())
        .child(
            text(format!("$ {command}"))
                .font(STAGE_PATH)
                .color(p.text)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(stage_chip(p, chip_label, chip_color));
    stage_card(op, p, header, body)
}

pub(super) fn stage_request(session: &str, op: &Op, kind: StageKind) -> Option<(String, String, bool, bool)> {
    let path = op.follow.as_ref()?.path.clone();
    let key = format!(
        "{session}:{}:{}:{:x}",
        op.tool.id,
        status_key(&op.status),
        op.tool.payload.summary().metadata_hash
    );
    // Read previews render the content recorded with the read operation itself, so they no
    // longer depend on fetching the current workspace document.
    let force =
        kind == StageKind::Edit && matches!(op.status, ToolStatus::Running | ToolStatus::Completed);
    let ensure = kind == StageKind::Edit && op.status == ToolStatus::Pending;
    Some((key, path, force, ensure))
}
