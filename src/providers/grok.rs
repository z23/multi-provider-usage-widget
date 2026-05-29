//! SuperGrok (xAI) usage via the billing endpoint — the same data the Grok CLI
//! `/usage show` command displays: monthly credits used (%) and the reset date.
//!
//! This is a plain authenticated GET against `cli-chat-proxy.grok.com/v1/billing`
//! and does NOT consume any of your query allowance, so Grok auto-polls like the
//! other providers.

use super::{FetchErr, FetchOutcome, Fetcher};
use crate::auth;
use crate::config::Config;
use crate::consts;
use crate::model::{Provider, ProviderSnapshot, Source, UsageWindow};
use crate::time_util;
use serde_json::Value;
use std::sync::Arc;

pub struct GrokFetcher {
    pub cfg: Arc<Config>,
    pub http: reqwest::blocking::Client,
}

impl Fetcher for GrokFetcher {
    fn provider(&self) -> Provider {
        Provider::Grok
    }

    fn fetch(&self) -> FetchOutcome {
        if self.cfg.offline {
            return FetchOutcome::Note("offline".into());
        }
        match self.try_fetch() {
            Ok(s) => FetchOutcome::Ok(s),
            Err(e) => e.into_outcome(),
        }
    }
}

impl GrokFetcher {
    fn try_fetch(&self) -> Result<ProviderSnapshot, FetchErr> {
        let auth = auth::ensure_fresh(Provider::Grok, &self.cfg, &self.http)?;
        let (status, body) = self.get_billing(&auth.access)?;

        if status == 401 && self.cfg.refresh.tolerate_401 {
            let auth2 = auth::force_refresh(Provider::Grok, &self.cfg, &self.http, &auth.access)?;
            let (s2, b2) = self.get_billing(&auth2.access)?;
            if s2 == 401 {
                return Err(FetchErr::Expired(
                    "unauthorized after refresh — run `grok` to re-login".into(),
                ));
            }
            return parse_billing(&b2, auth2.tier);
        }
        if status != 200 {
            return Err(FetchErr::Error(format!("billing endpoint HTTP {status}")));
        }
        parse_billing(&body, auth.tier)
    }

    fn get_billing(&self, access: &str) -> Result<(u16, Value), FetchErr> {
        let resp = self
            .http
            .get(consts::GROK_BILLING_URL)
            .bearer_auth(access)
            .header("x-grok-client-identifier", "grok-cli")
            .header("x-grok-client-version", consts::GROK_CLIENT_VERSION)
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

fn parse_billing(v: &Value, tier: Option<String>) -> Result<ProviderSnapshot, FetchErr> {
    let cfg = v.get("config").unwrap_or(v);
    let used = cfg.pointer("/used/val").and_then(|x| x.as_f64());
    let limit = cfg.pointer("/monthlyLimit/val").and_then(|x| x.as_f64());
    let (Some(used), Some(limit)) = (used, limit) else {
        return Err(FetchErr::Error(
            "billing response missing used/monthlyLimit".into(),
        ));
    };
    if limit <= 0.0 {
        return Err(FetchErr::Error("billing monthlyLimit is zero".into()));
    }

    let used_percent = (100.0 * used / limit).clamp(0.0, 100.0);
    let resets_at = cfg
        .get("billingPeriodEnd")
        .and_then(|x| x.as_str())
        .and_then(time_util::parse_rfc3339);
    let on_demand = cfg
        .pointer("/onDemandCap/val")
        .and_then(|x| x.as_f64())
        .unwrap_or(0.0);

    let note = Some(format!(
        "{} / {} credits · pay-as-you-go {}",
        used as i64,
        limit as i64,
        if on_demand > 0.0 { "on" } else { "off" }
    ));

    Ok(ProviderSnapshot {
        provider: Provider::Grok,
        tier: tier.unwrap_or_default(),
        windows: vec![UsageWindow {
            name: "credits".into(),
            used_percent,
            resets_at,
        }],
        fetched_at: time_util::now(),
        source: Source::Live,
        note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_billing_credits() {
        let v = serde_json::json!({
            "config": {
                "monthlyLimit": {"val": 20000},
                "used": {"val": 2114},
                "onDemandCap": {"val": 0},
                "billingPeriodEnd": "2026-06-01T00:00:00+00:00"
            }
        });
        let s = parse_billing(&v, Some("SuperGrok".into())).unwrap();
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.windows[0].name, "credits");
        assert!((s.windows[0].used_percent - 10.57).abs() < 0.05);
        assert!(s.windows[0].resets_at.is_some());
        assert!(s.note.as_deref().unwrap().contains("pay-as-you-go off"));
    }

    #[test]
    fn missing_fields_errors() {
        let v = serde_json::json!({"config": {"used": {"val": 5}}});
        assert!(parse_billing(&v, None).is_err());
    }
}
