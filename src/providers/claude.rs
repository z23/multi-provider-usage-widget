//! Claude (Anthropic) usage via the OAuth usage endpoint.

use super::{FetchErr, FetchOutcome, Fetcher};
use crate::auth;
use crate::config::Config;
use crate::consts;
use crate::model::{Provider, ProviderSnapshot, Source, UsageWindow};
use crate::time_util;
use jiff::Timestamp;
use serde_json::Value;
use std::sync::Arc;

pub struct ClaudeFetcher {
    pub cfg: Arc<Config>,
    pub http: reqwest::blocking::Client,
    /// Unix-seconds until which we suppress requests after a 429. 0 = none.
    /// `Cell` is fine — a fetcher is only ever touched by its own poller thread.
    pub backoff_until: std::cell::Cell<i64>,
}

impl Fetcher for ClaudeFetcher {
    fn provider(&self) -> Provider {
        Provider::Claude
    }

    fn fetch(&self) -> FetchOutcome {
        match self.try_fetch() {
            Ok(s) => FetchOutcome::Ok(s),
            Err(e) => e.into_outcome(),
        }
    }
}

impl ClaudeFetcher {
    fn try_fetch(&self) -> Result<ProviderSnapshot, FetchErr> {
        if self.cfg.offline {
            return Err(FetchErr::Error(
                "offline (no local Claude usage source)".into(),
            ));
        }
        let now = time_util::now().as_second();
        if self.backoff_until.get() > now {
            let wait = self.backoff_until.get() - now;
            return Err(FetchErr::Error(format!(
                "rate-limited; retrying in {}",
                time_util::fmt_compact(wait)
            )));
        }

        let auth = auth::ensure_fresh(Provider::Claude, &self.cfg, &self.http)?;
        let (status, body) = self.get_usage(&auth.access)?;

        if status == 401 && self.cfg.refresh.tolerate_401 {
            let auth2 = auth::force_refresh(Provider::Claude, &self.cfg, &self.http, &auth.access)?;
            let (s2, b2) = self.get_usage(&auth2.access)?;
            if s2 == 401 {
                return Err(FetchErr::Expired(
                    "unauthorized after refresh — run `claude` to re-login".into(),
                ));
            }
            return parse_usage(&b2, auth2.tier);
        }
        if status == 429 {
            // Exponential-ish backoff (the 300s poll floor already throttles).
            let wait = (self.cfg.claude.interval_secs as i64 * 2).clamp(300, 1800);
            self.backoff_until.set(now + wait);
            return Err(FetchErr::Error(format!(
                "rate-limited (429); backing off {}",
                time_util::fmt_compact(wait)
            )));
        }
        if status != 200 {
            return Err(FetchErr::Error(format!("usage endpoint HTTP {status}")));
        }
        parse_usage(&body, auth.tier)
    }

    fn get_usage(&self, access: &str) -> Result<(u16, Value), FetchErr> {
        let resp = self
            .http
            .get(consts::CLAUDE_USAGE_URL)
            .bearer_auth(access)
            .header("anthropic-beta", consts::CLAUDE_ANTHROPIC_BETA)
            .header("anthropic-version", consts::CLAUDE_ANTHROPIC_VERSION)
            .header(reqwest::header::USER_AGENT, consts::CLAUDE_USER_AGENT)
            .send()
            .map_err(|e| FetchErr::Error(format!("request failed: {e}")))?;
        let status = resp.status().as_u16();
        let text = resp
            .text()
            .map_err(|e| FetchErr::Error(format!("read body: {e}")))?;
        let v = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
        Ok((status, v))
    }
}

/// Windows we recognise, in display order, with short labels.
const WINDOWS: &[(&str, &str)] = &[
    ("five_hour", "5h"),
    ("seven_day", "7d"),
    ("seven_day_opus", "opus"),
    ("seven_day_sonnet", "sonn"),
];

