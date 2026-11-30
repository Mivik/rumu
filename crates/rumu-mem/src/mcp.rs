//! Stateless read-only stdio MCP server exposing `rumu_*` memory inspection tools.

use std::collections::BTreeMap;

use anyhow::Result;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use crate::client::{ClientError, RumuClient, resolve_deck};
use crate::conn::ConnectionConfig;
use crate::protocol::{LibraryDeck, format_hunks, normalize_card_path};

const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];

pub struct McpServer {
    config: ConnectionConfig,
    client: Option<RumuClient>,
}

impl McpServer {
    pub fn new(config: ConnectionConfig) -> Self {
        Self {
            config,
            client: None,
        }
    }

    /// Run the newline-delimited JSON-RPC 2.0 MCP loop until EOF.
    pub async fn run<R, W>(&mut self, mut reader: R, mut writer: W) -> Result<()>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let req: Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(err) => {
                    let resp = jsonrpc_error(Value::Null, -32700, format!("parse error: {err}"));
                    write_json_line(&mut writer, &resp).await?;
                    continue;
                }
            };

            if let Some(resp) = self.handle_message(&req).await {
                write_json_line(&mut writer, &resp).await?;
            }
        }
        Ok(())
    }

    pub async fn handle_message(&mut self, req: &Value) -> Option<Value> {
        let id = req.get("id").cloned()?;
        let method = req
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        let resp = match method {
            "initialize" => {
                let requested = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(DEFAULT_PROTOCOL_VERSION);
                let version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
                    requested
                } else {
                    DEFAULT_PROTOCOL_VERSION
                };
                jsonrpc_result(
                    id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": {
                            "tools": {
                                "listChanged": false
                            }
                        },
                        "serverInfo": {
                            "name": "rumu-mem",
                            "version": env!("CARGO_PKG_VERSION"),
                        }
                    }),
                )
            }
            "ping" => jsonrpc_result(id, json!({})),
            "tools/list" => jsonrpc_result(id, json!({ "tools": tool_definitions() })),
            "tools/call" => self.handle_tool_call(id, &params).await,
            other => jsonrpc_error(id, -32601, format!("method not found: {other}")),
        };
        Some(resp)
    }

    async fn handle_tool_call(&mut self, id: Value, params: &Value) -> Value {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return jsonrpc_error(id, -32602, "missing `name` in tools/call".into());
        };
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));

        if !matches!(
            name,
            "rumu_list_decks"
                | "rumu_list_cards"
                | "rumu_read_card"
                | "rumu_search_cards"
                | "rumu_card_history"
                | "rumu_card_version"
        ) {
            return jsonrpc_error(id, -32602, format!("unknown tool `{name}`"));
        }

        match self.exec_tool_with_retry(name, &args).await {
            Ok(text) => jsonrpc_result(
                id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false
                }),
            ),
            Err(err) => jsonrpc_result(
                id,
                json!({
                    "content": [{ "type": "text", "text": format!("Error: {err}") }],
                    "isError": true
                }),
            ),
        }
    }

    async fn exec_tool_with_retry(&mut self, name: &str, args: &Value) -> Result<String> {
        match self.exec_tool_once(name, args).await {
            Ok(text) => Ok(text),
            Err(ToolExecError::Transport(_)) => {
                self.client = None;
                self.exec_tool_once(name, args)
                    .await
                    .map_err(|e| anyhow::anyhow!("{e}"))
            }
            Err(err) => Err(anyhow::anyhow!("{err}")),
        }
    }

    async fn ensure_client(&mut self) -> std::result::Result<&mut RumuClient, ToolExecError> {
        if self.client.is_none() {
            let token = self
                .config
                .require_token()
                .map_err(|e| ToolExecError::Message(e.to_string()))?;
            let connected =
                RumuClient::connect(&self.config.ws_url, token, self.config.timeout).await?;
            self.client = Some(connected);
        }
        Ok(self.client.as_mut().expect("client initialized"))
    }

    async fn exec_tool_once(
        &mut self,
        name: &str,
        args: &Value,
    ) -> std::result::Result<String, ToolExecError> {
        let client = self.ensure_client().await?;
        match name {
            "rumu_list_decks" => tool_list_decks(client).await,
            "rumu_list_cards" => tool_list_cards(client, args).await,
            "rumu_read_card" => tool_read_card(client, args).await,
            "rumu_search_cards" => tool_search_cards(client, args).await,
            "rumu_card_history" => tool_card_history(client, args).await,
            "rumu_card_version" => tool_card_version(client, args).await,
            other => Err(ToolExecError::Message(format!("unknown tool `{other}`"))),
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum ToolExecError {
    #[error("{0}")]
    Transport(String),
    #[error("{0}")]
    Message(String),
}

impl From<ClientError> for ToolExecError {
    fn from(err: ClientError) -> Self {
        if err.is_transport() {
            ToolExecError::Transport(err.to_string())
        } else {
            ToolExecError::Message(err.to_string())
        }
    }
}

async fn resolve_deck_or_err(
    client: &mut RumuClient,
    selector: &str,
) -> std::result::Result<LibraryDeck, ToolExecError> {
    let decks = client.decks().await?;
    resolve_deck(&decks, selector)
        .cloned()
        .ok_or_else(|| ToolExecError::Message(format!("unknown deck `{selector}`")))
}

async fn tool_list_decks(client: &mut RumuClient) -> std::result::Result<String, ToolExecError> {
    let decks = client.decks().await?;
    let projects = client.projects().await.unwrap_or_default();
    let workspaces = client.workspaces().await.unwrap_or_default();
    let ws_by_name: BTreeMap<&str, _> = workspaces.iter().map(|w| (w.name.as_str(), w)).collect();

    let mut out = String::new();
    out.push_str(&format!("Decks ({}):\n", decks.len()));
    if decks.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for d in &decks {
            out.push_str(&format!(
                "- `{}` (id: `{}`, kind: {}, cards: {})",
                d.name,
                d.id,
                d.kind(),
                d.cards
            ));
            if let Some(desc) = d
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                out.push_str(&format!(" — {desc}"));
            }
            out.push('\n');
        }
    }

    if !projects.is_empty() {
        out.push_str(&format!("\nProjects ({}):\n", projects.len()));
        for p in &projects {
            let privacy = if p.private { ", private" } else { "" };
            out.push_str(&format!("- `{}` (id: `{}`{privacy})", p.name, p.id));
            if let Some(desc) = p
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                out.push_str(&format!(" — {desc}"));
            }
            out.push('\n');
            if p.workspaces.is_empty() {
                out.push_str("  workspaces: (none)\n");
            } else {
                let ws_strs: Vec<String> = p
                    .workspaces
                    .iter()
                    .map(|name| match ws_by_name.get(name.as_str()) {
                        Some(w) => {
                            let loc = match &w.ssh {
                                Some(host) => format!("ssh:{host}"),
                                None => "local".to_owned(),
                            };
                            let ro = if w.read_only { ", ro" } else { "" };
                            format!("`{}` ({loc} {}{ro})", w.name, w.root)
                        }
                        None => format!("`{name}`"),
                    })
                    .collect();
                out.push_str(&format!("  workspaces: {}\n", ws_strs.join(", ")));
            }
        }
    }

    Ok(out.trim_end().to_owned())
}

