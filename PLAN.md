# Multi-Provider Token Widget

A standalone full-screen **Rust + ratatui** TUI (`mptw`) that displays current usage limits for three AI subscriptions side-by-side — **Claude** (Pro/Max), **Codex** (ChatGPT), and **SuperGrok** — auto-refreshing on per-provider timers, with **automatic OAuth token refresh** written back to each CLI's native credential file.

## Context

I want one glanceable view of how much of my session (5-hour) and weekly limits I've used across all three AI subscriptions I pay for, updating regularly, so I stop hitting limits by surprise. There is no off-the-shelf tool that unifies all three. The hard part — already researched and verified against the local CLIs on 2026-05-29 — is that each provider exposes usage completely differently, and the credential tokens expire and must be refreshed. This plan captures the verified data sources, the exact API constants, and a Rust/ratatui architecture to build it.

**Decisions made (via clarifying questions):** Rust + ratatui · standalone live auto-refreshing TUI · live-ping SuperGrok for its short window (accepting the per-poll quota cost, gated + conservative cadence) · the widget auto-refreshes OAuth tokens itself.

## Data-source ground truth (verified locally)

| Provider | Session window | Weekly window | Primary read | Cost / caveat |
|---|---|---|---|---|
| **Claude** | ✅ `five_hour.utilization` | ✅ `seven_day.utilization` (+ `seven_day_opus`, `seven_day_sonnet`, `overage`) | `GET api.anthropic.com/api/oauth/usage` | endpoint is aggressively rate-limited → poll ≥ 5 min |
| **Codex** | ✅ `primary.used_percent` (5h) | ✅ `secondary.used_percent` (7d) | `GET chatgpt.com/backend-api/wham/usage` (cheap status endpoint, **not** a chat completion) | falls back to newest local `rollout-*.jsonl` snapshot |
| **SuperGrok** | ⚠️ short rolling window only | ❌ does not exist | live request to `cli-chat-proxy.grok.com` + `check_subscription` | each live ping **consumes one query** (~15 / 2h); exact usage field needs live verification (no `x-ratelimit-*` headers exist) |

**Confirmed via direct inspection:** the Codex `rate_limits` JSONL snapshot schema; all three credential-file structures (token field paths below); that Grok's CLI keeps **no** local usage snapshot (logs are plain app logs) and its stored token is currently expired.

## Pinned API constants (confirmed from binaries / `openai/codex` source)

These are public client IDs / endpoints — **not secrets**. The actual tokens live only in the credential files and are read at runtime. Centralize all of these in `src/consts.rs`.

### Claude (`~/.claude/.credentials.json` → `claudeAiOauth.{accessToken, refreshToken, expiresAt(ms epoch)}`)
- **Refresh:** `POST https://platform.claude.com/v1/oauth/token` · JSON `{grant_type:"refresh_token", client_id:"9d1c250a-e61b-44d9-88ed-5944d1962f5e", refresh_token}` · returns `access_token`, **rotated** `refresh_token`, `expires_in` (recompute `expiresAt`).
- **Usage:** `GET https://api.anthropic.com/api/oauth/usage` · headers `Authorization: Bearer …`, `anthropic-beta: oauth-2025-04-20`, `anthropic-version: 2023-06-01`, `User-Agent: claude-cli/<ver>`.
- **Response:** windows `five_hour` / `seven_day` / `seven_day_opus` / `seven_day_sonnet` / `overage`, each `{utilization, resets_at}`. (Verify at runtime: `utilization` units 0–1 vs 0–100, `resets_at` s vs ms, wrapper envelope.)

### Codex (`~/.codex/auth.json` → `tokens.{access_token, refresh_token, account_id}`, `last_refresh`)
- **Refresh:** `POST https://auth.openai.com/oauth/token` · JSON `{client_id:"app_EMoamEEZ73f0CkXaXp7hrann", grant_type:"refresh_token", refresh_token}` (no scope) · returns `id_token`, `access_token`, **rotated** `refresh_token` (no `expires_in` → decode JWT `exp` to get expiry).
- **Usage:** `GET https://chatgpt.com/backend-api/wham/usage` · headers `Authorization: Bearer …`, `ChatGPT-Account-Id: <account_id>`, `originator: codex_cli_rs`, `User-Agent: codex_cli_rs/<ver>`.
- **Schema:** `RateLimitSnapshot{limit_name, primary, secondary}`, window `{used_percent, window_minutes, resets_at(unix s)}`.
- **Fallback (zero network):** newest `~/.codex/sessions/**/rollout-*.jsonl` → last line `payload.type=="token_count"` → `payload.rate_limits` (same shape; `primary` win=300, `secondary` win=10080, `plan_type`).

