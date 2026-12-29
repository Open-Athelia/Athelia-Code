//! Cohesive Athelia native visual language shared by desktop surfaces.
//!
//! These helpers layer the evolved Athelia look over the existing OpenCode Rune palette and
//! widgets: quiet depth, one warm accent, tighter editorial typography, clear status tones and
//! reduced-motion-safe transitions. They never invent data or touch focus/layout state.

use rune::{Color, El, TextStyle, col, el, row, text};

use crate::palette::Pal;

pub(crate) const EYEBROW: TextStyle = TextStyle::new(11.0, 600.0).lh(15.0).tracking(0.12);
pub(crate) const DISPLAY: TextStyle = TextStyle::new(28.0, 580.0).lh(34.0).tracking(-0.045);
pub(crate) const HEADLINE: TextStyle = TextStyle::new(18.0, 560.0).lh(25.0).tracking(-0.035);
pub(crate) const SUBTITLE: TextStyle = TextStyle::new(13.5, 440.0).lh(21.0).tracking(-0.012);
pub(crate) const MICRO: TextStyle = TextStyle::new(11.0, 520.0).lh(15.0).tracking(0.04).features("\"tnum\"");

/// Large editorial surface used for the project/home hero and empty-workspace landing.
pub(crate) fn hero_surface(p: &Pal) -> El {
    col()
        .radius(18.0)
        .fill(p.layer1)
        .border(1.0, p.border_muted)
        .box_shadow(Pal::ring_out(p.ring))
}

/// Standard raised Athelia card for work activity, inline previews and pairing surfaces.
pub(crate) fn card_surface(p: &Pal) -> El {
    col()
        .radius(14.0)
        .fill(p.layer1)
        .border(1.0, p.border_muted)
        .box_shadow(Pal::ring_out(p.ring))
}

pub(crate) fn accent_rule(p: &Pal) -> El {
    el().w(26.0).h(2.0).radius(1.0).fill(p.accent)
}

pub(crate) fn eyebrow(label: impl Into<String>, p: &Pal) -> El {
    text(label.into()).font(EYEBROW).color(p.muted)
}

/// Compact tonal status/context pill used for project/server context and truthful states.
pub(crate) fn tonal_chip(p: &Pal, label: String, color: Color) -> El {
    row()
        .h(22.0)
        .px(8.0)
        .center_y()
        .radius(11.0)
        .fill(color.alpha(if p.dark { 0.14 } else { 0.09 }))
        .border(1.0, color.alpha(0.28))
        .child(text(label).font(MICRO).color(color))
}

pub(crate) fn eyebrow_row(label: impl Into<String>, p: &Pal) -> El {
    row().gap(8.0).center_y().child(accent_rule(p)).child(eyebrow(label, p))
}

/// Evolved Athelia home intro: quiet editorial hierarchy, project/server context and the one
/// warm accent. Purely visual; search, new-session and recent rows below keep their behavior.
pub(crate) fn home_hero(s: &crate::App, p: &Pal, pad: f32) -> El {
    let scope = s
        .home_selected()
        .map(|project| project.name.clone())
        .unwrap_or_else(|| opencode_i18n::t!("rune.athelia.home.scope_all").to_owned());
    let server = crate::servers::runtime::label(crate::servers::runtime::active(s));
    col()
        .key("home-hero")
        .w_full()
        .max_w(1056.0)
        .px(pad)
        .pt(26.0)
        .pb(8.0)
        .gap(8.0)
        .child(eyebrow_row(opencode_i18n::t!("rune.athelia.home.eyebrow"), p))
        .child(
            text(opencode_i18n::t!("rune.athelia.home.headline"))
                .font(DISPLAY)
                .color(p.text),
        )
        .child(
            text(opencode_i18n::t!("rune.athelia.home.subtitle"))
                .font(SUBTITLE)
                .color(p.muted)
                .wrap()
                .max_w(620.0),
        )
        .child(
            row()
                .gap(8.0)
                .pt(2.0)
                .wrap()
                .child(tonal_chip(p, scope, p.accent))
                .child(tonal_chip(p, server, p.muted)),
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
