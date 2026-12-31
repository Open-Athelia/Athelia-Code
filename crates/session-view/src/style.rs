//! Timeline-specific Markdown, reasoning disclosure, and stopped-turn helpers.
//!
//! Shared pure UI tokens, typography, layout metrics, Markdown styling, Find marks, and spinners
//! live in [`opencode_ui::style`] and are re-exported here for compatibility.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

type CodeLinks = Rc<HashMap<String, Option<String>>>;
type MdMedia = crate::images::markdown::MdMedia;

use rune::{Color, El, TextStyle, Tx, col, el, row, text};
use rune_kit::{Markdown, MarkdownStyle};

use crate::TimelineHost;
use crate::focus::FocusExt;
use crate::palette::Pal;

mod wrap;

pub use opencode_ui::style::*;
pub use self::wrap::CodeWrap;
pub(crate) use self::wrap::{may_have_mermaid_diagram, strip_fence_container as wrap_strip_fence_container};

/// Parse dialect for assistant replies, reasoning thoughts, GenUI Markdown, and tinted Markdown
/// views: enables clickable HTTP(S) URLs inside inline code spans.
pub const REPLY_DIALECT: rune_kit::markdown::Dialect =
    rune_kit::markdown::Dialect::new().autolink_code(true);

/// Whether streaming Markdown motion (diagram piece transitions and token word-reveal) is active.
#[inline]
pub(crate) fn streaming_motion<S: TimelineHost>(s: &S) -> bool {
    s.smooth_timeline() && !s.software_decorative_reduced() && !s.reduced_motion()
}

/// Empty vertical overhang on each side of a 16 pt line inside a 28 pt disclosure trigger.
pub(crate) const TRIGGER_INSET: f32 = 6.0;

/// One thought of a row of thoughts ([`reasoning`]). The underlying private reasoning body is
/// never rendered, searched, or exposed; callers keep it only as the transcript's own record.
pub struct ThoughtPart<'a> {
    pub body: &'a opencode_kit::model::ReasoningText,
    pub streaming: bool,
}

/// Legacy streaming metadata retained for signature compatibility; reasoning bodies are private
/// and never rendered or streamed into the UI.
#[derive(Clone, Copy, Default)]
pub(crate) struct ThoughtStreamMeta {
    #[allow(dead_code)]
    pub(crate) stream_key: Option<rune_kit::markdown::StreamSourceKey>,
    #[allow(dead_code)]
    pub(crate) hints: Option<MarkdownHints>,
}

/// A thought row reads only as a neutral status: "Thinking" (shimmering while live) or "Thought",
/// with elapsed/measured seconds. Private reasoning tokens, Markdown, and headings extracted from
/// them are never shown and there is no disclosure body to open.
#[allow(clippy::too_many_arguments)]
pub fn reasoning<S: TimelineHost>(s: &S, p: &Pal, key: &str, parts: &[ThoughtPart], secs: Option<i64>, thinking: bool, open: bool, fade: f32) -> El {
    reasoning_at(s, p, key, parts, secs, thinking, open, fade, sticky_top())
}

/// Like [`reasoning`], keeping the historical `sticky` argument for callers. A status row never
/// pins a header because it has no expanded body.
#[allow(clippy::too_many_arguments)]
pub fn reasoning_at<S: TimelineHost>(s: &S, p: &Pal, key: &str, parts: &[ThoughtPart], secs: Option<i64>, thinking: bool, open: bool, fade: f32, sticky: f32) -> El {
    reasoning_in_row(s, p, key, None, parts, &[], secs, thinking, open, fade, sticky)
}

