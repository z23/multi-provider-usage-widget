//! Codex (ChatGPT plan) usage. Primary source is the live `wham/usage`
//! endpoint; fallback is the newest on-disk session snapshot (zero network).

use super::{FetchErr, FetchOutcome, Fetcher};
use crate::auth;
use crate::config::{Config, expand_tilde};
use crate::consts;
use crate::model::{Provider, ProviderSnapshot, Source, UsageWindow};
use crate::time_util;
use jiff::Timestamp;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

pub struct CodexFetcher {
    pub cfg: Arc<Config>,
    pub http: reqwest::blocking::Client,
}

impl Fetcher for CodexFetcher {
    fn provider(&self) -> Provider {
        Provider::Codex
    }

    fn fetch(&self) -> FetchOutcome {
        // Try the preferred source first; on failure fall back to the other.
        let prefer_live = self.cfg.codex.prefer_live;
        let primary = if prefer_live {
            self.fetch_live()
        } else {
            self.fetch_rollout().map_err(FetchErr::Error)
        };

        let e1 = match primary {
            Ok(s) => return FetchOutcome::Ok(s),
            Err(e) => e,
        };
        tracing::warn!("codex primary source failed: {}", err_msg(&e1));

        let secondary = if prefer_live {
            self.fetch_rollout().map_err(FetchErr::Error)
        } else {
            self.fetch_live()
        };

        match secondary {
            Ok(mut s) => {
                if s.source == Source::CachedFile {
                    s.note = Some("live unavailable — from session log".into());
                }
                FetchOutcome::Ok(s)
            }
            // Surface the more user-actionable of the two errors.
            Err(e2) => match (&e1, &e2) {
                (FetchErr::Expired(d), _) | (_, FetchErr::Expired(d)) => {
                    FetchOutcome::Expired(d.clone())
                }
                _ => FetchOutcome::Error(err_msg(&e2)),
            },
        }
    }
}

fn err_msg(e: &FetchErr) -> String {
    match e {
        FetchErr::Expired(d) => d.clone(),
        FetchErr::Error(m) => m.clone(),
    }
}

impl CodexFetcher {
    fn fetch_live(&self) -> Result<ProviderSnapshot, FetchErr> {
        if self.cfg.offline {
            return Err(FetchErr::Error("offline".into()));
        }
        let auth = auth::ensure_fresh(Provider::Codex, &self.cfg, &self.http)?;
        let account = auth
            .account_id
            .clone()
            .ok_or_else(|| FetchErr::Error("no account_id in codex auth".into()))?;

        let (status, body) = self.get_usage(&auth.access, &account)?;
        if status == 401 && self.cfg.refresh.tolerate_401 {
            let auth2 = auth::force_refresh(Provider::Codex, &self.cfg, &self.http, &auth.access)?;
            let acct2 = auth2.account_id.clone().unwrap_or(account);
            let (s2, b2) = self.get_usage(&auth2.access, &acct2)?;
            if s2 == 401 {
                return Err(FetchErr::Expired(
                    "unauthorized after refresh — run `codex` to re-login".into(),
                ));
            }
            return parse_snapshot(&b2, Source::Live);
        }
        if status != 200 {
            return Err(FetchErr::Error(format!("wham/usage HTTP {status}")));
        }
        parse_snapshot(&body, Source::Live)
    }

    fn get_usage(&self, access: &str, account_id: &str) -> Result<(u16, Value), FetchErr> {
        let resp = self
            .http
            .get(consts::CODEX_USAGE_URL)
            .bearer_auth(access)
            .header("ChatGPT-Account-Id", account_id)
            .header("originator", consts::CODEX_ORIGINATOR)
            .header(reqwest::header::USER_AGENT, consts::CODEX_USER_AGENT)
            .send()
            .map_err(|e| FetchErr::Error(format!("request failed: {e}")))?;
        let status = resp.status().as_u16();
        let text = resp
            .text()
            .map_err(|e| FetchErr::Error(format!("read body: {e}")))?;
        let v = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
        // Log shape only (the body carries email/user_id — never log it).
        tracing::debug!("codex wham/usage: status={status} bytes={}", text.len());
        Ok((status, v))
    }

    fn fetch_rollout(&self) -> Result<ProviderSnapshot, String> {
        let pattern = expand_tilde(&self.cfg.codex.rollout_glob);
        let pattern_str = pattern.to_str().ok_or("invalid rollout glob path")?;
        let mut files: Vec<PathBuf> = glob::glob(pattern_str)
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();
        // Newest first by mtime.
        files.sort_by_key(|p| {
            fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0)
        });
        files.reverse();

        for f in files.iter().take(12) {
            if let Some((rl, ts)) = last_rate_limits(f) {
                let mut snap = parse_codex_usage(&rl, Source::CachedFile)?;
                if let Some(ts) = ts {
                    snap.fetched_at = ts;
                }
                snap.note = Some("from session log (no live data)".into());
                return Ok(snap);
            }
        }
        Err("no rate-limit snapshot found in Codex session logs".into())
    }
}

/// Scan a rollout JSONL file for the LAST `token_count` event that carries a
/// non-null `rate_limits`. Returns the rate-limit object and its event time.
fn last_rate_limits(path: &std::path::Path) -> Option<(Value, Option<Timestamp>)> {
    let content = fs::read_to_string(path).ok()?;
    let mut found = None;
    for line in content.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let payload = v.get("payload").unwrap_or(&v);
        if payload.get("type").and_then(|x| x.as_str()) != Some("token_count") {
            continue;
        }
        let Some(rl) = payload.get("rate_limits") else {
            continue;
        };
        if rl.is_null() {
            continue;
        }
        let ts = v
            .get("timestamp")
            .and_then(|x| x.as_str())
            .and_then(time_util::parse_rfc3339);
        found = Some((rl.clone(), ts));
    }
    found
}

