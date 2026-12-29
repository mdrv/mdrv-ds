//! Surface colors the screens and panels share, derived from the
//! theme's own tokens so they follow any theme.

use nsh_base::theme;
use nsh_core::prelude::*;

/// Hover surface for a chip or a row: one subtle step (~8% of the
/// lightness axis), derived from the theme's own `secondary` token so
/// it follows any theme. The default theme's `accent` equals
/// `secondary` exactly (shadcn neutral), so it is useless as a hover.
pub fn hover_bg() -> AdaptiveColor {
    let s = theme().secondary;
    AdaptiveColor::new(s.light.darken(0.08), s.dark.lighten(0.08))
}

/// Card fill: a clear step off the page in light (white-on-white cards have
/// no edge), exactly `card` in dark where the page is already dark.
pub fn card_bg() -> AdaptiveColor {
    let c = theme().card;
    AdaptiveColor::new(c.light.darken(0.055), c.dark)
}

/// Card hairline: one step darker than the page border in light so the
/// card reads as a surface even before its fill is noticed.
pub fn card_border() -> AdaptiveColor {
    let b = theme().border;
    AdaptiveColor::new(b.light.darken(0.05), b.dark)
}