/// Like [`reasoning_at`], naming the owning timeline row (`row_key`) when it is not the default
/// standalone `th-{msg}-{index}` (for example a thought-only `c-*` group or a nested `r-*` step).
#[allow(clippy::too_many_arguments)]
pub(crate) fn reasoning_in_row<S: TimelineHost>(s: &S, p: &Pal, key: &str, _row_key: Option<&str>, _parts: &[ThoughtPart], _stream_meta: &[ThoughtStreamMeta], secs: Option<i64>, thinking: bool, _open: bool, _fade: f32, _sticky: f32) -> El {
    let streaming = thinking;
    let thinking_word = opencode_i18n::t!("ui.sessionTurn.status.thinking");
    let thought_word = opencode_i18n::t!("ui.message.thought");
    let title = if streaming { crate::working::shimmer(s, p, thinking_word, UI) } else { text(thought_word).font(UI).color(p.muted) };
    // Privacy invariant: show only neutral status + elapsed/measured duration. Never expose raw
    // reasoning text, Markdown, or any heading derived from private reasoning.
    let settled_secs = (!streaming).then_some(secs).flatten().filter(|&n| n > 0);
    let live_secs = streaming.then_some(secs).flatten().filter(|&n| n >= 0);
    let duration = live_secs.or(settled_secs).map(|n| crate::turns::elapsed(n * 1000));
    let label = match (streaming, duration.as_deref()) {
        (true, Some(took)) => format!("{thinking_word} \u{00b7} {took}"),
        (true, None) => thinking_word.to_string(),
        (false, Some(took)) => format!("{thought_word} \u{00b7} {took}"),
        (false, None) => thought_word.to_string(),
    };
    let tnum = UI.features("'tnum' 1");
    let quiet = s.reduced_motion() || s.software_decorative_reduced();
    let mut line = row()
        .key("trigger").label(label).busy(streaming).role("status")
        .w_full().min_w(0.0).h(28.0).gap(6.0).center_y().radius(4.0);
    if !quiet {
        line = line.animate_layout().animated_changes().motion(opencode_ui::roll::SLIDE);
    }
    line = line.child(title.key(if streaming { "thinking" } else { "thought" }));
    if let Some(took) = duration {
        line = line.child(text(format!("\u{00b7} {took}")).key("duration").font(tnum).color(p.faint));
    }
    col().w_full().key(key.to_owned()).child(line)
}

/// `copied` are the copy buttons showing their ticks (`copied::current`), for code blocks' own.
/// `chips` are the tooltips of the session chips in `src` (`session_chips::tips`), by link.
/// `code_links` is the inline code naming files the host found (`TimelineHost::code_links`).
#[allow(clippy::too_many_arguments)]
pub fn markdown_styled<S: TimelineHost, H: rune_kit::markdown::HighlightItem>(
    p: &Pal, src: &str, fade: f32, streaming: bool, style: MarkdownStyle, highlights: Vec<H>,
    copied: Vec<String>, media: Option<MdMedia>, chips: &[(String, String)],
    tentative: Option<rune::Direction>, code_links: Option<CodeLinks>,
) -> El {
    markdown_styled_wrap::<S, H>(p, src, fade, streaming, style, highlights, copied, media, chips, tentative, code_links, CodeWrap::default())
}

/// Link-interaction options differing between assistant reply Markdown and user-bubble Markdown.
pub(crate) struct MarkdownLinkOpts {
    pub check_can_open_session: bool,
    pub instant_external: bool,
    pub session: Option<String>,
    pub message: Option<Rc<str>>,
}

thread_local! {
    static EMPTY_TIPS: Rc<[(String, String)]> = Rc::from([]);
}

/// Shared zero-allocation empty session-chip tooltip slice for Markdown builds without chips.
#[inline]
pub(crate) fn empty_tips() -> Rc<[(String, String)]> {
    EMPTY_TIPS.with(Rc::clone)
}

#[inline]
fn shared_tips(chips: &[(String, String)]) -> Rc<[(String, String)]> {
    if chips.is_empty() {
        empty_tips()
    } else {
        Rc::from(chips)
    }
}

/// Bundled shared Markdown chrome parameters threaded through [`configure_markdown`].
pub(crate) struct MarkdownExtras<H> {
    pub style: MarkdownStyle,
    pub highlights: Vec<H>,
    pub copied: Vec<String>,
    pub tips: Rc<[(String, String)]>,
    pub has_session_refs: bool,
    pub has_fence: bool,
    pub code_links: Option<CodeLinks>,
    pub code_wrap: CodeWrap,
    pub link_opts: MarkdownLinkOpts,
}

fn code_links_key(links: Option<&HashMap<String, Option<String>>>) -> Option<u64> {
    let links = links?;
    let mut sum = 0u64;
    for (k, v) in links {
        let mut one = rustc_hash::FxHasher::default();
        (k.as_str(), v.as_deref()).hash(&mut one);
        let mut m = one.finish();
        m ^= m >> 30;
        m = m.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        m ^= m >> 27;
        m = m.wrapping_mul(0x94d0_49bb_1331_11eb);
        m ^= m >> 31;
        sum = sum.wrapping_add(m);
    }
    let mut h = rustc_hash::FxHasher::default();
    (links.len(), sum).hash(&mut h);
    Some(h.finish())
}

