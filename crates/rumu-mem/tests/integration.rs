use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{ErrorResponse, Request, Response},
        http,
    },
};

use rumu_mem::cli::{execute, parse_args};
use rumu_mem::client::RumuClient;
use rumu_mem::conn::ConnectionConfig;
use rumu_mem::mcp::McpServer;
use rumu_mem::protocol::{
    Hunk, LibraryCard, LibraryCardDetail, LibraryCommit, LibraryDeck, LibraryRef, LibraryVersion,
    Project, Workspace,
};

const TEST_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[test]
fn wire_types_match_rumu_server_crates() {
    let deck = rumu_cards::library::LibraryDeck {
        id: "d-1".into(),
        name: "user".into(),
        assistant: false,
        project: false,
        description: Some("User facts".into()),
        cards: 3,
    };
    let parsed_deck: LibraryDeck =
        serde_json::from_value(serde_json::to_value(&deck).unwrap()).unwrap();
    assert_eq!(parsed_deck.id, "d-1");
    assert_eq!(parsed_deck.name, "user");
    assert_eq!(parsed_deck.cards, 3);

    let card = rumu_cards::library::LibraryCard {
        deck: "d-1".into(),
        path: "ops/deploy".into(),
        description: Some("Deploy checklist".into()),
        keywords: vec!["deploy".into()],
        pinned: true,
        link: Some(rumu_cards::library::LibraryRef {
            deck: "d-2".into(),
            path: "shared/deploy".into(),
        }),
        dangling: false,
        snippet: Some("Run tests first".into()),
    };
    let detail = rumu_cards::library::LibraryCardDetail {
        card: card.clone(),
        view: "---\npinned: true\n---\nBody\n".into(),
        view_rev: "rev12345".into(),
        linked: true,
        target_view: Some("Target body\n".into()),
    };
    let parsed_detail: LibraryCardDetail =
        serde_json::from_value(serde_json::to_value(&detail).unwrap()).unwrap();
    assert_eq!(parsed_detail.view_rev, "rev12345");
    assert!(parsed_detail.linked);
    assert_eq!(parsed_detail.target_view.as_deref(), Some("Target body\n"));

    let commit = rumu_cards::library::LibraryCommit {
        commit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        short: "aaaaaaa".into(),
        author: "user".into(),
        at: 1_700_000_000,
        subject: "Update deploy".into(),
        session: Some("sess-1".into()),
        path: Some("ops/deploy".into()),
    };
    let parsed_commit: LibraryCommit =
        serde_json::from_value(serde_json::to_value(&commit).unwrap()).unwrap();
    assert_eq!(parsed_commit.short, "aaaaaaa");

    let ver = rumu_cards::library::LibraryVersion {
        view: Some("new\n".into()),
        previous: Some("old\n".into()),
        hunks: vec![rumu_cards::diff::Hunk {
            old_start: 1,
            old_lines: 1,
            new_start: 1,
            new_lines: 1,
            lines: vec!["-old".into(), "+new".into()],
        }],
    };
    let parsed_ver: LibraryVersion =
        serde_json::from_value(serde_json::to_value(&ver).unwrap()).unwrap();
    assert_eq!(parsed_ver.hunks.len(), 1);

    let ws = rumu_core::Workspace::new("app".into(), None, "/work/app".into(), true);
    let parsed_ws: Workspace = serde_json::from_value(serde_json::to_value(&ws).unwrap()).unwrap();
    assert_eq!(parsed_ws.name, "app");
    assert!(parsed_ws.read_only);
    assert!(parsed_ws.is_local());

    let proj = rumu_plugins::Project {
        id: "p-1".into(),
        name: "my-app".into(),
        description: Some("App deck".into()),
        workspaces: vec!["app".into()],
        icon: None,
        private: true,
        mcp: Default::default(),
        skills: vec![],
    };
    let parsed_proj: Project =
        serde_json::from_value(serde_json::to_value(&proj).unwrap()).unwrap();
    assert_eq!(parsed_proj.id, "p-1");
    assert!(parsed_proj.private);
    assert_eq!(parsed_proj.workspaces, vec!["app"]);
}

