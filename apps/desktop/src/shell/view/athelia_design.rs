//! Cohesive Athelia native visual language shared by desktop surfaces.
//!
//! The design system is the desktop counterpart of the Athelia console: quiet monochrome paper
//! and ink, inverted selection, fine hairlines, small tracked section labels, compact type and
//! restrained controls. [`Pal`] resolves the active theme's raw tokens; the helpers below name
//! the semantic roles and reusable metrics every surface should use instead of one-off values.
//! Custom themes and light/dark/system selection remain owned by `theme.json` / `themes.json`.

#![allow(dead_code)] // shared semantic/type helpers; surfaces adopt them incrementally

use std::sync::OnceLock;

use rune::{Color, El, Pixels, TextStyle, col, el, row, text};

use crate::palette::Pal;

// ---------------------------------------------------------------------------------------------
// Semantic roles

/// Canvas: the main conversation/reading surface.
pub(crate) fn canvas(p: &Pal) -> Color { p.canvas() }
/// Rail/ground: sidebar, titlebar and window ground.
pub(crate) fn rail(p: &Pal) -> Color { p.rail() }
/// Panel: cards, menus and the grounded composer.
pub(crate) fn panel(p: &Pal) -> Color { p.panel_surface() }
/// Primary ink.
pub(crate) fn primary(p: &Pal) -> Color { p.primary_ink() }
/// Secondary ink.
pub(crate) fn secondary(p: &Pal) -> Color { p.secondary_ink() }
/// Tertiary/quiet ink.
pub(crate) fn tertiary(p: &Pal) -> Color { p.tertiary_ink() }
/// Divider hairline.
pub(crate) fn divider(p: &Pal) -> Color { p.divider() }
/// Softer inner divider.
pub(crate) fn hairline(p: &Pal) -> Color { p.subtle_divider() }
/// Inverted selection fill.
pub(crate) fn selection_fill(p: &Pal) -> Color { p.selection_fill() }
/// Ink on an inverted selection.
pub(crate) fn selection_ink(p: &Pal) -> Color { p.selection_ink() }
/// Icon ink on an inverted selection.
pub(crate) fn selection_icon(p: &Pal) -> Color { p.selection_icon() }
/// Focus ring.
pub(crate) fn focus(p: &Pal) -> Color { p.focus_ring() }
/// Semantic error ink.
pub(crate) fn error(p: &Pal) -> Color { p.error_ink() }

/// Foreground/icon pair for a selected or resting monochrome control.
pub(crate) fn control_ink(p: &Pal, selected: bool) -> Color {
    if selected { selection_ink(p) } else { secondary(p) }
}

/// Fill for a selected or resting monochrome control row.
pub(crate) fn control_fill(p: &Pal, selected: bool) -> Color {
    if selected { selection_fill(p) } else { Color::TRANSPARENT }
}

// ---------------------------------------------------------------------------------------------
// Metrics

pub(crate) const SPACE_1: f32 = 4.0;
pub(crate) const SPACE_2: f32 = 8.0;
pub(crate) const SPACE_3: f32 = 12.0;
pub(crate) const SPACE_4: f32 = 16.0;
pub(crate) const SPACE_5: f32 = 24.0;
pub(crate) const RADIUS_PANEL: f32 = 8.0;
pub(crate) const RADIUS_CONTROL: f32 = 6.0;
pub(crate) const RADIUS_SMALL: f32 = 4.0;
pub(crate) const CONTROL_H: f32 = 32.0;
pub(crate) const ROW_H: f32 = 30.0;
pub(crate) const ICON: f32 = 16.0;

// ---------------------------------------------------------------------------------------------
// Typography

pub(crate) const EYEBROW: TextStyle = TextStyle::new(10.5, 560.0).lh(14.0).tracking(0.12);
pub(crate) const DISPLAY: TextStyle = TextStyle::new(27.0, 580.0).lh(33.0).tracking(-0.045);
pub(crate) const HEADLINE: TextStyle = TextStyle::new(17.0, 570.0).lh(24.0).tracking(-0.03);
pub(crate) const TITLE: TextStyle = TextStyle::new(15.0, 560.0).lh(21.0).tracking(-0.02);
pub(crate) const SUBTITLE: TextStyle = TextStyle::new(13.5, 440.0).lh(21.0).tracking(-0.012);
pub(crate) const BODY: TextStyle = TextStyle::new(13.0, 440.0).lh(20.0).tracking(-0.006);
pub(crate) const BODY_MED: TextStyle = TextStyle::new(13.0, 530.0).lh(20.0).tracking(-0.008);
pub(crate) const SECTION_LABEL: TextStyle = TextStyle::new(10.5, 580.0).lh(14.0).tracking(0.13);
pub(crate) const MICRO: TextStyle = TextStyle::new(11.0, 520.0).lh(15.0).tracking(0.02).features("\"tnum\"");
pub(crate) const BRAND_WORD: TextStyle = TextStyle::new(17.0, 590.0).lh(22.0).tracking(-0.035);

