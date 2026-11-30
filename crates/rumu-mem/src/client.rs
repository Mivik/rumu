//! Stateless read-only WebSocket JSON-RPC 2.0 client for `rumu-server`'s `/ws`.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use thiserror::Error;
use tokio::net::TcpStream;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        http::header::{AUTHORIZATION, InvalidHeaderValue, ORIGIN},
    },
};

use crate::protocol::{
    LibraryCard, LibraryCardDetail, LibraryCommit, LibraryDeck, LibraryVersion, Project, Workspace,
};

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("connection timed out after {0:?}")]
    Timeout(Duration),

    #[error("websocket error: {0}")]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),

    #[error("invalid HTTP header: {0}")]
    Header(#[from] InvalidHeaderValue),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("rumu RPC error ({code}): {message}")]
    Rpc { code: i64, message: String },

    #[error("websocket closed before response")]
    Closed,
}

impl ClientError {
    /// Returns true if the server reported that a card, deck, or path was not found.
    pub fn is_not_found(&self) -> bool {
        match self {
            ClientError::Rpc { message, .. } => {
                let m = message.to_ascii_lowercase();
                m.contains("no card at")
                    || m.contains("not found")
                    || m.contains("unknown deck")
                    || m.contains("nothing at")
            }
            _ => false,
        }
    }

    /// Returns true when the underlying transport broke and reconnecting might succeed.
    pub fn is_transport(&self) -> bool {
        matches!(
            self,
            ClientError::Timeout(_) | ClientError::WebSocket(_) | ClientError::Closed
        )
    }
}

pub type Result<T> = std::result::Result<T, ClientError>;

pub struct RumuClient {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    timeout: Duration,
}

impl RumuClient {
    /// Connect to `rumu`'s `/ws` endpoint using Bearer auth and no `Origin` header.
    pub async fn connect(url: &str, token: &str, timeout: Duration) -> Result<Self> {
        let mut req = url.into_client_request()?;
        let headers = req.headers_mut();
        headers.remove(ORIGIN);
        headers.insert(AUTHORIZATION, format!("Bearer {}", token.trim()).parse()?);

        let (ws, _) = tokio::time::timeout(timeout, connect_async(req))
            .await
            .map_err(|_| ClientError::Timeout(timeout))??;

        Ok(Self {
            ws,
            next_id: 1,
            timeout,
        })
    }

    /// Send one JSON-RPC 2.0 request and wait for its matching response,
    /// skipping any interleaved server push notifications.
    pub async fn request<T: DeserializeOwned>(&mut self, method: &str, params: Value) -> Result<T> {
        let id = self.next_id;
        self.next_id += 1;

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });

        let timeout = self.timeout;
        tokio::time::timeout(timeout, async {
            self.ws.send(Message::text(payload.to_string())).await?;
            while let Some(frame) = self.ws.next().await {
                match frame? {
                    Message::Text(text) => {
                        let v: Value = match serde_json::from_str(text.as_str()) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        if v.get("id").and_then(Value::as_u64) != Some(id) {
                            continue;
                        }
                        if let Some(err) = v.get("error") {
                            let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32000);
                            let message = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown error")
                                .to_owned();
                            return Err(ClientError::Rpc { code, message });
                        }
                        let result = v.get("result").cloned().unwrap_or(Value::Null);
                        return Ok(serde_json::from_value(result)?);
                    }
                    Message::Ping(data) => {
                        let _ = self.ws.send(Message::Pong(data)).await;
                    }
                    Message::Close(_) => return Err(ClientError::Closed),
                    _ => {}
                }
            }
            Err(ClientError::Closed)
        })
        .await
        .map_err(|_| ClientError::Timeout(timeout))?
    }

    pub async fn ping(&mut self) -> Result<()> {
        let _: Value = self.request("ping", json!({})).await?;
        Ok(())
    }

    pub async fn decks(&mut self) -> Result<Vec<LibraryDeck>> {
        self.request("library.decks", json!({})).await
    }

    pub async fn projects(&mut self) -> Result<Vec<Project>> {
        self.request("project.list", json!({})).await
    }

    pub async fn workspaces(&mut self) -> Result<Vec<Workspace>> {
        self.request("workspace.list", json!({})).await
    }

    pub async fn cards(&mut self, deck_id: Option<&str>) -> Result<Vec<LibraryCard>> {
        let params = match deck_id {
            Some(id) => json!({ "deck": id }),
            None => json!({}),
        };
        self.request("library.cards", params).await
    }

    pub async fn card(&mut self, deck_id: &str, path: &str) -> Result<LibraryCardDetail> {
        self.request("library.card", json!({ "deck": deck_id, "path": path }))
            .await
    }

    pub async fn search(
        &mut self,
        query: &str,
        deck_id: Option<&str>,
    ) -> Result<Vec<LibraryCard>> {
        let params = match deck_id {
            Some(id) => json!({ "query": query, "deck": id }),
            None => json!({ "query": query }),
        };
        self.request("library.search", params).await
    }

    pub async fn history(&mut self, deck_id: &str, path: &str) -> Result<Vec<LibraryCommit>> {
        self.request("library.history", json!({ "deck": deck_id, "path": path }))
            .await
    }

    pub async fn version(
        &mut self,
        deck_id: &str,
        path: &str,
        commit: &str,
    ) -> Result<LibraryVersion> {
        self.request(
            "library.version",
            json!({ "deck": deck_id, "path": path, "commit": commit }),
        )
        .await
    }
}

/// Resolve a user-supplied deck identifier (either deck id or display name).
pub fn resolve_deck<'a>(decks: &'a [LibraryDeck], selector: &str) -> Option<&'a LibraryDeck> {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return None;
    }
    decks
        .iter()
        .find(|d| d.id == trimmed)
        .or_else(|| decks.iter().find(|d| d.name == trimmed))
        .or_else(|| decks.iter().find(|d| d.name.eq_ignore_ascii_case(trimmed)))
}