struct MockState {
    decks: Vec<LibraryDeck>,
    projects: Vec<Project>,
    workspaces: Vec<Workspace>,
    cards: BTreeMap<(String, String), LibraryCardDetail>,
    history: BTreeMap<(String, String), Vec<LibraryCommit>>,
    versions: BTreeMap<(String, String, String), LibraryVersion>,
    auth_checks: usize,
}

impl MockState {
    fn seed() -> Self {
        let mut s = Self {
            decks: vec![
                LibraryDeck {
                    id: "deck-user".into(),
                    name: "user".into(),
                    assistant: false,
                    project: false,
                    description: Some("User preferences".into()),
                    cards: 2,
                },
                LibraryDeck {
                    id: "deck-world".into(),
                    name: "world".into(),
                    assistant: false,
                    project: false,
                    description: Some("General knowledge".into()),
                    cards: 1,
                },
                LibraryDeck {
                    id: "deck-proj".into(),
                    name: "my-app".into(),
                    assistant: false,
                    project: true,
                    description: Some("Project deck".into()),
                    cards: 1,
                },
            ],
            projects: vec![Project {
                id: "deck-proj".into(),
                name: "my-app".into(),
                description: Some("Project deck".into()),
                workspaces: vec!["app".into()],
                private: true,
            }],
            workspaces: vec![Workspace {
                name: "app".into(),
                ssh: None,
                root: "/work/app".into(),
                read_only: false,
            }],
            cards: BTreeMap::new(),
            history: BTreeMap::new(),
            versions: BTreeMap::new(),
            auth_checks: 0,
        };

        s.put_card(
            "deck-user",
            "about",
            "User profile",
            vec!["profile".into()],
            true,
            "---\npinned: true\ndescription: User profile\n---\nPrefers Rust.\n",
            "rev-u1",
            None,
            None,
        );
        s.put_card(
            "deck-user",
            "ops/deploy",
            "Production deploy checklist",
            vec!["deploy".into(), "production".into()],
            false,
            "---\ndescription: Production deploy checklist\nkeywords: [deploy, production]\n---\nRun cargo test before deploy.\n",
            "rev-u2",
            None,
            None,
        );
        s.put_card(
            "deck-world",
            "tools/git",
            "Git notes",
            vec!["git".into()],
            false,
            "---\ndescription: Git notes\n---\nUse git worktrees.\n",
            "rev-w1",
            None,
            None,
        );
        s.put_card(
            "deck-proj",
            "secret/deploy",
            "Private project deploy notes",
            vec!["deploy".into()],
            false,
            "---\ndescription: Private project deploy notes\n---\nInternal deploy details.\n",
            "rev-p1",
            Some(LibraryRef {
                deck: "deck-user".into(),
                path: "ops/deploy".into(),
            }),
            Some("---\ndescription: Production deploy checklist\n---\nRun cargo test before deploy.\n".into()),
        );

        s.history.insert(
            ("deck-user".into(), "ops/deploy".into()),
            vec![LibraryCommit {
                commit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                short: "aaaaaaa".into(),
                author: "user".into(),
                at: 1_700_000_000,
                subject: "Update deploy".into(),
                session: None,
                path: Some("ops/deploy".into()),
            }],
        );
        s.versions.insert(
            (
                "deck-user".into(),
                "ops/deploy".into(),
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            ),
            LibraryVersion {
                view: Some("Run cargo test before deploy.\n".into()),
                previous: Some("Deploy manually.\n".into()),
                hunks: vec![Hunk {
                    old_start: 1,
                    old_lines: 1,
                    new_start: 1,
                    new_lines: 1,
                    lines: vec![
                        "-Deploy manually.".into(),
                        "+Run cargo test before deploy.".into(),
                    ],
                }],
            },
        );
        s
    }

