//! Color mapping for usage bars and status badges.

use crate::config::Thresholds;
use ratatui::style::Color;

/// Usage bar colour: green below `warn`, yellow below `crit`, red at/above.
pub fn usage_color(used_percent: f64, t: &Thresholds) -> Color {
    if used_percent < t.warn {
        Color::Green
    } else if used_percent < t.crit {
        Color::Yellow
    } else {
        Color::Red
    }
}