fn unverified_code_link(url: &str, links: Option<&HashMap<String, Option<String>>>) -> bool {
    url.strip_prefix(CODE_LINK).is_some_and(|code| !links.is_some_and(|f| f.contains_key(code)))
}

/// Wires shared timeline Markdown chrome (selection, wide scrolling, code/diagram cards,
/// per-block wrap overrides, session chips, verified inline-code file links, tooltips, and
/// primary/secondary link handlers) onto `md`.
pub(crate) fn configure_markdown<S: TimelineHost, H: rune_kit::markdown::HighlightItem>(
    p: &Pal,
    md: Markdown,
    extras: MarkdownExtras<H>,
) -> Markdown {
    configure_markdown_offset::<S, H>(p, md, extras, 0)
}

fn configure_markdown_offset<S: TimelineHost, H: rune_kit::markdown::HighlightItem>(
    p: &Pal,
    md: Markdown,
    extras: MarkdownExtras<H>,
    code_index_offset: usize,
) -> Markdown {
    use crate::user_parts::{session_of_link, session_of_raw_link};
    let MarkdownExtras { style, highlights, copied, tips, has_session_refs, has_fence, code_links, code_wrap, link_opts } = extras;
    let style = style.math_scale(crate::scroller::device_scale());
    let pal = *p;
    let full = has_fence.then(|| wrap::shared_markdown_style(&style));
    let code_key = code_links_key(code_links.as_deref());
    let CodeWrap { default: wrap_default, scope: wrap_scope, overrides: wrap_overrides, overflow_frame } = code_wrap;
    let override_scope = wrap_overrides.is_some().then(|| Rc::clone(&wrap_scope));
    let MarkdownLinkOpts { check_can_open_session, instant_external, session: msg_session, message } = link_opts;
    let mut md = md
        .autolink_code(true)
        .style(style)
        .highlights(highlights)
        .selectable(true)
        .scroll_wide(true)
        // Official Markdown sets `overflow-wrap: break-word` (`packages/session-ui/src/components/markdown.css:54`)
        // so long URLs wrap inside the column while `scroll_wide(true)` keeps code and tables scrolling.
        .wrap_anywhere(true)
        .wrap_code(wrap_default)
        .code_frame_key((
            (pal.theme, pal.generation, pal.dark, pal.forced, pal.readable),
            opencode_ui::readability::stamp(), opencode_i18n::locale().id(),
            &copied, wrap_default, &wrap_scope, overflow_frame.as_deref(),
            crate::scroller::device_scale().to_bits(), code_index_offset,
        ))
        .code_frame(move |card, c| wrap::code_card::<S>(&pal, card, c, &copied, wrap_default, &wrap_scope, overflow_frame.as_deref(), code_index_offset))
        .on_link_key((check_can_open_session, instant_external, code_key));
    md = if code_links.is_none() && !check_can_open_session && !instant_external {
        md.on_link_tx(|s: &mut S, url: &str, tx: &mut Tx| match session_of_link(url) {
            Some(_) if tx.button() == rune::PointerButton::Middle => {}
            Some(id) => s.open_session(id, tx),
            None if session_of_raw_link(url).is_some() || url.starts_with(CODE_LINK) => {}
            None => s.open_link(url, tx),
        })
    } else {
        let code_click = code_links.as_ref().map(Rc::clone);
        md.on_link_tx(move |s: &mut S, url: &str, tx: &mut Tx| match session_of_link(url) {
            // A session's chip is the app's own address: a middle click opens nothing (Desktop's
            // window-open handler refuses its own pages).
            Some(_) if tx.button() == rune::PointerButton::Middle => {}
            Some(id) if !check_can_open_session || s.can_open_session() => s.open_session(id, tx),
            Some(_) => {}
            None if session_of_raw_link(url).is_some() => {}
            // Block attacker-authored `[click](opencode-code-path:...)` links in Markdown: only
            // app-verified inline code spans present in `code_links` may use `CODE_LINK`.
            None if unverified_code_link(url, code_click.as_deref()) => {}
            None => {
                if instant_external { tx.instant(); }
                s.open_link(url, tx);
            }
        })
    };
    if let Some(full) = full {
        md = md
            .diagram_frame(move |card, d| crate::diagram::frame::<S>(&pal, card, d, &full))
            .diagram_frame_key((pal.theme, pal.generation, pal.dark, pal.forced, pal.readable, opencode_ui::readability::stamp(), opencode_i18n::locale().id(), crate::diagram::shown_id()));
    }
    if let Some(ver) = S::reply_link_help_version() { md = md.link_help_key((code_key, &*tips, ver, opencode_i18n::locale().id())); }
    // A verified inline-code path shows its resolved target when workspace suffix search
    // redirected a bare/partial name (or when shadowed by an external path), and `None` when
    // it opens the exact path written. Attacker-authored `opencode-code-path:` Markdown links
    // NEVER suppress their hover URL.
    md = if code_links.is_none() && tips.is_empty() {
        md.link_help(|url| if session_of_raw_link(url).is_some() { None } else { S::reply_link_help(url) })
    } else {
        let code_help = code_links.as_ref().map(Rc::clone);
        md.link_help(move |url| {
            if let Some(code) = url.strip_prefix(CODE_LINK)
                && let Some(tip) = code_help.as_ref().and_then(|f| f.get(code))
            {
                return tip.clone();
            }
            if session_of_raw_link(url).is_some() { return None; }
            tips.iter().find(|(l, _)| l == url).map(|(_, t)| t.clone()).or_else(|| S::reply_link_help(url))
        })
    };
    if let Some((overrides, scope)) = wrap_overrides.zip(override_scope) {
        let mut scoped: Vec<(&str, bool)> = overrides
            .iter()
            .filter_map(|(k, &v)| k.strip_prefix(&*scope).filter(|r| r.starts_with(':')).map(|r| (r, v)))
            .collect();
        scoped.sort_unstable_by_key(|(k, _)| *k);
        md = md.code_wrap_key((wrap_default, code_index_offset, &scoped)).code_wrap(move |index, _| {
            overrides.get(&format!("{scope}:{}", index + code_index_offset)).copied().unwrap_or(wrap_default)
        });
    }
    if has_session_refs { md = md.link_style(move |url| crate::session_chips::look(&pal, url)); }
    md = md.on_link_secondary_key((code_key, msg_session.as_deref(), message.as_deref()));
    md = if code_links.is_none() && message.is_none() {
        md.on_link_secondary(|s: &mut S, url: &str, press, tx: &mut Tx| {
            if let Some(id) = session_of_link(url).or_else(|| session_of_raw_link(url)) { s.session_chip_menu(id, press, tx); }
            else if !url.starts_with(CODE_LINK) { let _ = s.reply_link_menu(url, press, tx); }
        })
    } else {
        let code_menu = code_links.as_ref().map(Rc::clone);
        md.on_link_secondary(move |s: &mut S, url: &str, press, tx: &mut Tx| {
            if let Some(id) = session_of_link(url).or_else(|| session_of_raw_link(url)) {
                s.session_chip_menu(id, press, tx);
            } else if (unverified_code_link(url, code_menu.as_deref()) || !s.reply_link_menu(url, press, tx))
                && let Some(mid) = &message
            {
                let at = crate::images::menu::MenuAt {
                    session: msg_session.clone().or_else(|| s.active_session_id().map(str::to_owned)),
                    message: Some(mid.to_string()),
                    image: None,
                };
                s.context_menu(at, press, tx);
            }
        })
    };
    // A path a finished reply names that the host found is a link in `text-code-path`, without
    // its chip (`markdown.css:443-450`), underlined under the pointer; a press opens it.
    if let Some(found) = code_links {
        md = md.code_link(p.v2.text_code_path, move |code| found.contains_key(code).then(|| format!("{CODE_LINK}{code}")));
    }
    md
}

