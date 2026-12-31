//! Bounded, redacted, syntax-highlighted evidence snippets for the live activity timeline.
//!
//! Everything here is presentation-only and bounded before it reaches Rune: line/total caps are
//! applied before shaping, secrets are redacted line-by-line (including command text, errors and
//! file/diff/output content), and no raw reasoning text is ever a source.

use rune::Span;

use super::*;

/// Maximum visible characters in one snippet line (after redaction).
pub(super) const SNIPPET_LINE_CHARS: usize = 140;

/// Clip `text` to at most `max_chars` Unicode scalar values, appending an ellipsis on overflow.
pub(super) fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Redact one line using the native transcript preview redactor shared with session-view.
pub(super) fn redact_line(raw: &str) -> String {
    session_view::tools::preview::redact_line(raw)
}

/// Clean one single-line label: trim a trailing CR, collapse tabs to spaces, redact, then clip.
pub(super) fn clean_line(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim_end_matches('\r');
    let expanded = if trimmed.contains('\t') {
        trimmed.replace('\t', "    ")
    } else {
        trimmed.to_owned()
    };
    let redacted = redact_line(&expanded);
    clip_chars(&redacted, max_chars)
}

/// Stateful redaction for multi-line evidence: masks complete PEM private-key blocks as well as
/// line-oriented credentials. Callers advance one raw line at a time in source order.
#[derive(Default)]
pub(super) struct SecretMask {
    in_private_key: bool,
}

impl SecretMask {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn clean(&mut self, raw: &str, max_chars: usize) -> String {
        let line = raw.trim_end_matches('\r');
        let upper = line.to_ascii_uppercase();
        if self.in_private_key {
            if upper.contains("-----END") && upper.contains("PRIVATE KEY") {
                self.in_private_key = false;
            }
            return "[redacted private key]".to_owned();
        }
        if upper.contains("-----BEGIN") && upper.contains("PRIVATE KEY") {
            self.in_private_key = !(upper.contains("-----END") && upper.contains("PRIVATE KEY"));
            return "[redacted private key]".to_owned();
        }
        clean_line(line, max_chars)
    }
}

/// Redacted first non-empty line, shortened for a trigger/step label.
pub(super) fn shorten_label(raw: &str, max_chars: usize) -> String {
    let line = raw.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return String::new();
    }
    let redacted = redact_line(line);
    clip_chars(&redacted, max_chars)
}

/// Redacted, bounded error summary for inline evidence: whitespace-collapsed, at most 200 chars.
pub(super) fn bounded_error(raw: &str) -> String {
    let redacted: Vec<String> = raw.lines().map(redact_line).collect();
    let joined = redacted.join(" ");
    let mut out = String::new();
    let mut count = 0usize;
    for ch in joined.chars() {
        if ch.is_control() {
            continue;
        }
        if ch.is_whitespace() {
            if out.ends_with(' ') || out.is_empty() {
                continue;
            }
            if count >= 200 {
                break;
            }
            out.push(' ');
            count += 1;
            continue;
        }
        if count >= 200 {
            out.push('…');
            break;
        }
        out.push(ch);
        count += 1;
    }
    out.trim_end().to_owned()
}

/// Bounded, redacted tail lines of a tool's real result (never invented, never more than
/// `max_lines`/`max_chars`, tabs expanded).
pub(super) fn output_lines(op: &Op, max_lines: usize, max_chars: usize) -> Vec<String> {
    let raw = op
        .tool
        .payload
        .output_suffix(&op.status, 2_048)
        .unwrap_or_default();
    let mut mask = SecretMask::new();
    let mut lines: Vec<String> = raw
        .replace('\r', "")
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .map(|line| mask.clean(line, max_chars))
        .collect();
    if lines.len() > max_lines {
        lines = lines.split_off(lines.len() - max_lines);
    }
    lines
}

/// Syntax-highlighting language for a real path, when the built-in highlighter knows it.
pub(super) fn lang_for_path(path: &str) -> Option<&'static str> {
    rune_kit::syntax::lang_for_path(path)
}

/// Byte-range color spans for one cleaned line, using the app's active light/dark syntax tokens.
pub(super) fn line_spans(p: &Pal, lang: Option<&'static str>, line: &str) -> Vec<Span> {
    let Some(lang) = lang.filter(|_| !line.is_empty()) else {
        return Vec::new();
    };
    let highlights = rune_kit::syntax::Highlighter::builtin().highlight(Some(lang), line);
    let theme = p
        .syntax
        .syntax(rune_kit::syntax::SyntaxTheme::from_kit(&crate::palette::kit(p)), p.diff_add, p.diff_del);
    theme.spans(&highlights, 0)
}
