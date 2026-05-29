//! Rendering of a single provider tile (bordered box with status + bars).

use super::theme;
use crate::config::Config;
use crate::model::{Provider, ProviderSnapshot, ProviderStatus, Source};
use crate::time_util;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
};

pub fn render(
    f: &mut Frame,
    area: Rect,
    provider: Provider,
    status: &ProviderStatus,
    cfg: &Config,
) {
    let inner_width = area.width.saturating_sub(2) as usize;
    let (title, lines) = build(provider, status, cfg, inner_width);
    let block = Block::default().borders(Borders::ALL).title(title);
    let para = Paragraph::new(lines).block(block).wrap(Wrap { trim: true });
    f.render_widget(para, area);
}

fn dim(s: impl Into<String>) -> Line<'static> {
    Line::from(Span::styled(
        s.into(),
        Style::default().add_modifier(Modifier::DIM),
    ))
}

fn build(
    provider: Provider,
    status: &ProviderStatus,
    cfg: &Config,
    inner_width: usize,
) -> (String, Vec<Line<'static>>) {
    let plain_title = format!(" {} ", provider.label());
    match status {
        ProviderStatus::Loading => (plain_title, vec![dim("… loading")]),
        ProviderStatus::Note(n) => (
            plain_title,
            vec![
                Line::from(Span::styled("◦ idle", Style::default().fg(Color::Gray))),
                dim(n.clone()),
            ],
        ),
        ProviderStatus::Error(e) => (
            plain_title,
            vec![
                Line::from(Span::styled("! error", Style::default().fg(Color::Red))),
                Line::from(Span::styled(e.clone(), Style::default().fg(Color::Red))),
            ],
        ),
        ProviderStatus::Expired { detail } => (
            plain_title,
            vec![
                Line::from(Span::styled("✗ reauth", Style::default().fg(Color::Red))),
                dim(detail.clone()),
            ],
        ),
        ProviderStatus::Ok(snap) => render_snapshot(
            provider,
            snap,
            cfg,
            inner_width,
            "OK",
            "●",
            Color::Green,
            None,
        ),
        ProviderStatus::Stale { last, reason } => render_snapshot(
            provider,
            last,
            cfg,
            inner_width,
            "STALE",
            "◐",
            Color::Yellow,
            Some(reason.clone()),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_snapshot(
    provider: Provider,
    snap: &ProviderSnapshot,
    cfg: &Config,
    inner_width: usize,
    badge: &str,
    dot: &str,
    badge_color: Color,
    stale_reason: Option<String>,
) -> (String, Vec<Line<'static>>) {
    // Hide a redundant/empty tier (e.g. SuperGrok has no meaningful tier label).
    let title = if snap.tier.is_empty() || snap.tier == provider.label() {
        format!(" {} ", provider.label())
    } else {
        format!(" {} ({}) ", provider.label(), snap.tier)
    };
    let mut lines = Vec::new();

    // Status line: "● OK · live · 31s ago"
    let mut spans = vec![
        Span::styled(format!("{dot} {badge}"), Style::default().fg(badge_color)),
        Span::raw(" · "),
    ];
    match snap.source {
        Source::Live => spans.push(Span::raw("live")),
        Source::CachedFile => spans.push(Span::styled("cached", Style::default().fg(Color::Cyan))),
    }
    spans.push(Span::raw(format!(
        " · {} ago",
        time_util::fmt_age(snap.fetched_at)
    )));
    lines.push(Line::from(spans));

    for w in &snap.windows {
        let color = theme::usage_color(w.used_percent, &cfg.thresholds);
        lines.push(bar_line(&w.name, w.used_percent, inner_width, color));
        lines.push(dim(format!("     {}", time_util::fmt_reset(w.resets_at))));
    }

    if let Some(note) = &snap.note {
        lines.push(dim(note.clone()));
    }
    if let Some(reason) = stale_reason {
        lines.push(Line::from(Span::styled(
            format!("⚠ {reason}"),
            Style::default().fg(Color::Yellow),
        )));
    }

    (title, lines)
}

/// A single usage bar: `" 5h ▕████░░░░▏  42%"`.
fn bar_line(name: &str, pct: f64, inner_width: usize, color: Color) -> Line<'static> {
    let label = format!("{name:>4} ");
    let pct_txt = format!(" {:>3.0}%", pct.round());
    // label + "▕" + bar + "▏" + pct
    let reserved = label.chars().count() + pct_txt.chars().count() + 2;
    let bar_w = inner_width.saturating_sub(reserved).clamp(3, 40);
    let filled = ((pct / 100.0) * bar_w as f64).round() as usize;
    let filled = filled.min(bar_w);
    let bar_filled = "█".repeat(filled);
    let bar_empty = "░".repeat(bar_w - filled);

    Line::from(vec![
        Span::raw(label),
        Span::raw("▕"),
        Span::styled(bar_filled, Style::default().fg(color)),
        Span::styled(bar_empty, Style::default().fg(Color::DarkGray)),
        Span::raw("▏"),
        Span::styled(pct_txt, Style::default().fg(color)),
    ])
}
