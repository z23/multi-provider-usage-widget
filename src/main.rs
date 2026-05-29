//! multi-provider-usage-widget — multi-provider AI subscription usage TUI.
//!
//! Shows Claude / Codex / SuperGrok session + weekly usage side-by-side,
//! auto-refreshing on per-provider timers, with automatic OAuth token refresh.

mod app;
mod auth;
mod config;
mod consts;
mod model;
mod providers;
mod time_util;
mod ui;

use crossbeam_channel::{Sender, tick, unbounded};
use crossterm::{
    event::{self, Event, KeyEvent, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use model::{Msg, Provider, Source};
use providers::{Cmd, FetchOutcome, Fetcher, build_http, spawn_poller};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::collections::HashMap;
use std::io::stdout;
use std::sync::Arc;
use std::time::Duration;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Ok(());
    }
    let once = args.iter().any(|a| a == "--once");
    let offline = args.iter().any(|a| a == "--offline");
    let no_refresh = args.iter().any(|a| a == "--no-refresh");
    let snapshot = args.iter().any(|a| a == "--snapshot");
    let size = args
        .iter()
        .position(|a| a == "--size")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| parse_size(s))
        .unwrap_or((100, 24));

    init_logging();
    let (mut cfg, config_note) = config::Config::load();
    cfg.offline = offline;
    if no_refresh {
        cfg.refresh.auto_refresh_tokens = false;
    }
    let cfg = Arc::new(cfg);
    tracing::info!(
        "multi-provider-usage-widget {} starting (once={once}, offline={offline}, snapshot={snapshot})",
        consts::APP_VERSION
    );

    let http = build_http();

    if snapshot {
        return run_snapshot(&cfg, &http, size);
    }
    if once {
        return run_once(&cfg, &http, config_note);
    }
    run_tui(cfg, http, config_note)
}

fn parse_size(s: &str) -> Option<(u16, u16)> {
    let (w, h) = s.split_once(['x', 'X'])?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// Render one frame to stdout via ratatui's TestBackend (no TTY needed).
/// Handy for screenshots/docs and for eyeballing the layout.
fn run_snapshot(
    cfg: &Arc<config::Config>,
    http: &reqwest::blocking::Client,
    (w, h): (u16, u16),
) -> anyhow::Result<()> {
    let mut application = app::App::new(cfg.clone(), None);
    for p in Provider::all() {
        if !cfg.enabled(p) {
            continue;
        }
        let outcome = build_fetcher(p, cfg, http).fetch();
        application.merge(providers::outcome_to_msg(p, outcome));
    }

    let backend = ratatui::backend::TestBackend::new(w, h);
    let mut term = Terminal::new(backend)?;
    term.draw(|f| ui::draw(f, &application))?;

    let buf = term.backend().buffer().clone();
    for y in 0..h {
        let row: String = (0..w)
            .map(|x| buf.content[y as usize * w as usize + x as usize].symbol())
            .collect();
        println!("{}", row.trim_end());
    }
    Ok(())
}

fn build_fetcher(
    p: Provider,
    cfg: &Arc<config::Config>,
    http: &reqwest::blocking::Client,
) -> Box<dyn Fetcher> {
    match p {
        Provider::Claude => Box::new(providers::claude::ClaudeFetcher {
            cfg: cfg.clone(),
            http: http.clone(),
            backoff_until: std::cell::Cell::new(0),
        }),
        Provider::Codex => Box::new(providers::codex::CodexFetcher {
            cfg: cfg.clone(),
            http: http.clone(),
        }),
        Provider::Grok => Box::new(providers::grok::GrokFetcher {
            cfg: cfg.clone(),
            http: http.clone(),
        }),
    }
}

/// One-shot mode: fetch each enabled provider once and print a text summary.
fn run_once(
    cfg: &Arc<config::Config>,
    http: &reqwest::blocking::Client,
    note: Option<String>,
) -> anyhow::Result<()> {
    if let Some(n) = note {
        eprintln!("config: {n}");
    }
    for p in Provider::all() {
        if !cfg.enabled(p) {
            continue;
        }
        let outcome = build_fetcher(p, cfg, http).fetch();
        println!("{}", format_once(p, &outcome));
    }
    Ok(())
}

fn format_once(p: Provider, o: &FetchOutcome) -> String {
    match o {
        FetchOutcome::Ok(s) => {
            let windows: Vec<String> = s
                .windows
                .iter()
                .map(|w| {
                    format!(
                        "{} {:>3.0}% ({})",
                        w.name,
                        w.used_percent.round(),
                        time_util::fmt_reset(w.resets_at)
                    )
                })
                .collect();
            let src = match s.source {
                Source::Live => "live",
                Source::CachedFile => "cached",
            };
            format!(
                "{:<10} {:<8} {}  [{src}, {} ago]",
                p.label(),
                s.tier,
                windows.join("  |  "),
                time_util::fmt_age(s.fetched_at)
            )
        }
        FetchOutcome::Expired(d) => format!("{:<10} EXPIRED  {d}", p.label()),
        FetchOutcome::Error(e) => format!("{:<10} ERROR    {e}", p.label()),
        FetchOutcome::Note(n) => format!("{:<10} —        {n}", p.label()),
    }
}

fn run_tui(
    cfg: Arc<config::Config>,
    http: reqwest::blocking::Client,
    config_note: Option<String>,
) -> anyhow::Result<()> {
    // Channels: pollers -> render; input thread -> render; redraw tick.
    let (res_tx, res_rx) = unbounded::<Msg>();
    let (in_tx, in_rx) = unbounded::<KeyEvent>();
    let tick_rx = tick(Duration::from_millis(cfg.ui_tick_ms));
    let mut cmd_map: HashMap<Provider, Sender<Cmd>> = HashMap::new();

    for p in Provider::all() {
        if !cfg.enabled(p) {
            continue;
        }
        let (cmd_tx, cmd_rx) = unbounded::<Cmd>();
        cmd_map.insert(p, cmd_tx);
        let interval = Duration::from_secs(cfg.interval_secs(p));
        spawn_poller(
            build_fetcher(p, &cfg, &http),
            interval,
            res_tx.clone(),
            cmd_rx,
        );
    }

    spawn_input_thread(in_tx.clone());

    // Terminal setup (after threads so a setup failure restores cleanly).
    enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen)?;
    set_panic_hook();

    let backend = CrosstermBackend::new(stdout());
    let mut term = Terminal::new(backend)?;

    let mut application = app::App::new(cfg.clone(), config_note);
    let channels = app::Channels {
        results: res_rx,
        input: in_rx,
        tick: tick_rx,
        cmd: cmd_map,
        _results_keepalive: res_tx,
        _input_keepalive: in_tx,
    };

    let result = app::run(&mut term, &mut application, &channels);

    restore_terminal();
    result?;
    Ok(())
}

