//! Central semantic role accessors on [`Pal`].
//!
//! These name the roles every native surface should use instead of picking raw palette fields:
//! canvas, rail, panel, primary/secondary/tertiary ink, dividers, inverted selection, focus and
//! destructive/error ink. The values still come from the active theme/Palette resolution, so all
//! themes and light/dark/system choices keep working through the same seam.

use rune::Color;

use crate::palette::Pal;

impl Pal {
    /// Quiet canvas role: the main reading/work surface behind the conversation and pages.
    #[inline]
    pub fn canvas(&self) -> Color { self.bg_base }

    /// Quiet panel/rail role: sidebars, window grounds and inset surfaces.
    #[inline]
    pub fn rail(&self) -> Color { self.bg_deep }

    /// Raised panel role used for cards, menus and the grounded composer.
    #[inline]
    pub fn panel_surface(&self) -> Color { self.layer1 }

    /// Primary ink role.
    #[inline]
    pub fn primary_ink(&self) -> Color { self.text }

    /// Secondary ink role.
    #[inline]
    pub fn secondary_ink(&self) -> Color { self.muted }

    /// Tertiary/quiet ink role.
    #[inline]
    pub fn tertiary_ink(&self) -> Color { self.faint }

    /// Standard hairline divider role.
    #[inline]
    pub fn divider(&self) -> Color { self.border }

    /// Softer inner divider role for separators inside a surface.
    #[inline]
    pub fn subtle_divider(&self) -> Color { self.border_muted }

    /// Inverted selection fill (ink on paper, paper on graphite).
    #[inline]
    pub fn selection_fill(&self) -> Color { self.v2.bg_inverse }

    /// Ink used on an inverted selection.
    #[inline]
    pub fn selection_ink(&self) -> Color { self.v2.text_inverse }

    /// Icon ink used on an inverted selection.
    #[inline]
    pub fn selection_icon(&self) -> Color { self.v2.icon_inverse }

    /// Focus ring role.
    #[inline]
    pub fn focus_ring(&self) -> Color { self.v2.border_focus }

    /// Semantic destructive/error ink role.
    #[inline]
    pub fn error_ink(&self) -> Color { self.danger }
}