/// Pre-scanned content hints from `timeline::row_height::TextScan` used to skip redundant
/// table, session-link, image, and favicon wiring on replies without those constructs.
#[derive(Clone, Copy, Default)]
pub(crate) struct MarkdownHints {
    pub(crate) has_pipe: bool,
    pub(crate) has_img: bool,
    pub(crate) has_link: bool,
    pub(crate) has_ses_raw: bool,
    pub(crate) has_fence: bool,
}

/// Like [`markdown_styled`], with explicit code-block wrapping preference and per-block overrides.
#[allow(clippy::too_many_arguments)]
pub fn markdown_styled_wrap<S: TimelineHost, H: rune_kit::markdown::HighlightItem>(
    p: &Pal, src: &str, fade: f32, streaming: bool, style: MarkdownStyle, highlights: Vec<H>,
    copied: Vec<String>, media: Option<MdMedia>, chips: &[(String, String)],
    tentative: Option<rune::Direction>, code_links: Option<CodeLinks>, code_wrap: CodeWrap,
) -> El {
    markdown_styled_wrap_scanned::<S, H>(
        p, src, fade, streaming, true, style, highlights, copied, None, || media, chips, tentative, code_links, code_wrap, None, None,
    )
}

/// Split-render options threaded from `timeline::stream_prefix` into [`markdown_styled_wrap_split`].
#[derive(Clone, Copy)]
pub(crate) struct SplitMarkdownOpts {
    pub(crate) table_key: Option<crate::table_fmt::TableCacheKey>,
    pub(crate) code_index_offset: usize,
}