async fn tool_list_cards(
    client: &mut RumuClient,
    args: &Value,
) -> std::result::Result<String, ToolExecError> {
    let deck_sel = required_str(args, "deck")?;
    let prefix = args
        .get("prefix")
        .and_then(Value::as_str)
        .map(|s| s.trim().trim_matches('/'))
        .filter(|s| !s.is_empty());

    let deck = resolve_deck_or_err(client, deck_sel).await?;
    let mut cards = client.cards(Some(&deck.id)).await?;

    if let Some(pref) = prefix {
        let dir_prefix = format!("{pref}/");
        cards.retain(|c| c.path == pref || c.path.starts_with(&dir_prefix));
    }

    let mut out = match prefix {
        Some(pref) => format!(
            "Cards in deck `{}` (id: `{}`) under `{pref}/` ({}):\n",
            deck.name,
            deck.id,
            cards.len()
        ),
        None => format!(
            "Cards in deck `{}` (id: `{}`) ({}):\n",
            deck.name,
            deck.id,
            cards.len()
        ),
    };

    if cards.is_empty() {
        out.push_str("  (none)");
        return Ok(out);
    }

    for c in &cards {
        let mut flags = Vec::new();
        if c.pinned {
            flags.push("pinned".to_owned());
        }
        if c.dangling {
            flags.push("dangling link".to_owned());
        } else if let Some(link) = &c.link {
            flags.push(format!("link -> {}:{}", link.deck, link.path));
        }
        let flag_str = if flags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", flags.join(", "))
        };
        out.push_str(&format!("- `{}`{flag_str}", c.path));
        if let Some(desc) = c
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str(&format!(" — {desc}"));
        }
        if !c.keywords.is_empty() {
            out.push_str(&format!(" (keywords: {})", c.keywords.join(", ")));
        }
        out.push('\n');
    }

    Ok(out.trim_end().to_owned())
}

