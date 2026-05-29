//! Core data model shared across the app: providers, usage windows, snapshots,
//! per-provider status, and the messages pollers send to the render loop.

use jiff::Timestamp;

#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum Provider {
    Claude,
    Codex,
    Grok,
}

impl Provider {
    pub fn label(self) -> &'static str {
        match self {
            Provider::Claude => "Claude",
            Provider::Codex => "Codex",
            Provider::Grok => "SuperGrok",
        }
    }

    pub fn all() -> [Provider; 3] {
        [Provider::Claude, Provider::Codex, Provider::Grok]
    }
}

/// A single usage window (e.g. the 5-hour session limit or the 7-day weekly
/// limit). `used_percent` is always normalised to 0..=100.
#[derive(Clone, Debug)]
pub struct UsageWindow {
    pub name: String,
    pub used_percent: f64,
    /// Absolute reset time (UTC). `None` when the provider doesn't expose one.
    pub resets_at: Option<Timestamp>,
}

/// Where a snapshot's numbers came from — important for Codex, which can be
/// served live from the API or seeded from the last on-disk session snapshot.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Live,
    CachedFile,
}

#[derive(Clone, Debug)]
pub struct ProviderSnapshot {
    pub provider: Provider,
    pub tier: String,
    pub windows: Vec<UsageWindow>,
    pub fetched_at: Timestamp,
    pub source: Source,
    /// Optional one-line note shown under the windows (e.g. token totals).
    pub note: Option<String>,
}

/// The render-side state of one provider tile.
#[derive(Clone, Debug)]
pub enum ProviderStatus {
    /// Before the first result has arrived.
    Loading,
    /// Fresh, successful data.
    Ok(ProviderSnapshot),
    /// A fetch failed but we still have previous good data to show.
    Stale {
        last: ProviderSnapshot,
        reason: String,
    },
    /// Token expired and could not be refreshed — user must re-auth via the CLI.
    Expired { detail: String },
    /// A transient error (network / parse / rate-limit) with no cached data.
    Error(String),
    /// An informational, non-error state (e.g. Grok ping disabled).
    Note(String),
}

/// Messages sent from poller threads to the render/event loop.
#[derive(Clone, Debug)]
pub enum Msg {
    Snapshot(ProviderSnapshot),
    Failure {
        provider: Provider,
        status: ProviderStatus,
    },
}