fn print_help() {
    println!(
        "multi-provider-usage-widget {} — multi-provider AI subscription usage TUI",
        consts::APP_VERSION
    );
    println!();
    println!("USAGE:");
    println!("  multi-provider-usage-widget            Run the live auto-refreshing TUI (default)");
    println!("  multi-provider-usage-widget --once     Fetch each provider once, print a text summary, exit");
    println!("  multi-provider-usage-widget --offline  Local files only: no network, no token refresh");
    println!("  multi-provider-usage-widget --no-refresh  Make usage calls but never refresh/rotate tokens");
    println!("  multi-provider-usage-widget --snapshot Render one frame to stdout (no TTY); --size WxH to set size");
    println!("  multi-provider-usage-widget --help     Show this help");
    println!();
    println!("TUI keys: q quit · r refresh all · 1/2/3 refresh one provider");
    println!("Config:   ~/.config/multi-provider-usage-widget/config.toml");
    println!("Log:      ~/.cache/multi-provider-usage-widget/multi-provider-usage-widget.log");
}

fn spawn_input_thread(tx: Sender<KeyEvent>) {
    std::thread::spawn(move || {
        loop {
            match event::read() {
                Ok(Event::Key(k)) if k.kind == KeyEventKind::Press => {
                    if tx.send(k).is_err() {
                        break;
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(stdout(), LeaveAlternateScreen);
}

fn set_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        prev(info);
    }));
}

/// Log to `~/.cache/multi-provider-usage-widget/multi-provider-usage-widget.log`. Never logs to stdout/stderr while the TUI
/// owns the terminal. Failure to set up logging is non-fatal.
fn init_logging() {
    use tracing_subscriber::EnvFilter;
    let Some(dir) = dirs::cache_dir().map(|d| d.join("multi-provider-usage-widget")) else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("multi-provider-usage-widget.log");
    if let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let make_writer = move || file.try_clone().expect("clone log file handle");
        let _ = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(make_writer)
            .with_env_filter(
                EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
            )
            .try_init();
    }
}
