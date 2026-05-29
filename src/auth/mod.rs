//! Credential reading, OAuth token refresh, and the rotation-race-safe
//! "ensure a fresh token" flow shared by all live providers.
//!
//! Refresh tokens rotate on all three providers, so a careless refresh could
//! invalidate the token the *real* CLI holds. The mitigations here:
//!   1. only refresh when actually expired (clock-based, with skew);
//!   2. take an advisory file lock around the read-refresh-write section;
//!   3. re-read the file inside the lock — if another process already
//!      refreshed, use that token instead of refreshing again;
//!   4. write back atomically (temp file + rename), preserving unknown fields;
//!   5. on a 401, re-read once and only refresh if the file is unchanged.

pub mod refresh;
pub mod store;

use crate::config::Config;
use crate::model::Provider;
use crate::time_util;
use base64::Engine as _;
use jiff::Timestamp;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("not logged in to {0} — run the CLI to authenticate")]
    NotLoggedIn(&'static str),
    #[error("token expired and no refresh token is stored — re-login via the CLI")]
    NoRefreshToken,
    #[error("refresh rejected ({0}) — re-login via the CLI")]
    RefreshRejected(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("parse error: {0}")]
    Parse(String),
    #[error("http error: {0}")]
    Http(String),
}

/// A validated set of credentials ready to make a usage call with.
#[derive(Clone, Debug)]
pub struct ValidAuth {
    pub access: String,
    pub tier: Option<String>,
    pub account_id: Option<String>,
}

/// Decode the `exp` claim from a JWT (no signature verification) into an
/// absolute timestamp. Used for Codex/Grok access tokens which don't carry a
/// separate expiry field in their credential files.
pub fn jwt_exp(token: &str) -> Option<Timestamp> {
    let payload_b64 = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let exp = v.get("exp")?.as_i64()?;
    time_util::from_unix_secs(exp)
}

/// True when `expires_at` is within `skew_secs` of now (or already past).
/// Unknown expiry returns false — we then rely on the 401 retry path rather
/// than guessing and refreshing needlessly.
pub fn near_expiry(expires_at: Option<Timestamp>, skew_secs: i64) -> bool {
    match expires_at {
        None => false,
        Some(ts) => time_util::secs_until(ts) <= skew_secs,
    }
}

enum RefreshMode {
    /// Refresh only if the stored token is expired/near-expiry.
    WhenExpired,
    /// 401 path: refresh only if the file still holds the token we just used
    /// (i.e. nobody else has refreshed it under us).
    IfUnchangedSince(String),
}

/// Read credentials, refreshing (and writing back) only if the token is
/// expired and auto-refresh is enabled.
pub fn ensure_fresh(
    provider: Provider,
    cfg: &Config,
    http: &reqwest::blocking::Client,
) -> Result<ValidAuth, AuthError> {
    obtain(provider, cfg, http, RefreshMode::WhenExpired)
}

/// Used after a 401: re-read, and refresh only if the file hasn't changed.
pub fn force_refresh(
    provider: Provider,
    cfg: &Config,
    http: &reqwest::blocking::Client,
    used_access: &str,
) -> Result<ValidAuth, AuthError> {
    obtain(
        provider,
        cfg,
        http,
        RefreshMode::IfUnchangedSince(used_access.to_string()),
    )
}

fn obtain(
    provider: Provider,
    cfg: &Config,
    http: &reqwest::blocking::Client,
    mode: RefreshMode,
) -> Result<ValidAuth, AuthError> {
    let mut stored = store::load(provider)?;

    let want_refresh = cfg.refresh.auto_refresh_tokens
        && !cfg.offline
        && match &mode {
            RefreshMode::WhenExpired => {
                near_expiry(stored.expires_at, cfg.refresh.expiry_skew_secs)
            }
            RefreshMode::IfUnchangedSince(_) => true,
        };

    if want_refresh {
        let run = || refresh_locked(provider, cfg, http, &mode);
        stored = if cfg.refresh.use_file_lock {
            store::with_lock(provider, run)?
        } else {
            run()?
        };
    }

    Ok(ValidAuth {
        access: stored.access,
        tier: stored.tier,
        account_id: stored.account_id,
    })
}

/// The critical section: re-read inside the lock, decide, refresh, write back.
fn refresh_locked(
    provider: Provider,
    cfg: &Config,
    http: &reqwest::blocking::Client,
    mode: &RefreshMode,
) -> Result<store::StoredAuth, AuthError> {
    let mut stored = store::load(provider)?;

    let do_refresh = match mode {
        RefreshMode::WhenExpired => near_expiry(stored.expires_at, cfg.refresh.expiry_skew_secs),
        // If the file already changed (someone else refreshed), use it as-is.
        RefreshMode::IfUnchangedSince(used) => &stored.access == used,
    };

    if do_refresh {
        let rt = stored.refresh.clone().ok_or(AuthError::NoRefreshToken)?;
        let result = refresh::refresh(provider, http, &rt, &stored)?;
        store::apply_and_write(provider, &mut stored, &result)?;
        tracing::info!("refreshed {} token", provider.label());
    }

    Ok(stored)
}
