//! Bounded local diff/read/output projections for the execution stage.

use crate::files::FilesHost as _;
use opencode_kit::model::ToolPart;

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DiffKind {
    Context,
    Added,
    Removed,
}

pub(super) struct DiffPreview {
    pub(super) lines: Vec<(DiffKind, Option<u32>, String)>,
    pub(super) added: usize,
    pub(super) removed: usize,
    pub(super) total_lines: usize,
    pub(super) partial: bool,
}

/// Parses every file and every hunk of a real unified patch from edit/write metadata. The stored
/// preview is bounded to `max_lines` while totals still cover the whole patch; `partial` is true
/// when the patch continues beyond that preview so the UI can disclose it is showing part.
pub(super) fn diff_preview(patch: &str, max_lines: usize) -> Option<DiffPreview> {
    let max_lines = max_lines.max(1);
    let mut lines: Vec<(DiffKind, Option<u32>, String)> = Vec::new();
    let mut total_lines = 0usize;
    let mut new_no: u32 = 0;
    let mut in_hunk = false;
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut has_change = false;
    let mut mask = super::snippets::SecretMask::new();
    for raw in patch.lines() {
        let line = raw.trim_end_matches('\r');
        if line.starts_with("Index: ") || line.starts_with("diff --git ") {
            in_hunk = false;
            continue;
        }
        if line.starts_with("@@ ") {
            let plus = line
                .split('+')
                .nth(1)
                .and_then(|rest| rest.split(|c: char| c == ',' || c == ' ').next())
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1);
            new_no = plus;
            in_hunk = true;
            continue;
        }
        if !in_hunk {
            continue;
        }
        if line.starts_with("@@") {
            in_hunk = false;
            continue;
        }
        if line.starts_with('\\') {
            // "\ No newline at end of file"
            continue;
        }
        let (kind, body) = if let Some(t) = line.strip_prefix('+') {
            (DiffKind::Added, t)
        } else if let Some(t) = line.strip_prefix('-') {
            (DiffKind::Removed, t)
        } else if let Some(t) = line.strip_prefix(' ') {
            (DiffKind::Context, t)
        } else if line.is_empty() {
            (DiffKind::Context, "")
        } else {
            continue;
        };
        let (number, added_inc, removed_inc) = match kind {
            DiffKind::Added => {
                let n = new_no;
                new_no = new_no.saturating_add(1);
                (Some(n), 1, 0)
            }
            DiffKind::Removed => (None, 0, 1),
            DiffKind::Context => {
                let n = new_no;
                new_no = new_no.saturating_add(1);
                (Some(n), 0, 0)
            }
        };
        added += added_inc;
        removed += removed_inc;
        total_lines += 1;
        has_change |= kind != DiffKind::Context;
        // Keep memory and per-line clipping bounded for very large patches: only the first
        // `max_lines` lines are stored; totals continue over the real patch.
        let cleaned = mask.clean(body, super::snippets::SNIPPET_LINE_CHARS);
        if lines.len() < max_lines {
            lines.push((kind, number, cleaned));
        }
    }
    if !has_change {
        return None;
    }
    let partial = total_lines > max_lines;
    if !partial {
        let first_change = lines
            .iter()
            .position(|(kind, _, _)| *kind != DiffKind::Context)
            .unwrap_or(0);
        let start = first_change.saturating_sub(2);
        if start > 0 {
            lines.drain(0..start);
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(DiffPreview {
        lines,
        added,
        removed,
        total_lines,
        partial,
    })
}

/// All file patches carried by an edit/write tool payload, in order (multiple files included).
pub(super) fn all_file_patches(tool: &ToolPart) -> String {
    let count = tool.payload.summary().files().len().max(1);
    let mut out: Vec<String> = Vec::new();
    for i in 0..count {
        if let Some(p) = tool.payload.file_patch(i)
            && !p.trim().is_empty()
        {
            out.push(p);
        }
    }
    if out.is_empty()
        && let Some(p) = tool.payload.file_patch(0)
    {
        out.push(p);
    }
    out.join("\n")
}

/// Parses the recorded result text of a completed `read` tool call into a settled, historical
/// preview (the content as it was read at operation time, independent of later file changes).
pub(super) fn parse_read_output(text: &str) -> Option<FilePreview> {
    let mut lines: Vec<(u32, String)> = Vec::new();
    let mut header_end: Option<u32> = None;
    let mut mask = super::snippets::SecretMask::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if line.starts_with("Read file ") {
            if let Some(idx) = line.rfind("lines ") {
                let mut parts = line[idx + 6..].split('-');
                let start = parts.next().and_then(|s| s.trim().parse::<u32>().ok());
                let end = parts.next().and_then(|s| s.trim().parse::<u32>().ok());
                if let (Some(_), Some(b)) = (start, end) {
                    header_end = Some(b);
                }
            }
            continue;
        }
        let Some(colon) = line.find(": ") else {
            continue;
        };
        let (num_part, rest) = line.split_at(colon);
        if let Ok(n) = num_part.trim().parse::<u32>() {
            let content = rest.strip_prefix(": ").unwrap_or("");
            lines.push((n, mask.clean(content, super::snippets::SNIPPET_LINE_CHARS)));
        }
    }
    if lines.is_empty() {
        return None;
    }
    let start = lines.first().map(|(n, _)| *n).unwrap_or(1);
    let end = lines.last().map(|(n, _)| *n).unwrap_or(start);
    let total = header_end.unwrap_or(end).max(end) as usize;
    Some(FilePreview::Text {
        lines,
        total,
        start,
        end,
        focus: None,
    })
}