fn parse_usage(v: &Value, tier: Option<String>) -> Result<ProviderSnapshot, FetchErr> {
    let root = pick_root(v);

    // Decide whether utilization is a fraction (0..1) or a percent (0..100):
    // if every present value is <= 1.0, treat as a fraction and scale up.
    let mut raw_vals = Vec::new();
    for (k, _) in WINDOWS {
        if let Some(u) = root
            .get(*k)
            .and_then(|w| w.get("utilization"))
            .and_then(num)
        {
            raw_vals.push(u);
        }
    }
    let scale = if !raw_vals.is_empty() && raw_vals.iter().all(|x| *x <= 1.0) {
        100.0
    } else {
        1.0
    };

    let mut windows = Vec::new();
    for (key, label) in WINDOWS {
        let Some(w) = root.get(*key) else { continue };
        if w.is_null() {
            continue;
        }
        let Some(u) = w.get("utilization").and_then(num) else {
            continue;
        };
        let used = (u * scale).clamp(0.0, 100.0);
        // Keep the tile compact: drop the per-model windows when unused.
        if (*key == "seven_day_opus" || *key == "seven_day_sonnet") && used <= 0.0 {
            continue;
        }
        let resets_at = w.get("resets_at").and_then(parse_reset);
        windows.push(UsageWindow {
            name: (*label).to_string(),
            used_percent: used,
            resets_at,
        });
    }

    if windows.is_empty() {
        tracing::warn!("claude usage: no recognised windows in {v}");
        return Err(FetchErr::Error(
            "usage response had no recognised windows".into(),
        ));
    }
    tracing::debug!(
        "claude usage parsed: {} windows (scale {scale})",
        windows.len()
    );

    Ok(ProviderSnapshot {
        provider: Provider::Claude,
        tier: tier.unwrap_or_else(|| "—".into()),
        windows,
        fetched_at: time_util::now(),
        source: Source::Live,
        note: None,
    })
}

/// The usage windows may sit at the top level or nested under a key.
fn pick_root(v: &Value) -> &Value {
    if v.get("five_hour").is_some() || v.get("seven_day").is_some() {
        return v;
    }
    for key in ["usage", "data", "limits"] {
        if let Some(inner) = v.get(key)
            && (inner.get("five_hour").is_some() || inner.get("seven_day").is_some())
        {
            return inner;
        }
    }
    v
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
}

/// `resets_at` may be an ISO string, unix seconds, or unix milliseconds.
fn parse_reset(v: &Value) -> Option<Timestamp> {
    if let Some(s) = v.as_str() {
        return time_util::parse_rfc3339(s);
    }
    if let Some(n) = v.as_i64() {
        if n > 1_000_000_000_000 {
            return time_util::from_unix_millis(n);
        }
        return time_util::from_unix_secs(n);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_values_pass_through() {
        let v = serde_json::json!({
            "five_hour": {"utilization": 42.0, "resets_at": "2030-01-01T00:00:00Z"},
            "seven_day": {"utilization": 18.0, "resets_at": "2030-01-02T00:00:00Z"}
        });
        let s = parse_usage(&v, Some("max".into())).unwrap();
        assert_eq!(s.tier, "max");
        assert_eq!(s.windows.len(), 2);
        assert!((s.windows[0].used_percent - 42.0).abs() < 1e-9);
        assert!(s.windows[0].resets_at.is_some());
    }

    #[test]
    fn fractional_values_scaled_to_percent() {
        let v = serde_json::json!({
            "five_hour": {"utilization": 0.42},
            "seven_day": {"utilization": 0.18}
        });
        let s = parse_usage(&v, None).unwrap();
        assert!((s.windows[0].used_percent - 42.0).abs() < 1e-9);
    }

    #[test]
    fn unused_model_windows_dropped() {
        let v = serde_json::json!({
            "five_hour": {"utilization": 10.0},
            "seven_day": {"utilization": 5.0},
            "seven_day_opus": {"utilization": 0.0}
        });
        let s = parse_usage(&v, None).unwrap();
        assert_eq!(s.windows.len(), 2);
    }
}
