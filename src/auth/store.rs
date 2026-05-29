//! Reading and atomic write-back of each provider's native credential file.
//!
//! Files are parsed as `serde_json::Value` so that fields we don't understand
//! (Codex's `OPENAI_API_KEY`/`id_token`/`auth_mode`, Grok's ~15 profile fields)
//! round-trip untouched. Only the known token fields are mutated.

use super::AuthError;
use super::refresh::RefreshResult;
use crate::model::Provider;
use crate::time_util;
use jiff::Timestamp;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::PathBuf;

/// Normalised view of a credential file plus the raw JSON for write-back.
pub struct StoredAuth {
    pub access: String,
    pub refresh: Option<String>,
    pub expires_at: Option<Timestamp>,
    pub tier: Option<String>,
    pub account_id: Option<String>,
    pub raw: Value,
}

fn home() -> Result<PathBuf, AuthError> {
    dirs::home_dir().ok_or_else(|| AuthError::Io("no home directory".into()))
}

pub fn cred_path(provider: Provider) -> Result<PathBuf, AuthError> {
    let h = home()?;
    Ok(match provider {
        Provider::Claude => h.join(".claude").join(".credentials.json"),
        Provider::Codex => h.join(".codex").join("auth.json"),
        Provider::Grok => h.join(".grok").join("auth.json"),
    })
}

fn lock_path(provider: Provider) -> Result<PathBuf, AuthError> {
    let cred = cred_path(provider)?;
    let dir = cred
        .parent()
        .ok_or_else(|| AuthError::Io("credential file has no parent dir".into()))?;
    let name = match provider {
        Provider::Claude => ".multi-provider-usage-widget-claude.lock",
        Provider::Codex => ".multi-provider-usage-widget-codex.lock",
        Provider::Grok => ".multi-provider-usage-widget-grok.lock",
    };
    Ok(dir.join(name))
}

fn read_value(provider: Provider) -> Result<Value, AuthError> {
    let path = cred_path(provider)?;
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(AuthError::NotLoggedIn(provider.label()));
        }
        Err(e) => return Err(AuthError::Io(e.to_string())),
    };
    serde_json::from_str(&text).map_err(|e| AuthError::Parse(e.to_string()))
}

/// Find the single top-level entry in Grok's `auth.json` (keyed by
/// `"<issuer>::<client_id>"`) that holds the token fields.
pub fn grok_entry_key(v: &Value) -> Option<String> {
    v.as_object()?
        .iter()
        .find(|(_, val)| val.get("refresh_token").is_some() && val.get("key").is_some())
        .map(|(k, _)| k.clone())
}

pub fn load(provider: Provider) -> Result<StoredAuth, AuthError> {
    let raw = read_value(provider)?;
    let not_logged_in = || AuthError::NotLoggedIn(provider.label());

    match provider {
        Provider::Claude => {
            let o = raw.get("claudeAiOauth").ok_or_else(not_logged_in)?;
            let access = o
                .get("accessToken")
                .and_then(|x| x.as_str())
                .ok_or_else(not_logged_in)?
                .to_string();
            let refresh = o
                .get("refreshToken")
                .and_then(|x| x.as_str())
                .map(String::from);
            let expires_at = o
                .get("expiresAt")
                .and_then(|x| x.as_i64())
                .and_then(time_util::from_unix_millis);
            let tier = o
                .get("subscriptionType")
                .and_then(|x| x.as_str())
                .map(String::from);
            Ok(StoredAuth {
                access,
                refresh,
                expires_at,
                tier,
                account_id: None,
                raw,
            })
        }
        Provider::Codex => {
            let t = raw.get("tokens").ok_or_else(not_logged_in)?;
            let access = t
                .get("access_token")
                .and_then(|x| x.as_str())
                .ok_or_else(not_logged_in)?
                .to_string();
            let refresh = t
                .get("refresh_token")
                .and_then(|x| x.as_str())
                .map(String::from);
            let account_id = t
                .get("account_id")
                .and_then(|x| x.as_str())
                .map(String::from);
            let expires_at = super::jwt_exp(&access);
            Ok(StoredAuth {
                access,
                refresh,
                expires_at,
                tier: None,
                account_id,
                raw,
            })
        }
        Provider::Grok => {
            let key = grok_entry_key(&raw).ok_or_else(not_logged_in)?;
            let e = &raw[&key];
            let access = e
                .get("key")
                .and_then(|x| x.as_str())
                .ok_or_else(not_logged_in)?
                .to_string();
            let refresh = e
                .get("refresh_token")
                .and_then(|x| x.as_str())
                .map(String::from);
            let expires_at = e
                .get("expires_at")
                .and_then(|x| x.as_str())
                .and_then(time_util::parse_rfc3339)
                .or_else(|| super::jwt_exp(&access));
            Ok(StoredAuth {
                access,
                refresh,
                expires_at,
                tier: None,
                account_id: e.get("team_id").and_then(|x| x.as_str()).map(String::from),
                raw,
            })
        }
    }
}