    #[allow(clippy::too_many_arguments)]
    fn put_card(
        &mut self,
        deck: &str,
        path: &str,
        description: &str,
        keywords: Vec<String>,
        pinned: bool,
        view: &str,
        view_rev: &str,
        link: Option<LibraryRef>,
        target_view: Option<String>,
    ) {
        self.cards.insert(
            (deck.to_owned(), path.to_owned()),
            LibraryCardDetail {
                card: LibraryCard {
                    deck: deck.to_owned(),
                    path: path.to_owned(),
                    description: Some(description.to_owned()),
                    keywords,
                    pinned,
                    link,
                    dangling: false,
                    snippet: None,
                },
                view: view.to_owned(),
                view_rev: view_rev.to_owned(),
                linked: false,
                target_view,
            },
        );
    }
}

async fn start_mock_server(state: Arc<Mutex<MockState>>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("ws://{addr}/ws");

    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                let auth_state = Arc::clone(&state);
                #[allow(clippy::result_large_err)]
                let callback =
                    move |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
                        if req.headers().contains_key("origin") {
                            return Err(http::Response::builder()
                                .status(403)
                                .body(Some("origin forbidden".into()))
                                .unwrap());
                        }
                        let expected = format!("Bearer {TEST_TOKEN}");
                        let ok = req
                            .headers()
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            == Some(expected.as_str());
                        if !ok {
                            return Err(http::Response::builder()
                                .status(401)
                                .body(Some("unauthorized".into()))
                                .unwrap());
                        }
                        auth_state.lock().unwrap().auth_checks += 1;
                        Ok(resp)
                    };

                let Ok(mut ws) = accept_hdr_async(stream, callback).await else {
                    return;
                };

                while let Some(Ok(msg)) = ws.next().await {
                    let Message::Text(text) = msg else {
                        if matches!(msg, Message::Close(_)) {
                            break;
                        }
                        continue;
                    };
                    let req: Value = serde_json::from_str(text.as_str()).unwrap();
                    let id = req["id"].clone();
                    let method = req["method"].as_str().unwrap_or_default();
                    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

                    // Inject an interleaved server push to verify the client skips pushes.
                    let push = json!({
                        "jsonrpc": "2.0",
                        "method": "decks.updated",
                        "params": {}
                    });
                    let _ = ws.send(Message::text(push.to_string())).await;

                    let reply = dispatch_mock(&state.lock().unwrap(), method, &params);
                    let frame = match reply {
                        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                        Err((code, message)) => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": code, "message": message }
                        }),
                    };
                    if ws.send(Message::text(frame.to_string())).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    (url, handle)
}

fn dispatch_mock(state: &MockState, method: &str, p: &Value) -> Result<Value, (i64, String)> {
    match method {
        "ping" => Ok(json!({})),
        "library.decks" => Ok(json!(state.decks)),
        "project.list" => Ok(json!(state.projects)),
        "workspace.list" => Ok(json!(state.workspaces)),
        "library.cards" => {
            let deck = p.get("deck").and_then(Value::as_str);
            let rows: Vec<LibraryCard> = state
                .cards
                .values()
                .filter(|d| deck.is_none_or(|id| d.card.deck == id))
                .map(|d| d.card.clone())
                .collect();
            Ok(json!(rows))
        }
        "library.card" => {
            let deck = p["deck"].as_str().unwrap_or_default();
            let path = p["path"].as_str().unwrap_or_default();
            state
                .cards
                .get(&(deck.to_owned(), path.to_owned()))
                .cloned()
                .map(|d| json!(d))
                .ok_or_else(|| (-32000, format!("no card at `{deck}/{path}`")))
        }
        "library.search" => {
            let query = p["query"].as_str().unwrap_or_default().to_ascii_lowercase();
            let deck = p.get("deck").and_then(Value::as_str);
            let terms: Vec<&str> = query.split_whitespace().collect();
            let mut hits: Vec<LibraryCard> = state
                .cards
                .values()
                .filter(|d| deck.is_none_or(|id| d.card.deck == id))
                .filter(|d| {
                    let hay = format!(
                        "{} {} {} {}",
                        d.card.path,
                        d.card.description.as_deref().unwrap_or(""),
                        d.card.keywords.join(" "),
                        d.view
                    )
                    .to_ascii_lowercase();
                    terms.iter().any(|t| hay.contains(t))
                })
                .map(|d| {
                    let mut c = d.card.clone();
                    c.snippet = Some(d.effective_body().lines().next().unwrap_or("").to_owned());
                    c
                })
                .collect();
            hits.sort_by(|a, b| a.deck.cmp(&b.deck).then_with(|| a.path.cmp(&b.path)));
            Ok(json!(hits))
        }
        "library.history" => {
            let deck = p["deck"].as_str().unwrap_or_default();
            let path = p["path"].as_str().unwrap_or_default();
            Ok(json!(
                state
                    .history
                    .get(&(deck.to_owned(), path.to_owned()))
                    .cloned()
                    .unwrap_or_default()
            ))
        }
        "library.version" => {
            let deck = p["deck"].as_str().unwrap_or_default();
            let path = p["path"].as_str().unwrap_or_default();
            let commit = p["commit"].as_str().unwrap_or_default();
            state
                .versions
                .get(&(deck.to_owned(), path.to_owned(), commit.to_owned()))
                .cloned()
                .map(|v| json!(v))
                .ok_or_else(|| {
                    (
                        -32000,
                        format!("commit `{commit}` does not change `{path}`"),
                    )
                })
        }
        other => Err((-32601, format!("unknown method `{other}`"))),
    }
}