pub(super) fn historical_read_preview(op: &Op) -> Option<FilePreview> {
    let text = op.tool.payload.output(&op.status)?;
    let Some(FilePreview::Text { lines, total, .. }) = parse_read_output(&text) else {
        return None;
    };
    let hint = op
        .follow
        .as_ref()
        .and_then(|f| f.lines.map(|(a, _)| a))
        .unwrap_or(1)
        .max(1);
    let start_idx = lines.iter().position(|(n, _)| *n >= hint).unwrap_or(0);
    let shown: Vec<(u32, String)> = lines
        .into_iter()
        .skip(start_idx)
        .take(STAGE_FILE_LINES)
        .collect();
    if shown.is_empty() {
        return None;
    }
    let start = shown.first().map(|(n, _)| *n).unwrap_or(1);
    let end = shown.last().map(|(n, _)| *n).unwrap_or(start);
    Some(FilePreview::Text {
        lines: shown,
        total,
        start,
        end,
        focus: None,
    })
}

pub(super) fn edit_focus_string(tool: &ToolPart, prefer_new: bool) -> Option<String> {
    let input = tool.payload.input();
    let pick = |keys: &[&str]| -> Option<String> {
        keys.iter().find_map(|k| {
            input
                .get(*k)
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
        })
    };
    let old = pick(&["oldString", "old_string", "oldText"]);
    let new = pick(&["newString", "new_string", "newText", "content"]);
    if prefer_new { new.or(old) } else { old.or(new) }
}

pub(super) enum FilePreview {
    Loading,
    Text {
        lines: Vec<(u32, String)>,
        total: usize,
        start: u32,
        end: u32,
        focus: Option<u32>,
    },
    Empty,
    Binary,
    Missing,
    Failed,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn file_preview(
    s: &App,
    session: &str,
    path: &str,
    hint_start: Option<u32>,
    focus: Option<&str>,
    max_lines: usize,
) -> FilePreview {
    // Tracked read of the existing files engine: when the file's read lands (or an edit's forced
    // refresh returns), the execution panel rebuilds with the new real content.
    let Some(ws) = s.files().sessions.get(session) else {
        return FilePreview::Loading;
    };
    let Some(doc) = ws.docs.get(path) else {
        return FilePreview::Loading;
    };
    let content = doc.content();
    if content.is_loading() {
        return FilePreview::Loading;
    }
    if content.is_binary() {
        return FilePreview::Binary;
    }
    if content.is_missing() {
        return FilePreview::Missing;
    }
    if content.is_failed() {
        return FilePreview::Failed;
    }
    if !content.is_text() {
        return FilePreview::Failed;
    }
    let text = doc.text();
    if text.is_empty() {
        return FilePreview::Empty;
    }
    // Never render a workspace document that contains a PEM private key block; report the honest
    // unavailable preview state instead of risking partial key material. Scan bytes directly to
    // avoid allocating an uppercase copy of a large file.
    if text
        .as_bytes()
        .windows(11)
        .any(|w| w.eq_ignore_ascii_case(b"PRIVATE KEY"))
    {
        return FilePreview::Failed;
    }
    // Bound the scan: never allocate a Vec of every line in a large file. Find the first
    // matching focus line and count lines in one pass, then materialize only the shown window.
    let mut total = 0usize;
    let mut start = hint_start.map(|n| n.max(1) as usize).unwrap_or(1);
    let mut focus_line = None;
    let needle = focus.and_then(|needle| {
        needle
            .lines()
            .map(str::trim_end)
            .find(|l| !l.trim().is_empty())
            .map(|l| (l.to_owned(), l.trim().to_owned()))
    });
    if let Some((exact, trimmed)) = needle {
        for (idx, line) in text.lines().enumerate() {
            total += 1;
            if focus_line.is_none()
                && (line.trim_end() == exact.as_str() || line.trim() == trimmed.as_str())
            {
                let pos = idx + 1;
                focus_line = Some(pos as u32);
                // Keep one real context line above the changed area when possible.
                start = pos.max(1);
            }
        }
    } else {
        total = text.lines().count();
    }
    if total == 0 {
        return FilePreview::Empty;
    }
    let start_idx = start.saturating_sub(1).min(total.saturating_sub(1));
    let start_no = (start_idx + 1) as u32;
    let mut lines = Vec::with_capacity(max_lines.min(total - start_idx));
    let mut mask = super::snippets::SecretMask::new();
    for (i, line) in text.lines().skip(start_idx).take(max_lines).enumerate() {
        let number = start_no + i as u32;
        lines.push((number, mask.clean(line, super::snippets::SNIPPET_LINE_CHARS)));
    }
    let end_no = lines.last().map(|(n, _)| *n).unwrap_or(start_no);
    FilePreview::Text {
        lines,
        total,
        start: start_no,
        end: end_no,
        focus: focus_line,
    }
}


