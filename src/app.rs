//! Application state and the central event/refresh loop.

use crate::config::Config;
use crate::model::{Msg, Provider, ProviderStatus};
use crate::providers::Cmd;
use crossbeam_channel::{Receiver, Sender, select};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::Backend};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

pub struct App {
    pub cfg: Arc<Config>,
    statuses: HashMap<Provider, ProviderStatus>,
    pub should_quit: bool,
    pub config_note: Option<String>,
}

impl App {
    pub fn new(cfg: Arc<Config>, config_note: Option<String>) -> Self {
        let mut statuses = HashMap::new();
        for p in Provider::all() {
            statuses.insert(p, ProviderStatus::Loading);
        }
        if let Some(note) = &config_note {
            tracing::warn!("{note}");
        }
        App {
            cfg,
            statuses,
            should_quit: false,
            config_note,
        }
    }

    pub fn status(&self, p: Provider) -> &ProviderStatus {
        self.statuses
            .get(&p)
            .expect("all providers seeded at startup")
    }

    pub fn merge(&mut self, msg: Msg) {
        match msg {
            Msg::Snapshot(s) => {
                self.statuses.insert(s.provider, ProviderStatus::Ok(s));
            }
            Msg::Failure { provider, status } => {
                let new = match status {
                    ProviderStatus::Error(reason) => match self.statuses.get(&provider) {
                        Some(ProviderStatus::Ok(last)) => ProviderStatus::Stale {
                            last: last.clone(),
                            reason,
                        },
                        Some(ProviderStatus::Stale { last, .. }) => ProviderStatus::Stale {
                            last: last.clone(),
                            reason,
                        },
                        _ => ProviderStatus::Error(reason),
                    },
                    ProviderStatus::Note(n) => match self.statuses.get(&provider) {
                        // Don't clobber real data with an idle note.
                        Some(ProviderStatus::Ok(_)) | Some(ProviderStatus::Stale { .. }) => return,
                        _ => ProviderStatus::Note(n),
                    },
                    other => other, // Expired
                };
                self.statuses.insert(provider, new);
            }
        }
    }
}

/// Everything the render loop needs to receive from / send to the threads.
pub struct Channels {
    pub results: Receiver<Msg>,
    pub input: Receiver<KeyEvent>,
    pub tick: Receiver<Instant>,
    pub cmd: HashMap<Provider, Sender<Cmd>>,
    /// Kept alive so `results`/`input` never spuriously disconnect.
    pub _results_keepalive: Sender<Msg>,
    pub _input_keepalive: Sender<KeyEvent>,
}

pub fn run<B: Backend>(
    term: &mut Terminal<B>,
    app: &mut App,
    ch: &Channels,
) -> std::io::Result<()> {
    loop {
        term.draw(|f| crate::ui::draw(f, app))?;
        select! {
            recv(ch.results) -> m => { if let Ok(m) = m { app.merge(m); } }
            recv(ch.input) -> k => { if let Ok(k) = k { handle_key(k, app, ch); } }
            recv(ch.tick) -> _ => {}
        }
        if app.should_quit {
            for sender in ch.cmd.values() {
                let _ = sender.send(Cmd::Shutdown);
            }
            break;
        }
    }
    Ok(())
}

fn handle_key(k: KeyEvent, app: &mut App, ch: &Channels) {
    match (k.code, k.modifiers) {
        (KeyCode::Char('q'), _) | (KeyCode::Esc, _) => app.should_quit = true,
        (KeyCode::Char('c'), KeyModifiers::CONTROL) => app.should_quit = true,
        (KeyCode::Char('r'), _) => {
            for p in Provider::all() {
                send(ch, p, Cmd::RefreshNow);
            }
        }
        (KeyCode::Char('1'), _) => send(ch, Provider::Claude, Cmd::RefreshNow),
        (KeyCode::Char('2'), _) => send(ch, Provider::Codex, Cmd::RefreshNow),
        (KeyCode::Char('3'), _) => send(ch, Provider::Grok, Cmd::RefreshNow),
        _ => {}
    }
}

fn send(ch: &Channels, p: Provider, cmd: Cmd) {
    if let Some(s) = ch.cmd.get(&p) {
        let _ = s.send(cmd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::model::{ProviderSnapshot, Source, UsageWindow};
    use crate::time_util;

    fn sample(provider: Provider, used: f64) -> ProviderSnapshot {
        ProviderSnapshot {
            provider,
            tier: "max".into(),
            windows: vec![UsageWindow {
                name: "5h".into(),
                used_percent: used,
                resets_at: time_util::from_unix_secs(time_util::now().as_second() + 3600),
            }],
            fetched_at: time_util::now(),
            source: Source::Live,
            note: None,
        }
    }

    #[test]
    fn error_with_prior_data_becomes_stale() {
        let mut app = App::new(Arc::new(Config::default()), None);
        app.merge(Msg::Snapshot(sample(Provider::Claude, 42.0)));
        app.merge(Msg::Failure {
            provider: Provider::Claude,
            status: ProviderStatus::Error("boom".into()),
        });
        assert!(matches!(
            app.status(Provider::Claude),
            ProviderStatus::Stale { .. }
        ));
    }

    #[test]
    fn note_does_not_clobber_ok_data() {
        let mut app = App::new(Arc::new(Config::default()), None);
        app.merge(Msg::Snapshot(sample(Provider::Grok, 50.0)));
        app.merge(Msg::Failure {
            provider: Provider::Grok,
            status: ProviderStatus::Note("ping disabled".into()),
        });
        assert!(matches!(app.status(Provider::Grok), ProviderStatus::Ok(_)));
    }

    #[test]
    fn tui_renders_without_panic() {
        let mut app = App::new(Arc::new(Config::default()), None);
        app.merge(Msg::Snapshot(sample(Provider::Claude, 42.0)));
        let backend = ratatui::backend::TestBackend::new(100, 24);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| crate::ui::draw(f, &app)).unwrap();
        let text: String = term
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("Claude"), "title missing");
        assert!(text.contains("5h"), "window label missing");
        assert!(text.contains('%'), "percent missing");
        assert!(text.contains("provider"), "footer missing");
    }
}