fn test_config(ws_url: String) -> ConnectionConfig {
    ConnectionConfig {
        ws_url,
        rumu_home: PathBuf::from("/tmp/rumu-mem-test"),
        token: Some(TEST_TOKEN.to_owned()),
        token_source: Some("test".to_owned()),
        timeout: Duration::from_secs(2),
    }
}

#[tokio::test]
async fn auth_header_and_no_origin_enforced() {
    let state = Arc::new(Mutex::new(MockState::seed()));
    let (url, server) = start_mock_server(Arc::clone(&state)).await;

    let bad = RumuClient::connect(&url, "wrong-token", Duration::from_secs(2)).await;
    assert!(bad.is_err(), "wrong token must be rejected");

    let mut good = RumuClient::connect(&url, TEST_TOKEN, Duration::from_secs(2))
        .await
        .expect("valid token should connect");
    good.ping().await.expect("ping should succeed");
    assert_eq!(state.lock().unwrap().auth_checks, 1);

    server.abort();
}

#[tokio::test]
async fn cli_read_only_commands_and_batch_read_and_recall() {
    let state = Arc::new(Mutex::new(MockState::seed()));
    let (url, server) = start_mock_server(Arc::clone(&state)).await;
    let cfg = test_config(url);

    // ping --json
    let out = execute(&parse_args(["--json", "ping"]).unwrap(), &cfg)
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["ok"], true);

    // decks, projects, workspaces
    let decks_out = execute(&parse_args(["--json", "decks"]).unwrap(), &cfg)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&decks_out)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        3
    );

    let proj_out = execute(&parse_args(["--json", "projects"]).unwrap(), &cfg)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&proj_out).unwrap()[0]["name"],
        "my-app"
    );

    let ws_out = execute(&parse_args(["--json", "workspaces"]).unwrap(), &cfg)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&ws_out).unwrap()[0]["root"],
        "/work/app"
    );

    // cards with --deck + --pinned and --prefix
    let pinned_out = execute(
        &parse_args(["--json", "cards", "--deck", "user", "--pinned"]).unwrap(),
        &cfg,
    )
    .await
    .unwrap();
    let pinned: Value = serde_json::from_str(&pinned_out).unwrap();
    assert_eq!(pinned.as_array().unwrap().len(), 1);
    assert_eq!(pinned[0]["path"], "about");

    let pref_out = execute(
        &parse_args(["--json", "cards", "--deck", "user", "--prefix", "ops"]).unwrap(),
        &cfg,
    )
    .await
    .unwrap();
    let pref: Value = serde_json::from_str(&pref_out).unwrap();
    assert_eq!(pref.as_array().unwrap().len(), 1);
    assert_eq!(pref[0]["path"], "ops/deploy");

    // single read
    let read_out = execute(
        &parse_args(["--json", "read", "user", "ops/deploy"]).unwrap(),
        &cfg,
    )
    .await
    .unwrap();
    let card: Value = serde_json::from_str(&read_out).unwrap();
    assert_eq!(card["deck_name"], "user");
    assert_eq!(card["effective_rev"], "rev-u2");
    assert_eq!(card["body"], "Run cargo test before deploy.");

    // multi-card batch read (including missing card — does not abort batch!)
    let batch_out = execute(
        &parse_args([
            "--json",
            "read",
            "user:about",
            "user:does/not/exist",
            "my-app:secret/deploy",
        ])
        .unwrap(),
        &cfg,
    )
    .await
    .unwrap();
    let batch: Value = serde_json::from_str(&batch_out).unwrap();
    let arr = batch.as_array().unwrap();
    assert_eq!(arr.len(), 3);
    assert_eq!(arr[0]["ok"], true);
    assert_eq!(arr[1]["ok"], false);
    assert_eq!(arr[1]["not_found"], true);
    assert_eq!(arr[2]["ok"], true);
    assert!(
        arr[2]["card"]["effective_rev"]
            .as_str()
            .unwrap()
            .starts_with("rev-p1->")
    );

    // search
    let search_out = execute(
        &parse_args(["--json", "search", "deploy", "--deck", "user"]).unwrap(),
        &cfg,
    )
    .await
    .unwrap();
    let search: Value = serde_json::from_str(&search_out).unwrap();
    assert_eq!(search.as_array().unwrap().len(), 1);

    // recall scoped strictly to user + world (must NOT leak private deck `my-app`!)
    let recall_out = execute(
        &parse_args([
            "--json", "recall", "deploy", "--deck", "user", "--deck", "world",
        ])
        .unwrap(),
        &cfg,
    )
    .await
    .unwrap();
    let recalled: Value = serde_json::from_str(&recall_out).unwrap();
    let rec_arr = recalled.as_array().unwrap();
    assert_eq!(rec_arr.len(), 1);
    assert_eq!(rec_arr[0]["deck_name"], "user");
    assert_eq!(rec_arr[0]["path"], "ops/deploy");

    // history & version
    let hist_out = execute(
        &parse_args(["--json", "history", "user", "ops/deploy"]).unwrap(),
        &cfg,
    )
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&hist_out).unwrap()[0]["short"],
        "aaaaaaa"
    );

    let ver_out = execute(
        &parse_args([
            "--json",
            "version",
            "user",
            "ops/deploy",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ])
        .unwrap(),
        &cfg,
    )
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&ver_out).unwrap()["hunks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    server.abort();
}

