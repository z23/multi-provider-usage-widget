//! The single-line footer: global freshness, keybinds, and the Grok warning.

use crate::app::App;
use crate::model::{Provider, ProviderStatus};
use crate::time_util;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

pub fn render(f: &mut Frame, area: Rect, app: &App) {
    let mut left = String::new();
    if let Some(note) = &app.config_note {
        left.push_str(&format!("⚠ {note} · "));
    }
    if let Some(age) = freshest_age(app) {
        left.push_str(&format!("updated {age} ago · "));
    }
    let text = format!("{left}[q]uit  [r]efresh  [1/2/3] provider");

    let line = Line::from(Span::styled(
        text,
        Style::default().add_modifier(Modifier::DIM),
    ));
    f.render_widget(Paragraph::new(line), area);
}

/// Age of the most recently updated provider, for a global "updated Xs ago".
fn freshest_age(app: &App) -> Option<String> {
    let mut newest = None;
    for p in Provider::all() {
        let ts = match app.status(p) {
            ProviderStatus::Ok(s) => Some(s.fetched_at),
            ProviderStatus::Stale { last, .. } => Some(last.fetched_at),
            _ => None,
        };
        if let Some(ts) = ts {
            newest = Some(match newest {
                Some(cur) if ts.as_second() <= cur => cur,
                _ => ts.as_second(),
            });
        }
    }
    newest
        .and_then(time_util::from_unix_secs)
        .map(time_util::fmt_age)
}