### SuperGrok (`~/.grok/auth.json` → keyed by `"<issuer>::<client_id>"` → `{key=access JWT, refresh_token, expires_at(ISO), oidc_issuer, oidc_client_id, team_id}`)
- **Refresh:** `POST https://auth.x.ai/oauth2/token` · **form-urlencoded** `grant_type=refresh_token&client_id=b1a00492-073a-47ea-816f-4c329264a828&refresh_token=…` (+ `scope=offline_access grok-cli:access`) · returns `access_token`, `expires_in`, likely-rotated `refresh_token`. (Endpoint from OIDC discovery `auth.x.ai/.well-known/openid-configuration`.)
- **Usage:** **needs live runtime verification.** No `x-ratelimit-*` headers exist. Two signals to probe: (a) `check_subscription` (host likely `https://api.x.ai/auth/check_subscription`) for tier/paywall state — cheap, no chat quota; (b) a minimal request to `https://cli-chat-proxy.grok.com/v1/chat/completions` (headers `X-XAI-Token-Auth`, `x-grok-client-identifier`, `x-grok-client-version`) and read remaining/reset from the **response body** + `Retry-After`. The implementer must capture one live response to map fields before finalizing the Grok parser.

## Tech stack

`edition = "2024"`, `rust-version = "1.95"`. **Threads + channels** (blocking `reqwest`), **not** tokio — three sleepy pollers (1–20 min cadences) + a render loop is embarrassingly low-concurrency; async adds `fn` coloring and `Arc`/pinning for no benefit, and the file-lock refresh path is simpler synchronously.

Dependencies: `ratatui 0.29` + `crossterm 0.28` (UI; `Gauge`/`LineGauge`), `reqwest 0.12` `{blocking, json, rustls-tls}` (no OpenSSL), `serde`/`serde_json`, `toml 0.8` (config), `jiff 0.1` (tz-aware time; unix-s + ms-epoch + countdown formatting), `anyhow` + `thiserror`, `dirs 5`, `fd-lock 4` (refresh race), `crossbeam-channel 0.5` (`select!`), `glob 0.3` (rollout discovery), `base64 0.22` (decode JWT `exp` for Codex/Grok), `tracing` + `tracing-subscriber` (log **to a file** — never stdout while the alt-screen owns the terminal).

## Module layout

```
src/
  main.rs            terminal init/teardown + panic hook (restore term BEFORE printing), spawn pollers, run App
  app.rs             App state map<Provider,ProviderStatus>, select! event/refresh loop, key handling
  config.rs          Config + serde defaults, load ~/.config/mptw/config.toml
  model.rs           Provider, UsageWindow, ProviderSnapshot, ProviderStatus, Msg, Source
  consts.rs          ALL pinned URLs / client_ids / beta+UA headers (one-file source of truth)
  time_util.rs       humanize Span -> "2h14m" / "3d 5h"; reset countdown; "updated 14s ago"
  providers/{mod,claude,codex,grok}.rs   Provider trait, generic spawn_poller (cadence+command), per-provider fetch+parse
  auth/{mod,store,refresh}.rs            token expiry/JWT-exp; Value-based read + atomic write-back; OAuth refresh + rotation mitigation
  ui/{mod,tile,footer,theme}.rs          responsive 3-col / stacked layout, gauges, status badges, color thresholds
```
Root: `Cargo.toml`, `config.toml.example`, `README.md`.

## Core data model (`model.rs`)

- `enum Provider { Claude, Codex, Grok }` with `label()` / `all()`.
- `struct UsageWindow { name: &str, used_percent: f64, resets_at: jiff::Timestamp }` — normalize **all** reset times to absolute `Timestamp` at the parse boundary (Codex/Grok unix-s, Claude ISO8601/ms).
- `struct ProviderSnapshot { provider, tier: String, windows: Vec<UsageWindow>, fetched_at, source: Source(Live|CachedFile), extra: Option<String> }`.
- `enum ProviderStatus { Ok(snapshot), Stale{last, reason}, Expired{detail}, Error(String), Loading }`.
- `enum Msg { Snapshot(..), Failure{provider, status}, PollerExited{provider, why} }` — pollers → render thread.