// ---------------------------------------------------------------------------------------------
// Brand

/// Athelia's own rosette mark, derived as a white/alpha mask from the owner's console asset
/// (`landing-console/public/athelia-mark.png`) and tinted by the active ink role.
fn mark_pixels() -> &'static Pixels {
    static MARK: OnceLock<Pixels> = OnceLock::new();
    MARK.get_or_init(|| {
        let bytes = include_bytes!("../../../assets/athelia-mark.png");
        let Ok(img) = image::load_from_memory(bytes) else { return Pixels::new() };
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let mut raw = rgba.into_raw();
        for px in raw.chunks_exact_mut(4) {
            px[0] = 255;
            px[1] = 255;
            px[2] = 255;
        }
        Pixels::from_rgba(w, h, raw)
    })
}

pub(crate) fn mark(p: &Pal, size: f32) -> El {
    el().size(size, size).pixels(mark_pixels()).pixels_tint(primary(p))
}

/// The sidebar/home brand lockup: Athelia rosette + wordmark, no decorative badge.
pub(crate) fn brand(p: &Pal, mark_size: f32, word_size: f32, color: Color) -> El {
    let word = TextStyle { size: word_size, ..BRAND_WORD };
    row()
        .key("athelia-brand")
        .center_y()
        .gap(if mark_size >= 20.0 { 8.0 } else { 6.0 })
        .child(mark(p, mark_size))
        .child(text("Athelia").font(word).color(color))
}

// ---------------------------------------------------------------------------------------------
// Surfaces

/// Quiet editorial surface used for home hero/landing cards: no heavy shadow or outline.
pub(crate) fn hero_surface(p: &Pal) -> El {
    col().radius(RADIUS_PANEL).fill(panel(p)).border(1.0, hairline(p))
}

/// Standard Athelia card: panel fill with one hairline, no stacked elevators.
pub(crate) fn card_surface(p: &Pal) -> El {
    col().radius(RADIUS_PANEL).fill(panel(p)).border(1.0, hairline(p))
}

pub(crate) fn accent_rule(p: &Pal) -> El {
    el().w(18.0).h(1.0).fill(divider(p))
}

pub(crate) fn eyebrow(label: impl Into<String>, p: &Pal) -> El {
    text(label.into()).font(EYEBROW).color(secondary(p))
}

pub(crate) fn section_label(label: impl Into<String>, p: &Pal) -> El {
    text(label.into()).font(SECTION_LABEL).color(secondary(p))
}

/// Compact tonal status/context label. Kept borderless and quiet to avoid badge clutter.
pub(crate) fn tonal_chip(p: &Pal, label: String, color: Color) -> El {
    row()
        .h(22.0)
        .px(7.0)
        .center_y()
        .radius(RADIUS_SMALL)
        .fill(color.alpha(if p.dark { 0.12 } else { 0.07 }))
        .child(text(label).font(MICRO).color(color))
}

pub(crate) fn eyebrow_row(label: impl Into<String>, p: &Pal) -> El {
    row().gap(8.0).center_y().child(section_label(label, p))
}

/// Compact home intro: Athelia mark/wordmark, one quiet headline, real scope/server context.
/// Purely visual; search, new-session and recent rows below keep their behavior.
pub(crate) fn home_hero(s: &crate::App, p: &Pal, pad: f32) -> El {
    let scope = s
        .home_selected()
        .map(|project| project.name.clone())
        .unwrap_or_else(|| opencode_i18n::t!("rune.athelia.home.scope_all").to_owned());
    let server = crate::servers::runtime::label(crate::servers::runtime::active(s));
    col()
        .key("home-hero")
        .w_full()
        .max_w(1000.0)
        .px(pad)
        .pt(20.0)
        .pb(6.0)
        .gap(6.0)
        .child(brand(p, 20.0, 17.0, primary(p)))
        .child(
            text(opencode_i18n::t!("rune.athelia.home.headline"))
                .font(DISPLAY)
                .color(primary(p)),
        )
        .child(
            text(opencode_i18n::t!("rune.athelia.home.subtitle"))
                .font(SUBTITLE)
                .color(secondary(p))
                .wrap()
                .max_w(560.0),
        )
        .child(
            row()
                .gap(6.0)
                .pt(2.0)
                .wrap()
                .child(tonal_chip(p, scope, secondary(p)))
                .child(tonal_chip(p, server, tertiary(p))),
        )
}

pub(crate) fn phase_color(p: &Pal, phase: &str) -> Color {
    match phase {
        "completed" => p.success,
        "failed" => p.danger,
        "waiting" | "blocked" | "unknown" => p.warning,
        "running" | "started" => p.accent,
        _ => p.muted,
    }
}