/// Apply refreshed tokens into the raw JSON (preserving everything else),
/// update the in-memory `StoredAuth`, and write the file back atomically.
pub fn apply_and_write(
    provider: Provider,
    stored: &mut StoredAuth,
    res: &RefreshResult,
) -> Result<(), AuthError> {
    let now = time_util::now().as_second();

    match provider {
        Provider::Claude => {
            let expires_ms = res.expires_in.map(|s| (now + s) * 1000);
            if let Some(o) = stored
                .raw
                .get_mut("claudeAiOauth")
                .and_then(|x| x.as_object_mut())
            {
                o.insert("accessToken".into(), Value::String(res.access.clone()));
                if let Some(rt) = &res.refresh {
                    o.insert("refreshToken".into(), Value::String(rt.clone()));
                }
                if let Some(ms) = expires_ms {
                    o.insert("expiresAt".into(), Value::Number(ms.into()));
                }
            }
            stored.expires_at = expires_ms.and_then(time_util::from_unix_millis);
        }
        Provider::Codex => {
            if let Some(t) = stored.raw.get_mut("tokens").and_then(|x| x.as_object_mut()) {
                t.insert("access_token".into(), Value::String(res.access.clone()));
                if let Some(rt) = &res.refresh {
                    t.insert("refresh_token".into(), Value::String(rt.clone()));
                }
            }
            if let Some(obj) = stored.raw.as_object_mut() {
                obj.insert(
                    "last_refresh".into(),
                    Value::String(time_util::now().to_string()),
                );
            }
            stored.expires_at = super::jwt_exp(&res.access);
        }
        Provider::Grok => {
            let key = grok_entry_key(&stored.raw)
                .ok_or_else(|| AuthError::Parse("grok entry key missing".into()))?;
            let expires_iso = res
                .expires_in
                .and_then(|s| time_util::from_unix_secs(now + s))
                .map(|ts| ts.to_string());
            if let Some(e) = stored.raw.get_mut(&key).and_then(|x| x.as_object_mut()) {
                e.insert("key".into(), Value::String(res.access.clone()));
                if let Some(rt) = &res.refresh {
                    e.insert("refresh_token".into(), Value::String(rt.clone()));
                }
                if let Some(iso) = &expires_iso {
                    e.insert("expires_at".into(), Value::String(iso.clone()));
                }
            }
            stored.expires_at = expires_iso
                .as_deref()
                .and_then(time_util::parse_rfc3339)
                .or_else(|| super::jwt_exp(&res.access));
        }
    }

    stored.access = res.access.clone();
    if res.refresh.is_some() {
        stored.refresh = res.refresh.clone();
    }

    let path = cred_path(provider)?;
    atomic_write(&path, &stored.raw)
}

fn atomic_write(path: &std::path::Path, value: &Value) -> Result<(), AuthError> {
    let parent = path
        .parent()
        .ok_or_else(|| AuthError::Io("no parent directory".into()))?;
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "cred".into());
    let tmp = parent.join(format!(".{fname}.tmp.{}", std::process::id()));
    let serialized =
        serde_json::to_string_pretty(value).map_err(|e| AuthError::Parse(e.to_string()))?;

    let io = |e: std::io::Error| AuthError::Io(e.to_string());
    {
        let mut f = File::create(&tmp).map_err(io)?;
        f.write_all(serialized.as_bytes()).map_err(io)?;
        f.flush().map_err(io)?;
        f.sync_all().map_err(io)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).map_err(io)?;
    }
    fs::rename(&tmp, path).map_err(io)?;
    Ok(())
}

/// Run `f` while holding an exclusive advisory lock on the provider's lock file.
pub fn with_lock<T>(
    provider: Provider,
    f: impl FnOnce() -> Result<T, AuthError>,
) -> Result<T, AuthError> {
    let path = lock_path(provider)?;
    let file = File::create(&path).map_err(|e| AuthError::Io(e.to_string()))?;
    let mut lock = fd_lock::RwLock::new(file);
    let _guard = lock
        .write()
        .map_err(|e| AuthError::Io(format!("lock: {e}")))?;
    f()
}