fn parse_snapshot(v: &Value, source: Source) -> Result<ProviderSnapshot, FetchErr> {
    parse_codex_usage(v, source).map_err(FetchErr::Error)
}

/// Parse either Codex rate-limit shape into a snapshot. The live `wham/usage`
/// response nests `rate_limit.{primary_window,secondary_window}` with
/// `limit_window_seconds`/`reset_at` and a top-level `plan_type`; the on-disk
/// session log uses `rate_limits.{primary,secondary}` with
/// `window_minutes`/`resets_at`. `v` may be the full response or the
/// rate-limit object itself.
fn parse_codex_usage(v: &Value, source: Source) -> Result<ProviderSnapshot, String> {
    let rl = locate_rate_limit(v);
    let tier = v
        .get("plan_type")
        .and_then(|x| x.as_str())
        .or_else(|| rl.get("plan_type").and_then(|x| x.as_str()))
        .unwrap_or("—")
        .to_string();

    let mut windows = Vec::new();
    for (keys, fallback) in [
        (["primary", "primary_window"], "sess"),
        (["secondary", "secondary_window"], "week"),
    ] {
        let Some(w) = keys
            .iter()
            .find_map(|k| rl.get(*k))
            .filter(|w| !w.is_null())
        else {
            continue;
        };
        let Some(used) = w.get("used_percent").and_then(|x| x.as_f64()) else {
            continue;
        };
        // Duration as minutes: window_minutes (rollout) or limit_window_seconds/60 (live).
        let mins = w
            .get("window_minutes")
            .and_then(|x| x.as_i64())
            .or_else(|| {
                w.get("limit_window_seconds")
                    .and_then(|x| x.as_i64())
                    .map(|s| s / 60)
            });
        // Reset epoch (unix seconds): resets_at (rollout) or reset_at (live).
        let resets_at = w
            .get("resets_at")
            .or_else(|| w.get("reset_at"))
            .and_then(|x| x.as_i64())
            .and_then(time_util::from_unix_secs);
        windows.push(UsageWindow {
            name: window_label(mins, fallback),
            used_percent: used.clamp(0.0, 100.0),
            resets_at,
        });
    }

    if windows.is_empty() {
        return Err("no rate-limit windows in Codex response".into());
    }

    Ok(ProviderSnapshot {
        provider: Provider::Codex,
        tier,
        windows,
        fetched_at: time_util::now(),
        source,
        note: None,
    })
}

/// Find the object holding the windows: the value itself or a nested key.
fn locate_rate_limit(v: &Value) -> &Value {
    if has_windows(v) {
        return v;
    }
    for key in ["rate_limit", "rate_limits", "usage", "data"] {
        if let Some(inner) = v.get(key)
            && has_windows(inner)
        {
            return inner;
        }
    }
    v
}

fn has_windows(v: &Value) -> bool {
    ["primary", "secondary", "primary_window", "secondary_window"]
        .iter()
        .any(|k| v.get(*k).is_some())
}

fn window_label(mins: Option<i64>, fallback: &str) -> String {
    match mins {
        Some(300) => "5h".into(),
        Some(10080) => "7d".into(),
        Some(m) if m % 1440 == 0 => format!("{}d", m / 1440),
        Some(m) if m % 60 == 0 => format!("{}h", m / 60),
        Some(m) => format!("{m}m"),
        None => fallback.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_session_log_shape() {
        // The on-disk rollout shape: rate_limits.{primary,secondary}.
        let v = serde_json::json!({
            "primary": {"used_percent": 78.0, "window_minutes": 300, "resets_at": 1779375592_i64},
            "secondary": {"used_percent": 12.0, "window_minutes": 10080, "resets_at": 1779962392_i64},
            "plan_type": "plus"
        });
        let s = parse_codex_usage(&v, Source::CachedFile).unwrap();
        assert_eq!(s.tier, "plus");
        assert_eq!(s.windows.len(), 2);
        assert_eq!(s.windows[0].name, "5h");
        assert!((s.windows[0].used_percent - 78.0).abs() < 1e-9);
        assert_eq!(s.windows[1].name, "7d");
        assert!(s.windows[1].resets_at.is_some());
    }

    #[test]
    fn parses_live_wham_usage_shape() {
        // The live shape: top-level plan_type + rate_limit.*_window with
        // limit_window_seconds / reset_at.
        let v = serde_json::json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": {"used_percent": 1, "limit_window_seconds": 18000, "reset_at": 1780063485_i64},
                "secondary_window": {"used_percent": 3, "limit_window_seconds": 604800, "reset_at": 1780551306_i64}
            }
        });
        let s = parse_codex_usage(&v, Source::Live).unwrap();
        assert_eq!(s.tier, "plus");
        assert_eq!(s.windows.len(), 2);
        assert_eq!(s.windows[0].name, "5h"); // 18000s = 300min
        assert!((s.windows[0].used_percent - 1.0).abs() < 1e-9);
        assert_eq!(s.windows[1].name, "7d"); // 604800s = 10080min
        assert!(s.windows[1].resets_at.is_some());
    }

    #[test]
    fn locates_nested_rate_limit() {
        let v = serde_json::json!({"rate_limit": {"primary_window": {"used_percent": 5.0}}});
        assert!(has_windows(locate_rate_limit(&v)));
    }
}