Window mapping: Claude `[5h session, 7d weekly]`; Codex `[5h, 7d]`; Grok `[short window]` only (tile explicitly says "no weekly window").

## Event / refresh loop (`app.rs`)

- 1 render/input thread (owns terminal + state map); 1 input thread → key channel; 3 poller threads (one per enabled provider), each with its own cadence + a `Cmd{RefreshNow|Shutdown}` inbound channel; a 1 s `crossbeam_channel::tick` so countdowns animate without network.
- Poller loop: `fetch()` → send `Msg`; then `select!{ RefreshNow→fetch now, Shutdown→break, default(cadence)→fetch }`. `fetch()` returns `Result` and **never panics** — failure isolation per provider.
- Render loop: `select!` over results / input / tick, every branch falling through to a single `terminal.draw(...)` (coalesces bursts). Keys: `q`/Ctrl-C quit (broadcast Shutdown), `r` refresh-all (**excludes Grok unless opted-in**), `1/2/3` refresh one, `g` explicit Grok ping (quota-consuming).
- Merge rule: an `Err` when prior `Ok` data exists promotes to `Stale{last, reason}` (keep showing cached numbers) rather than discarding.

## Auth: store + refresh (`auth/`) — the highest-risk subsystem

- **Store (`store.rs`):** read each credential file as `serde_json::Value` so **unknown fields round-trip untouched** (Codex `OPENAI_API_KEY`/`id_token`/`auth_mode`/`last_refresh`; Grok's ~15 profile fields; Grok's dynamic top-level `"<issuer>::<client_id>"` key). Mutate only the known token fields. **Atomic write-back:** temp file in the same dir, set `0o600`, `sync_all`, `rename` over the original.
- **Refresh (`refresh.rs`):** per-provider `OAuthEndpoint` consts from `consts.rs`; standard `grant_type=refresh_token` (Claude/Codex JSON, Grok form-urlencoded); tolerant deserialize of `{access_token, refresh_token?, expires_in?}`.
- **Rotation-race mitigation (refresh tokens rotate on all three — whoever writes last invalidates the other's token):** (1) refresh **only when actually expired** (`now ≥ expiry − 60 s`; Claude from `expiresAt` ms, Codex/Grok from JWT `exp`) — this alone avoids most races; (2) `fd-lock` advisory lock around the read-refresh-write critical section; (3) **re-read inside the lock** — if another process already refreshed (expiry now in future), abort and use the fresh token; (4) atomic write-back; (5) **tolerate one 401** on a usage call — re-read store once and retry before declaring `Expired`; (6) max one refresh per poll cycle. `invalid_grant`/`refresh_token_expired` → `Expired{"run the CLI to re-login"}` (the widget never does interactive OAuth login).

## Config (`~/.config/mptw/config.toml`, serde defaults so a missing file still works)

`ui_tick_ms`; `[refresh]` `auto_refresh_tokens`, `expiry_skew_secs=60`, `use_file_lock`, `tolerate_401`; `[thresholds]` `warn=60`, `crit=85` (used→color); `[claude]` `enabled`, `interval_secs=300` with a **hard code floor of 300**; `[codex]` `enabled`, `interval_secs=90`, `prefer_live=true`, `rollout_glob`; `[grok]` `enabled`, `allow_quota_ping=false` (**must opt in** — each live fetch spends a query), `interval_secs=1200`, `warn_each_refresh=true`. Ship `config.toml.example`.

## Rendering (`ui/`)

Wide (≥ ~90 cols): three equal columns, one tile each. Each tile: status badge (`● OK` green / `◐ STALE`+age yellow / `✗ reauth` red / `! err` red / `… loading`), tier, then per window a `Gauge` (filled bar = **used %**, so red = nearly exhausted via `warn`/`crit` thresholds) + a countdown line ("resets 1h12m" / "resets 3d 5h" / "resetting…" if past). Codex tile labels `live` vs `cached(rollout)`. Footer: overall "updated 14s ago" + keybinds + Grok quota warning.

```
┌ Claude (team) ───────┐┌ Codex (plus) ────────┐┌ SuperGrok ───────────┐
│ ● OK · updated 14s   ││ ● OK · live · 31s    ││ ◐ STALE · 18m        │
│ 5h  ▕████░░░░░░▏ 42% ││ 5h  ▕███████░░▏ 78%  ││ 2h  ▕██████░░░▏ 60%  │
│     resets 1h12m     ││     resets 2h44m     ││     resets 41m       │
│ 7d  ▕██░░░░░░░░▏ 18% ││ 7d  ▕█░░░░░░░░░▏ 12% ││ (no weekly window)   │
└──────────────────────┘└──────────────────────┘└──────────────────────┘
 updated 14s ago · [q]uit [r]efresh [1/2/3] one [g] grok ping (costs 1 query)
```

Narrow (< ~90 cols): vertical stack, `Gauge`→`LineGauge`. Below a hard minimum: a "Terminal too small — resize" paragraph. Decide layout from `frame.area().width`.

## Build order (milestones)

- **M0** Skeleton: cargo project, terminal alt-screen/raw-mode lifecycle + panic hook that restores the terminal, `q` quits, placeholder tiles, file logging.
- **M1** `model.rs` + `config.rs` (TOML defaults) + `time_util.rs` (unit-tested humanizer); render sample snapshots through real layout at 80/100/140 cols.
- **M2** `auth/store.rs` readers for all three files (Value-based) + Codex rollout fallback parser; wire the Codex tile to **real local data, no network**.
- **M3** Live fetchers `providers/{claude,codex,grok}.rs` with current tokens; parse responses. **Runtime-verify here:** Claude `utilization`/`resets_at` units & envelope; Codex `wham/usage` envelope (single vs `_many`) & header casing; **capture one live Grok response to map where remaining/reset live.** Grok gated behind `allow_quota_ping`.
- **M4** `spawn_poller` + channels + `select!` loop + keybinds + Stale promotion; verify independent cadences and per-provider failure isolation.
- **M5** `auth/refresh.rs`: JWT `exp` decode, expiry-skew, `fd-lock` + re-read-inside-lock, atomic write-back, 401 tolerate-retry. Round-trip test that refresh preserves `OPENAI_API_KEY` / Grok profile fields. **Verify the real CLI still works after the widget refreshes its token.**
- **M6** Polish: Claude 429 exponential backoff honoring `Retry-After`; narrow/too-small degradation; Grok quota-warning UX; thresholds from config; `README` + `config.toml.example`.

## Verification

- `cargo build` / `cargo clippy` clean; `cargo test` for `time_util` humanizer and the Codex rollout parser (feed a saved `token_count` line, assert primary/secondary %).
- **M2 checkpoint:** Codex tile shows the real on-disk numbers (currently ~78% / 12%, stale from May 21) sourced from `rollout-*.jsonl` with no network.
- **M3 checkpoint:** run `mptw`, confirm Claude + Codex tiles show live percentages that match `claude` `/usage` and Codex `/status`; capture and document the live Grok response shape.
- **M5 checkpoint (critical):** with an intentionally-expired token, confirm the widget refreshes and writes back, **then run the corresponding native CLI (`claude`, `codex`, `grok`) and confirm it still authenticates** (no rotation breakage). Confirm `0o600` preserved and unknown fields intact (diff the JSON keys before/after).
- **End-to-end:** leave `mptw` open ~15 min; confirm tiles update on their own cadences, countdowns tick live, killing the network for one provider degrades only that tile to `Stale`, and a missing/expired token renders `Expired` without crashing the app.

## Risks & runtime-verification checklist

- **Grok usage extraction is unconfirmed** — no `x-ratelimit-*` headers; must map fields from a live response in M3; the short window may not cleanly express as a %. Honest fallback: show remaining/limit counts, or `check_subscription` tier + "usage N/A".
- **Grok quota burn** — live ping spends a query; hence opt-in gating, `r` excludes Grok, generous default interval, dedicated `g` key with visible cost warning.
- **Refresh-token rotation** could break the user's real CLIs if mishandled — mitigated by the 6-layer stack above; M5 explicitly verifies the CLI still works afterward.
- **Secrets** — credential files hold personal tokens; never log token values, preserve `0o600`, file-to-file round-trips only. (Org confidentiality directive in effect.)
- **Time/clock** — all resets normalized to absolute UTC `Timestamp`; display deltas not wall-clock; guard negative deltas → "resetting…".
- **Re-verify constants after CLI upgrades** — Claude (`platform.claude.com`, beta header) and Codex/Grok values can change between versions; `consts.rs` localizes the churn.
