//! User configuration, loaded from `~/.config/multi-provider-usage-widget/config.toml`. Every field
//! has a sane default (via `#[serde(default)]` + manual `Default` impls) so a
//! missing or partial file still yields a working config.

use serde::Deserialize;
use std::path::PathBuf;

/// Hard floor for the Claude poll interval — the usage endpoint is aggressively
/// rate-limited, so we never poll it faster than this regardless of config.
pub const CLAUDE_MIN_INTERVAL_SECS: u64 = 300;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Redraw cadence (ms) so countdowns/age tick without network traffic.
    pub ui_tick_ms: u64,
    pub refresh: RefreshCfg,
    pub thresholds: Thresholds,
    pub claude: ProviderCfg,
    pub codex: CodexCfg,
    pub grok: GrokCfg,
    /// Set by the `--offline` flag: read local files only, no network, no
    /// token refresh. Not read from the TOML file.
    #[serde(skip)]
    pub offline: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct RefreshCfg {
    /// Master switch for OAuth token auto-refresh + write-back.
    pub auto_refresh_tokens: bool,
    /// Treat a token as expired this many seconds before its real expiry.
    pub expiry_skew_secs: i64,
    /// Take an advisory file lock around the read-refresh-write critical section.
    pub use_file_lock: bool,
    /// On a 401, re-read the credential file and retry once before declaring
    /// the provider expired.
    pub tolerate_401: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Thresholds {
    /// used_percent below this is green.
    pub warn: f64,
    /// used_percent below this is yellow; at/above is red.
    pub crit: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ProviderCfg {
    pub enabled: bool,
    pub interval_secs: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct CodexCfg {
    pub enabled: bool,
    pub interval_secs: u64,
    /// Prefer the live `wham/usage` endpoint; fall back to the newest on-disk
    /// session snapshot when false or when the live call fails.
    pub prefer_live: bool,
    pub rollout_glob: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct GrokCfg {
    pub enabled: bool,
    pub interval_secs: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            ui_tick_ms: 1000,
            refresh: RefreshCfg::default(),
            thresholds: Thresholds::default(),
            claude: ProviderCfg {
                enabled: true,
                interval_secs: 300,
            },
            codex: CodexCfg::default(),
            grok: GrokCfg::default(),
            offline: false,
        }
    }
}

impl Default for RefreshCfg {
    fn default() -> Self {
        RefreshCfg {
            auto_refresh_tokens: true,
            expiry_skew_secs: 60,
            use_file_lock: true,
            tolerate_401: true,
        }
    }
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            warn: 60.0,
            crit: 85.0,
        }
    }
}

impl Default for ProviderCfg {
    fn default() -> Self {
        ProviderCfg {
            enabled: true,
            interval_secs: 300,
        }
    }
}

impl Default for CodexCfg {
    fn default() -> Self {
        CodexCfg {
            enabled: true,
            interval_secs: 300,
            prefer_live: true,
            rollout_glob: "~/.codex/sessions/**/rollout-*.jsonl".to_string(),
        }
    }
}

impl Default for GrokCfg {
    fn default() -> Self {
        GrokCfg {
            enabled: true,
            interval_secs: 300,
        }
    }
}

impl Config {
    /// `~/.config/multi-provider-usage-widget/config.toml`.
    pub fn path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("multi-provider-usage-widget").join("config.toml"))
    }

    /// Load from disk, falling back to defaults. Returns the config plus an
    /// optional human-readable note (e.g. a parse warning) for the UI/log.
    pub fn load() -> (Config, Option<String>) {
        let Some(path) = Config::path() else {
            return (Config::default(), None);
        };
        if !path.exists() {
            return (Config::default(), None);
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(mut cfg) => {
                    cfg.normalize();
                    (cfg, None)
                }
                Err(e) => (
                    Config::default(),
                    Some(format!("config parse error ({e}); using defaults")),
                ),
            },
            Err(e) => (
                Config::default(),
                Some(format!("config read error ({e}); using defaults")),
            ),
        }
    }

    /// Enforce invariants that must hold regardless of what the user wrote.
    fn normalize(&mut self) {
        if self.claude.interval_secs < CLAUDE_MIN_INTERVAL_SECS {
            self.claude.interval_secs = CLAUDE_MIN_INTERVAL_SECS;
        }
        if self.ui_tick_ms < 100 {
            self.ui_tick_ms = 100;
        }
    }

    pub fn enabled(&self, p: crate::model::Provider) -> bool {
        use crate::model::Provider::*;
        match p {
            Claude => self.claude.enabled,
            Codex => self.codex.enabled,
            Grok => self.grok.enabled,
        }
    }

    pub fn interval_secs(&self, p: crate::model::Provider) -> u64 {
        use crate::model::Provider::*;
        match p {
            Claude => self.claude.interval_secs.max(CLAUDE_MIN_INTERVAL_SECS),
            Codex => self.codex.interval_secs,
            Grok => self.grok.interval_secs,
        }
    }
}

/// Expand a leading `~/` to the user's home directory.
pub fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(path)
}
