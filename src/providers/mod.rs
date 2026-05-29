//! Provider fetchers and the generic poller thread that drives them.

pub mod claude;
pub mod codex;
pub mod grok;

use crate::auth::AuthError;
use crate::model::{Msg, Provider, ProviderSnapshot, ProviderStatus};
use crossbeam_channel::{Receiver, Sender, select};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Command sent from the UI to a poller.
#[derive(Clone, Copy, Debug)]
pub enum Cmd {
    /// Fetch immediately.
    RefreshNow,
    Shutdown,
}

/// Result of one fetch attempt. Never panics out of a fetcher.
pub enum FetchOutcome {
    Ok(ProviderSnapshot),
    /// Token expired / not logged in — user must re-auth.
    Expired(String),
    /// Transient error (network/parse/rate-limit).
    Error(String),
    /// Informational, non-error state (e.g. Grok ping disabled).
    Note(String),
}

/// Internal error type used inside the `try_*` helpers; converts to an outcome.
#[derive(Debug)]
pub enum FetchErr {
    Expired(String),
    Error(String),
}

impl FetchErr {
    pub fn into_outcome(self) -> FetchOutcome {
        match self {
            FetchErr::Expired(d) => FetchOutcome::Expired(d),
            FetchErr::Error(e) => FetchOutcome::Error(e),
        }
    }
}

impl From<AuthError> for FetchErr {
    fn from(e: AuthError) -> Self {
        match e {
            AuthError::NotLoggedIn(_)
            | AuthError::NoRefreshToken
            | AuthError::RefreshRejected(_) => FetchErr::Expired(e.to_string()),
            _ => FetchErr::Error(e.to_string()),
        }
    }
}

pub trait Fetcher: Send {
    fn provider(&self) -> Provider;
    fn fetch(&self) -> FetchOutcome;
}

pub fn build_http() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .expect("build http client")
}

/// Convert a fetch outcome into a render-loop message for a provider.
pub fn outcome_to_msg(provider: Provider, outcome: FetchOutcome) -> Msg {
    match outcome {
        FetchOutcome::Ok(s) => Msg::Snapshot(s),
        FetchOutcome::Expired(d) => Msg::Failure {
            provider,
            status: ProviderStatus::Expired { detail: d },
        },
        FetchOutcome::Error(e) => Msg::Failure {
            provider,
            status: ProviderStatus::Error(e),
        },
        FetchOutcome::Note(n) => Msg::Failure {
            provider,
            status: ProviderStatus::Note(n),
        },
    }
}

/// Spawn a poller thread: fetch, send, then wait for either the interval to
/// elapse or a command to arrive.
pub fn spawn_poller(
    fetcher: Box<dyn Fetcher>,
    interval: Duration,
    results: Sender<Msg>,
    cmds: Receiver<Cmd>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let provider = fetcher.provider();
        loop {
            let outcome = fetcher.fetch();
            let msg = outcome_to_msg(provider, outcome);
            if results.send(msg).is_err() {
                break;
            }
            select! {
                recv(cmds) -> c => match c {
                    Ok(Cmd::RefreshNow) => continue,
                    Ok(Cmd::Shutdown) | Err(_) => break,
                },
                default(interval) => continue,
            }
        }
    })
}
