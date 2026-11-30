//! Connection configuration resolved strictly from CLI overrides and
//! environment variables (`RUMU_WS`, `RUMU_HOME`, `RUMU_TOKEN`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;

pub const DEFAULT_WS_URL: &str = "ws://127.0.0.1:7878/ws";
pub const DEFAULT_TIMEOUT_MS: u64 = 2_500;

/// Explicit CLI overrides (all optional; fall back to environment variables and defaults).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectionOverrides {
    pub ws: Option<String>,
    pub home: Option<PathBuf>,
    pub token: Option<String>,
    pub timeout_ms: Option<u64>,
}

/// Resolved stateless connection parameters for talking to a `rumu` server.
#[derive(Debug, Clone)]
pub struct ConnectionConfig {
    pub ws_url: String,
    pub rumu_home: PathBuf,
    pub token: Option<String>,
    pub token_source: Option<String>,
    pub timeout: Duration,
}

impl ConnectionConfig {
    pub fn resolve(overrides: &ConnectionOverrides) -> Self {
        let env_map: HashMap<String, String> = std::env::vars().collect();
        let home_dir = env_map
            .get("HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        Self::resolve_from(&env_map, home_dir.as_deref(), overrides)
    }

    pub fn resolve_from(
        env: &HashMap<String, String>,
        home_dir: Option<&Path>,
        overrides: &ConnectionOverrides,
    ) -> Self {
        let ws_url = resolve_ws_url(env, overrides.ws.as_deref());
        let rumu_home = resolve_rumu_home(env, overrides.home.as_deref(), home_dir);
        let (token, token_source) =
            resolve_token(env, overrides.token.as_deref(), &rumu_home);
        let timeout_ms = overrides
            .timeout_ms
            .or_else(|| {
                non_empty_env(env, "RUMU_MEM_TIMEOUT_MS").and_then(|s| s.trim().parse().ok())
            })
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .max(100);

        Self {
            ws_url,
            rumu_home,
            token,
            token_source,
            timeout: Duration::from_millis(timeout_ms),
        }
    }

    pub fn require_token(&self) -> Result<&str> {
        self.token.as_deref().ok_or_else(|| {
            anyhow::anyhow!(
                "rumu authentication token not found (checked --token, RUMU_TOKEN, and {})",
                self.rumu_home.join("token").display()
            )
        })
    }
}

pub fn expand_tilde(raw: &str, home_dir: Option<&Path>) -> PathBuf {
    if let Some(rest) = raw.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\'))
        && let Some(home) = home_dir
    {
        let stripped = rest.trim_start_matches(['/', '\\']);
        return if stripped.is_empty() {
            home.to_path_buf()
        } else {
            home.join(stripped)
        };
    }
    PathBuf::from(raw)
}

fn non_empty_env<'a>(env: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    env.get(key)
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
}

fn resolve_ws_url(env: &HashMap<String, String>, cli_ws: Option<&str>) -> String {
    if let Some(url) = cli_ws.map(str::trim).filter(|s| !s.is_empty()) {
        return url.to_owned();
    }
    if let Some(url) = non_empty_env(env, "RUMU_WS") {
        return url.trim().to_owned();
    }
    if let Some(url) = non_empty_env(env, "RUMU_URL") {
        return url.trim().to_owned();
    }
    let host = non_empty_env(env, "RUMU_HOST");
    let port = non_empty_env(env, "RUMU_PORT");
    if host.is_some() || port.is_some() {
        let h = host.unwrap_or("127.0.0.1").trim();
        let p = port.unwrap_or("7878").trim();
        return format!("ws://{h}:{p}/ws");
    }
    DEFAULT_WS_URL.to_owned()
}

fn resolve_rumu_home(
    env: &HashMap<String, String>,
    cli_home: Option<&Path>,
    home_dir: Option<&Path>,
) -> PathBuf {
    if let Some(path) = cli_home.filter(|p| !p.as_os_str().is_empty()) {
        return expand_tilde(&path.to_string_lossy(), home_dir);
    }
    if let Some(h) = non_empty_env(env, "RUMU_HOME") {
        return expand_tilde(h.trim(), home_dir);
    }
    if let Some(home) = home_dir {
        return home.join(".rumu");
    }
    PathBuf::from(".rumu")
}

fn resolve_token(
    env: &HashMap<String, String>,
    cli_token: Option<&str>,
    rumu_home: &Path,
) -> (Option<String>, Option<String>) {
    if let Some(tok) = cli_token.map(str::trim).filter(|s| !s.is_empty()) {
        return (Some(tok.to_owned()), Some("cli:--token".to_owned()));
    }
    if let Some(tok) = non_empty_env(env, "RUMU_TOKEN") {
        return (
            Some(tok.trim().to_owned()),
            Some("env:RUMU_TOKEN".to_owned()),
        );
    }
    let token_path = rumu_home.join("token");
    if let Ok(raw) = std::fs::read_to_string(&token_path) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return (
                Some(trimmed.to_owned()),
                Some(format!("file:{}", token_path.display())),
            );
        }
    }
    (None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_env_and_cli_precedence() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let default_rumu = home.join(".rumu");
        std::fs::create_dir_all(&default_rumu).unwrap();
        std::fs::write(default_rumu.join("token"), "abc123\n").unwrap();

        let env = HashMap::new();
        let cfg = ConnectionConfig::resolve_from(&env, Some(home), &ConnectionOverrides::default());
        assert_eq!(cfg.ws_url, DEFAULT_WS_URL);
        assert_eq!(cfg.rumu_home, default_rumu);
        assert_eq!(cfg.token.as_deref(), Some("abc123"));
        assert_eq!(cfg.timeout, Duration::from_millis(DEFAULT_TIMEOUT_MS));

        let mut env = HashMap::new();
        env.insert("RUMU_WS".into(), "ws://127.0.0.1:9000/ws".into());
        env.insert("RUMU_TOKEN".into(), "env-tok".into());
        env.insert("RUMU_MEM_TIMEOUT_MS".into(), "4000".into());
        let cfg = ConnectionConfig::resolve_from(&env, Some(home), &ConnectionOverrides::default());
        assert_eq!(cfg.ws_url, "ws://127.0.0.1:9000/ws");
        assert_eq!(cfg.token.as_deref(), Some("env-tok"));
        assert_eq!(cfg.timeout, Duration::from_millis(4000));

        let overrides = ConnectionOverrides {
            ws: Some("ws://127.0.0.1:9111/ws".into()),
            home: Some(PathBuf::from("~/custom-rumu")),
            token: Some("cli-tok".into()),
            timeout_ms: Some(1500),
        };
        let cfg = ConnectionConfig::resolve_from(&env, Some(home), &overrides);
        assert_eq!(cfg.ws_url, "ws://127.0.0.1:9111/ws");
        assert_eq!(cfg.rumu_home, home.join("custom-rumu"));
        assert_eq!(cfg.token.as_deref(), Some("cli-tok"));
        assert_eq!(cfg.timeout, Duration::from_millis(1500));
    }

    #[test]
    fn constructs_ws_url_from_host_and_port() {
        let mut env = HashMap::new();
        env.insert("RUMU_HOST".into(), "127.0.0.2".into());
        env.insert("RUMU_PORT".into(), "17878".into());
        let cfg = ConnectionConfig::resolve_from(&env, None, &ConnectionOverrides::default());
        assert_eq!(cfg.ws_url, "ws://127.0.0.2:17878/ws");
    }
}
