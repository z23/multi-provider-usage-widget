//! Pinned, public API constants — endpoints, OAuth client IDs, and required
//! headers — verified 2026-05-29 from the installed CLI binaries and the
//! open-source `openai/codex` sources.
//!
//! NOTE: every value here is a *public* client identifier or endpoint, never a
//! secret. The actual access/refresh tokens live only in each provider's
//! credential file and are read at runtime. Centralising the constants here
//! means a CLI upgrade that changes a host or beta header is a one-file fix.

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------------------------------------------------------------------------
// Claude (Anthropic / Claude Code)
// ---------------------------------------------------------------------------
pub const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
pub const CLAUDE_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
pub const CLAUDE_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
pub const CLAUDE_ANTHROPIC_BETA: &str = "oauth-2025-04-20";
pub const CLAUDE_ANTHROPIC_VERSION: &str = "2023-06-01";
pub const CLAUDE_USER_AGENT: &str = "claude-cli/2.1.156 (multi-provider-usage-widget)";

// ---------------------------------------------------------------------------
// Codex (OpenAI Codex CLI / ChatGPT plan)
// ---------------------------------------------------------------------------
pub const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
pub const CODEX_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
pub const CODEX_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const CODEX_ORIGINATOR: &str = "codex_cli_rs";
pub const CODEX_USER_AGENT: &str = "codex_cli_rs/0.133.0 (linux; x86_64) multi-provider-usage-widget";

// ---------------------------------------------------------------------------
// SuperGrok (xAI Grok CLI)
// ---------------------------------------------------------------------------
pub const GROK_TOKEN_URL: &str = "https://auth.x.ai/oauth2/token";
pub const GROK_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
pub const GROK_SCOPE: &str = "offline_access grok-cli:access";
/// Billing/credits endpoint — the data the Grok CLI `/usage show` displays.
/// A plain authenticated GET; does NOT consume any query allowance.
pub const GROK_BILLING_URL: &str = "https://cli-chat-proxy.grok.com/v1/billing";
pub const GROK_CLIENT_VERSION: &str = "0.2.11";