async fn tool_read_card(
    client: &mut RumuClient,
    args: &Value,
) -> std::result::Result<String, ToolExecError> {
    let deck_sel = required_str(args, "deck")?;
    let path = normalize_card_path(required_str(args, "path")?);

    let deck = resolve_deck_or_err(client, deck_sel).await?;
    let detail = client.card(&deck.id, path).await?;

    let mut out = String::new();
    out.push_str(&format!(
        "Card: `{}/{}` (deck_id: `{}`)\n",
        deck.name, detail.card.path, deck.id
    ));
    out.push_str(&format!("view_rev: {}\n", detail.view_rev));
    out.push_str(&format!("pinned: {}\n", detail.card.pinned));
    if !detail.card.keywords.is_empty() {
        out.push_str(&format!("keywords: {}\n", detail.card.keywords.join(", ")));
    }
    if detail.linked {
        out.push_str("linked_by_others: true\n");
    }
    if detail.card.dangling {
        out.push_str("link_status: dangling\n");
    } else if let Some(link) = &detail.card.link {
        out.push_str(&format!("link_target: {}:{}\n", link.deck, link.path));
    }

    out.push_str("\n--- view ---\n");
    out.push_str(detail.view.trim_end());
    out.push('\n');

    if let Some(target) = &detail.target_view {
        out.push_str("\n--- target_view ---\n");
        out.push_str(target.trim_end());
        out.push('\n');
    }

    Ok(out.trim_end().to_owned())
}

async fn tool_search_cards(
    client: &mut RumuClient,
    args: &Value,
) -> std::result::Result<String, ToolExecError> {
    let query = required_str(args, "query")?.trim();
    if query.is_empty() {
        return Err(ToolExecError::Message("`query` must not be empty".into()));
    }
    let deck_sel = args
        .get("deck")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(10)
        .clamp(1, 50);

    let decks = client.decks().await?;
    let deck_names: BTreeMap<&str, &str> = decks
        .iter()
        .map(|d| (d.id.as_str(), d.name.as_str()))
        .collect();

    let deck_id = match deck_sel {
        Some(sel) => {
            let resolved = resolve_deck(&decks, sel)
                .ok_or_else(|| ToolExecError::Message(format!("unknown deck `{sel}`")))?;
            Some(resolved.id.as_str())
        }
        None => None,
    };

    let mut hits = client.search(query, deck_id).await?;
    let total = hits.len();
    hits.truncate(limit);

    if hits.is_empty() {
        return Ok(format!("No cards matched query `{query}`."));
    }

    let mut out = format!(
        "Search results for `{query}` (showing {} of {total}):\n",
        hits.len()
    );
    for (i, c) in hits.iter().enumerate() {
        let dname = deck_names.get(c.deck.as_str()).copied().unwrap_or(&c.deck);
        let pinned = if c.pinned { " [pinned]" } else { "" };
        out.push_str(&format!("{}. `{dname}/{}`{pinned}", i + 1, c.path));
        if let Some(desc) = c
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str(&format!(" — {desc}"));
        }
        out.push('\n');
        if let Some(snippet) = c
            .snippet
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str(&format!("   snippet: {snippet}\n"));
        }
    }

    Ok(out.trim_end().to_owned())
}

async fn tool_card_history(
    client: &mut RumuClient,
    args: &Value,
) -> std::result::Result<String, ToolExecError> {
    let deck_sel = required_str(args, "deck")?;
    let path = normalize_card_path(required_str(args, "path")?);

    let deck = resolve_deck_or_err(client, deck_sel).await?;
    let commits = client.history(&deck.id, path).await?;

    if commits.is_empty() {
        return Ok(format!(
            "No commit history found for `{}/{path}`.",
            deck.name
        ));
    }

    let mut out = format!(
        "History for `{}/{path}` ({} commits, newest first):\n",
        deck.name,
        commits.len()
    );
    for c in &commits {
        let session = c
            .session
            .as_deref()
            .map(|s| format!(", session: {s}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "- `{}` ({}) by {} at {}{session}: {}\n",
            c.short, c.commit, c.author, c.at, c.subject
        ));
    }

    Ok(out.trim_end().to_owned())
}