#[tokio::test]
async fn mcp_server_all_read_only_tools() {
    let state = Arc::new(Mutex::new(MockState::seed()));
    let (url, ws_server) = start_mock_server(Arc::clone(&state)).await;
    let cfg = test_config(url);

    let (client_in, server_in) = tokio::io::duplex(64 * 1024);
    let (server_out, client_out) = tokio::io::duplex(64 * 1024);

    let mut mcp = McpServer::new(cfg);
    let mcp_task = tokio::spawn(async move {
        mcp.run(BufReader::new(server_in), server_out)
            .await
            .unwrap();
    });

    let mut writer = client_in;
    let mut reader = BufReader::new(client_out);

    async fn rpc(
        writer: &mut tokio::io::DuplexStream,
        reader: &mut BufReader<tokio::io::DuplexStream>,
        req: Value,
    ) -> Value {
        let mut s = req.to_string();
        s.push('\n');
        writer.write_all(s.as_bytes()).await.unwrap();
        writer.flush().await.unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        serde_json::from_str(&line).unwrap()
    }

    let init = rpc(
        &mut writer,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "test", "version": "0.1" } }
        }),
    )
    .await;
    assert_eq!(init["result"]["serverInfo"]["name"], "rumu-mem");

    let list = rpc(
        &mut writer,
        &mut reader,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 6);
    for t in tools {
        assert_eq!(t["annotations"]["readOnlyHint"], true);
    }

    let read = rpc(
        &mut writer,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "rumu_read_card", "arguments": { "deck": "user", "path": "ops/deploy" } }
        }),
    )
    .await;
    assert_eq!(read["result"]["isError"], false);
    assert!(
        read["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Run cargo test before deploy.")
    );

    drop(writer);
    mcp_task.await.unwrap();
    ws_server.abort();
}
