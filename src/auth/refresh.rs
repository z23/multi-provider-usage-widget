//! OAuth `refresh_token` exchanges per provider. Endpoints/client IDs are the
//! public values pinned in `consts`. Claude/Codex use JSON bodies; Grok uses
//! form-urlencoded (per its OIDC discovery document).

use super::AuthError;
use super::store::{StoredAuth, grok_entry_key};
use crate::consts;
use crate::model::Provider;
use serde_json::{Value, json};

pub struct RefreshResult {
    pub access: String,
    pub refresh: Option<String>,
    /// Lifetime in seconds, if the provider returned one.
    pub expires_in: Option<i64>,
}

pub fn refresh(
    provider: Provider,
    http: &reqwest::blocking::Client,
    refresh_token: &str,
    stored: &StoredAuth,
) -> Result<RefreshResult, AuthError> {
    match provider {
        Provider::Claude => refresh_json(
            http,
            consts::CLAUDE_TOKEN_URL,
            &json!({
                "grant_type": "refresh_token",
                "client_id": consts::CLAUDE_CLIENT_ID,
                "refresh_token": refresh_token,
            }),
        ),
        Provider::Codex => refresh_json(
            http,
            consts::CODEX_TOKEN_URL,
            &json!({
                "client_id": consts::CODEX_CLIENT_ID,
                "grant_type": "refresh_token",
                "refresh_token": refresh_token,
            }),
        ),
        Provider::Grok => refresh_grok(http, refresh_token, stored),
    }
}

fn refresh_json(
    http: &reqwest::blocking::Client,
    url: &str,
    body: &Value,
) -> Result<RefreshResult, AuthError> {
    let resp = http
        .post(url)
        .header("Content-Type", "application/json")
        .json(body)
        .send()
        .map_err(|e| AuthError::Http(e.to_string()))?;
    parse_token_response(resp)
}

fn refresh_grok(
    http: &reqwest::blocking::Client,
    refresh_token: &str,
    stored: &StoredAuth,
) -> Result<RefreshResult, AuthError> {
    // Prefer the client_id stored in the auth entry; fall back to the constant.
    let client_id = grok_entry_key(&stored.raw)
        .and_then(|k| {
            stored.raw[&k]
                .get("oidc_client_id")
                .and_then(|x| x.as_str())
                .map(String::from)
        })
        .unwrap_or_else(|| consts::GROK_CLIENT_ID.to_string());

    let params = [
        ("grant_type", "refresh_token"),
        ("client_id", client_id.as_str()),
        ("refresh_token", refresh_token),
        ("scope", consts::GROK_SCOPE),
    ];
    let resp = http
        .post(consts::GROK_TOKEN_URL)
        .form(&params)
        .send()
        .map_err(|e| AuthError::Http(e.to_string()))?;
    parse_token_response(resp)
}

fn parse_token_response(resp: reqwest::blocking::Response) -> Result<RefreshResult, AuthError> {
    let status = resp.status();
    let text = resp.text().map_err(|e| AuthError::Http(e.to_string()))?;
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);

    if !status.is_success() {
        let err = v.get("error").and_then(|x| x.as_str()).unwrap_or("");
        if matches!(
            err,
            "invalid_grant"
                | "refresh_token_expired"
                | "refresh_token_reused"
                | "refresh_token_invalidated"
        ) {
            return Err(AuthError::RefreshRejected(err.to_string()));
        }
        let snippet: String = text.chars().take(160).collect();
        return Err(AuthError::Http(format!(
            "token endpoint {}: {}",
            status.as_u16(),
            snippet
        )));
    }

    let access = v
        .get("access_token")
        .and_then(|x| x.as_str())
        .ok_or_else(|| AuthError::Parse("no access_token in refresh response".into()))?
        .to_string();
    let refresh = v
        .get("refresh_token")
        .and_then(|x| x.as_str())
        .map(String::from);
    let expires_in = v.get("expires_in").and_then(|x| x.as_i64());

    Ok(RefreshResult {
        access,
        refresh,
        expires_in,
    })
}