async fn tool_card_version(
    client: &mut RumuClient,
    args: &Value,
) -> std::result::Result<String, ToolExecError> {
    let deck_sel = required_str(args, "deck")?;
    let path = normalize_card_path(required_str(args, "path")?);
    let commit = required_str(args, "commit")?.trim();

    let deck = resolve_deck_or_err(client, deck_sel).await?;
    let ver = client.version(&deck.id, path, commit).await?;

    let mut out = format!("Version `{commit}` of `{}/{path}`:\n", deck.name);

    let diff = format_hunks(&ver.hunks);
    if !diff.is_empty() {
        out.push_str("\n--- diff ---\n");
        out.push_str(diff.trim_end());
        out.push('\n');
    }

    match ver.view {
        Some(view) => {
            out.push_str("\n--- view ---\n");
            out.push_str(view.trim_end());
            out.push('\n');
        }
        None => {
            out.push_str("\n(Card was deleted at this commit.)\n");
        }
    }

    Ok(out.trim_end().to_owned())
}

fn required_str<'a>(args: &'a Value, key: &str) -> std::result::Result<&'a str, ToolExecError> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ToolExecError::Message(format!("missing required string argument `{key}`")))
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn jsonrpc_error(id: Value, code: i64, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

async fn write_json_line<W: AsyncWrite + Unpin>(writer: &mut W, value: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

pub fn tool_definitions() -> Value {
    let ro_annotations = json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    });
    json!([
        {
            "name": "rumu_list_decks",
            "description": "List all rumu memory decks (id, name, kind, card count, description) and projects with their mounted workspaces.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": ro_annotations
        },
        {
            "name": "rumu_list_cards",
            "description": "List cards in a rumu deck (accepts deck name or id), optionally filtered by a path prefix.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "deck": {
                        "type": "string",
                        "description": "Deck display name (e.g. 'user', 'world') or deck id."
                    },
                    "prefix": {
                        "type": "string",
                        "description": "Optional directory prefix within the deck (e.g. 'ops' or 'dev/rust')."
                    }
                },
                "required": ["deck"],
                "additionalProperties": false
            },
            "annotations": ro_annotations
        },
        {
            "name": "rumu_read_card",
            "description": "Read a rumu card's full markdown view, revision (view_rev), metadata, and target view if it is a link card.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "deck": {
                        "type": "string",
                        "description": "Deck display name or deck id."
                    },
                    "path": {
                        "type": "string",
                        "description": "Card path within the deck (without .md suffix, e.g. 'about' or 'dev/conventions')."
                    }
                },
                "required": ["deck", "path"],
                "additionalProperties": false
            },
            "annotations": ro_annotations
        },
        {
            "name": "rumu_search_cards",
            "description": "Search rumu memory cards using BM25F full-text search over keywords, path, description, and body.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search query text."
                    },
                    "deck": {
                        "type": "string",
                        "description": "Optional deck name or id to scope the search."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 50,
                        "description": "Maximum number of results to return (default 10, max 50)."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            },
            "annotations": ro_annotations
        },
        {
            "name": "rumu_card_history",
            "description": "Show the git commit history of a rumu card (newest first).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "deck": {
                        "type": "string",
                        "description": "Deck display name or deck id."
                    },
                    "path": {
                        "type": "string",
                        "description": "Card path within the deck."
                    }
                },
                "required": ["deck", "path"],
                "additionalProperties": false
            },
            "annotations": ro_annotations
        },
        {
            "name": "rumu_card_version",
            "description": "Inspect a rumu card at a specific historical commit, including unified diff hunks against its previous version.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "deck": {
                        "type": "string",
                        "description": "Deck display name or deck id."
                    },
                    "path": {
                        "type": "string",
                        "description": "Card path within the deck."
                    },
                    "commit": {
                        "type": "string",
                        "description": "Full commit hash from rumu_card_history."
                    }
                },
                "required": ["deck", "path", "commit"],
                "additionalProperties": false
            },
            "annotations": ro_annotations
        }
    ])
}