#[inline]
fn mix_table_fmt_epoch(raw_epoch: u64, edit_epoch: u64) -> u64 {
    let mixed = raw_epoch
        .wrapping_mul(0x517c_c1b7_2722_0a95)
        ^ edit_epoch.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ 0x7ab1_ef07_u64;
    if mixed == raw_epoch { mixed ^ 1 } else { mixed }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn markdown_styled_wrap_scanned<S: TimelineHost, H: rune_kit::markdown::HighlightItem>(
    p: &Pal, src: &str, fade: f32, streaming: bool, animate: bool, style: MarkdownStyle, highlights: Vec<H>,
    copied: Vec<String>, message: Option<Rc<str>>, make_media: impl FnOnce() -> Option<MdMedia>,
    chips: &[(String, String)], tentative: Option<rune::Direction>, code_links: Option<CodeLinks>,
    code_wrap: CodeWrap, hints: Option<MarkdownHints>, stream_key: Option<rune_kit::markdown::StreamSourceKey>,
) -> El {
    let table_key = stream_key.map(|k| {
        crate::table_fmt::TableCacheKey::new(k.source_id, crate::table_fmt::StreamRole::Full)
    });
    markdown_styled_wrap_split::<S, H>(
        p, src, fade, streaming, animate, style, highlights, copied, message, make_media, chips,
        tentative, code_links, code_wrap, hints, stream_key,
        SplitMarkdownOpts { table_key, code_index_offset: 0 },
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn markdown_styled_wrap_split<S: TimelineHost, H: rune_kit::markdown::HighlightItem>(
    p: &Pal, src: &str, fade: f32, streaming: bool, animate: bool, style: MarkdownStyle, highlights: Vec<H>,
    copied: Vec<String>, message: Option<Rc<str>>, make_media: impl FnOnce() -> Option<MdMedia>,
    chips: &[(String, String)], tentative: Option<rune::Direction>, code_links: Option<CodeLinks>,
    code_wrap: CodeWrap, hints: Option<MarkdownHints>, stream_key: Option<rune_kit::markdown::StreamSourceKey>,
    split_opts: SplitMarkdownOpts,
) -> El {
    // Its texts join the timeline's selection group rather than forming one of their own, so
    // a drag runs on out of this reply into the rest of the timeline.
    let rewritten = S::rewrite_markdown(src);
    let raw_src = rewritten.as_deref().unwrap_or(src);
    let hints = if rewritten.is_some() { None } else { hints };
    let table_key = if rewritten.is_some() { None } else { split_opts.table_key };
    let build = |enhanced: &crate::table_fmt::EnhancedView<'_>| -> El {
        let md_src = enhanced.text;
        let has_session_refs = !chips.is_empty() || hints.map_or_else(|| md_src.contains("session-raw:"), |h| h.has_ses_raw);
        let remapped_highlights: Vec<(Vec<Range<usize>>, rune_kit::Highlight)> = highlights
            .into_iter()
            .map(|h| {
                let (ranges, hl) = h.into_ranges();
                (if enhanced.is_edited() { ranges.into_iter().map(|r| enhanced.remap_range(r)).collect() } else { ranges }, hl)
            })
            .collect();
        let (has_img, has_link) = hints.map_or((true, true), |h| (h.has_img, h.has_link));
        let media = if has_img || has_link { make_media() } else { None };
        let link_opts = MarkdownLinkOpts {
            check_can_open_session: false,
            instant_external: false,
            session: None,
            message: message.or_else(|| media.as_ref().and_then(|m| m.message.clone())),
        };
        // Keep `StreamSourceKey` active on identity streaming Markdown and on prefix-monotonic
        // `table_fmt` streams whose edits all reside inside the immutable settled prefix; fall back
        // cleanly to exact content checks while an open table mutates tail bytes or on host rewrites.
        let verified_key = stream_key
            .filter(|k| streaming && rewritten.is_none() && k.len == raw_src.len())
            .and_then(|k| match enhanced.stream_edit_state() {
                crate::table_fmt::StreamEditState::Identity => {
                    Some(rune_kit::markdown::StreamSourceKey::new(k.source_id, k.epoch, md_src.len()))
                }
                crate::table_fmt::StreamEditState::SettledPrefixOnly { edit_epoch } => {
                    let epoch = mix_table_fmt_epoch(k.epoch, edit_epoch);
                    Some(rune_kit::markdown::StreamSourceKey::new(k.source_id, epoch, md_src.len()))
                }
                crate::table_fmt::StreamEditState::UnsettledOrUncached => None,
            });
        let base = verified_key.map_or_else(|| Markdown::borrowed().streaming(streaming), Markdown::for_stream);
        let has_fence = hints.map_or_else(|| md_src.contains("```") || md_src.contains("~~~"), |h| h.has_fence)
            && wrap::may_have_mermaid_diagram(md_src);
        // A Markdown root key takes precedence over the transient append proof in Rune's
        // FenceId, keeping one stable document owner through EOF and across table or host
        // rewrites (Rune hashes `(index, offset)` into `FenceId` and checks `extends_lines`).
        let base = if has_fence && !code_wrap.scope.is_empty() {
            base.key(format!("{}-markdown", code_wrap.scope))
        } else {
            base
        };
        let mut md = configure_markdown_offset::<S, _>(
            p,
            base.streaming_motion(animate),
            MarkdownExtras {
                style,
                highlights: remapped_highlights,
                copied,
                tips: shared_tips(chips),
                has_session_refs,
                has_fence,
                code_links,
                code_wrap,
                link_opts,
            },
            split_opts.code_index_offset,
        );
        // Leave `Markdown`'s `-1.0` sentinel untouched when `fade <= 0.0` so settled
        // replies never register word-reveal state (`rune-kit/src/markdown/render/inline.rs:247`).
        if animate && fade > 0.0 { md = md.reveal(fade); }
        // Each block reads the way its own words do, code always left to right; until a reply's
        // first words arrive it reads the way its prompt does.
        if let Some(d) = tentative { md = md.dir_tentative(d); }
        let md = match media {
            Some(m) if has_img => crate::images::markdown_pictures::<S>(p, md, m),
            Some(m) if has_link => {
                let favicons = m.store;
                md.link_favicon_key(favicons.favicon_key())
                    .link_favicon(move |url| favicons.favicon(url))
            }
            _ => md,
        };
        md.build_str(&crate::palette::kit(p), md_src).selection_group(false)
    };
    if hints.is_some_and(|h| !h.has_pipe) {
        build(&crate::table_fmt::EnhancedView::borrowed(raw_src))
    } else {
        crate::table_fmt::with_enhanced_tables(raw_src, streaming, table_key, build)
    }
}

/// `markdown_view` with its body text in `color`, its diagrams at most `width` points wide.
pub fn markdown_tinted<S: TimelineHost>(p: &Pal, src: &str, fade: f32, streaming: bool, color: Color, width: f32) -> El {
    markdown_with_highlights::<S>(p, src, fade, streaming, color, width, Vec::new(), Vec::new(), None, &[], None, None)
}

#[allow(clippy::too_many_arguments)]
pub fn markdown_with_highlights<S: TimelineHost>(
    p: &Pal, src: &str, fade: f32, streaming: bool, color: Color, width: f32,
    highlights: Vec<(&[Range<usize>], rune_kit::Highlight)>, copied: Vec<String>,
    media: Option<MdMedia>, chips: &[(String, String)], tentative: Option<rune::Direction>,
    code_links: Option<CodeLinks>,
) -> El {
    markdown_styled::<S, _>(p, src, fade, streaming, markdown_style(p, color, width), highlights, copied, media, chips, tentative, code_links)
}

/// A stopped turn's tail: Desktop's quiet Interrupted, the last item of its reply footer
/// (`text-part-meta`: 12/18 at 440, tracking 0.05, faint; `message-part.css:608-623`). It rises
/// out of Working's place as Working goes, so the stop reads as the run settling (Kit's).
pub fn interrupted_label(p: &Pal) -> El {
    // The persistent footer slot owns the entire entrance, including rollback.
    row().key("interrupted").h(crate::working::COPY).center_y().transition(rune::Transition::none())
        .child(text(opencode_i18n::t!("ui.message.interrupted")).font(TextStyle::new(12.0, 440.0).lh(18.0).tracking(0.05)).color(p.faint))
}
