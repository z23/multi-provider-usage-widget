//! Top-level layout: a responsive grid of provider tiles plus a footer.

pub mod footer;
pub mod theme;
pub mod tile;

use crate::app::App;
use crate::model::Provider;
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout},
    widgets::Paragraph,
};

/// Width at/above which we use side-by-side columns instead of a stack.
const WIDE_THRESHOLD: u16 = 90;

pub fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    if area.width < 30 || area.height < 9 {
        let p = Paragraph::new("Terminal too small — resize").alignment(Alignment::Center);
        f.render_widget(p, area);
        return;
    }

    let chunks = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).split(area);
    let body = chunks[0];
    let footer_area = chunks[1];

    let providers: Vec<Provider> = Provider::all()
        .into_iter()
        .filter(|p| app.cfg.enabled(*p))
        .collect();

    if providers.is_empty() {
        let p =
            Paragraph::new("No providers enabled (see config.toml)").alignment(Alignment::Center);
        f.render_widget(p, body);
        footer::render(f, footer_area, app);
        return;
    }

    let n = providers.len();
    let wide = area.width >= WIDE_THRESHOLD && n > 1;

    if wide {
        let cols = Layout::horizontal(vec![Constraint::Ratio(1, n as u32); n]).split(body);
        for (i, p) in providers.iter().enumerate() {
            tile::render(f, cols[i], *p, app.status(*p), &app.cfg);
        }
    } else {
        let rows = Layout::vertical(vec![Constraint::Length(8); n]).split(body);
        for (i, p) in providers.iter().enumerate() {
            if i < rows.len() {
                tile::render(f, rows[i], *p, app.status(*p), &app.cfg);
            }
        }
    }

    footer::render(f, footer_area, app);
}
