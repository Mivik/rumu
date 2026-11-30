//! Stateless CLI argument definitions (`clap`) and command executor for `rumu-mem`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Args, Parser, Subcommand};
use serde::Serialize;
use serde_json::json;

use crate::client::{RumuClient, resolve_deck};
use crate::conn::{ConnectionConfig, ConnectionOverrides};
use crate::mcp::McpServer;
use crate::protocol::{
    LibraryCard, LibraryCardDetail, LibraryDeck, format_hunks, normalize_card_path,
};
use crate::recall::{RecallDoc, rank_candidates, recall_query_terms};

const MAX_RECALL_CANDIDATES: usize = 25;

/// Thin, stateless, read-only CLI and MCP client for rumu memory over WebSocket.
#[derive(Debug, Clone, Parser)]
#[command(name = "rumu-mem", version, about)]
pub struct Cli {
    /// WebSocket URL (also falls back to RUMU_HOST/RUMU_PORT, default: ws://127.0.0.1:7878/ws)
    #[arg(long, global = true, env = "RUMU_WS", value_name = "URL")]
    pub ws: Option<String>,

    /// rumu home directory for reading token (default: ~/.rumu)
    #[arg(long, global = true, env = "RUMU_HOME", value_name = "DIR")]
    pub home: Option<PathBuf>,

    /// Explicit bearer token (overrides <RUMU_HOME>/token)
    #[arg(
        long,
        global = true,
        env = "RUMU_TOKEN",
        hide_env_values = true,
        value_name = "TOKEN"
    )]
    pub token: Option<String>,

    /// Connect/request timeout in milliseconds (default: 2500)
    #[arg(
        long = "timeout-ms",
        global = true,
        env = "RUMU_MEM_TIMEOUT_MS",
        value_name = "MS"
    )]
    pub timeout_ms: Option<u64>,

    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: CliCommand,
}

impl Cli {
    pub fn connection_overrides(&self) -> ConnectionOverrides {
        ConnectionOverrides {
            ws: self.ws.clone(),
            home: self.home.clone(),
            token: self.token.clone(),
            timeout_ms: self.timeout_ms,
        }
    }

    pub fn into_parsed(self) -> Result<ParsedCli> {
        let overrides = self.connection_overrides();
        let json = self.json;
        let command = match self.command {
            CliCommand::Ping => Command::Ping,
            CliCommand::Decks => Command::Decks,
            CliCommand::Projects => Command::Projects,
            CliCommand::Workspaces => Command::Workspaces,
            CliCommand::Cards(a) => Command::Cards {
                deck: a.deck.or(a.deck_pos),
                prefix: a.prefix,
                pinned_only: a.pinned,
            },
            CliCommand::Read(a) => parse_read_targets(&a.targets, a.batch)?,
            CliCommand::Search(a) => {
                if a.query.trim().is_empty() {
                    bail!("`query` must not be empty");
                }
                Command::Search {
                    query: a.query,
                    deck: a.deck,
                    limit: a.limit.clamp(1, 50),
                }
            }
            CliCommand::Recall(a) => {
                if a.query.trim().is_empty() {
                    bail!("`query` must not be empty");
                }
                if a.deck.is_empty() && !a.all_decks {
                    bail!("`recall` requires at least one `--deck <name|id>` (or `--all-decks`)");
                }
                Command::Recall {
                    query: a.query,
                    decks: a.deck,
                    all_decks: a.all_decks,
                    limit: a.limit.clamp(1, 50),
                }
            }
            CliCommand::History(a) => Command::History {
                deck: a.deck,
                path: a.path,
            },
            CliCommand::Version(a) => Command::CardVersion {
                deck: a.deck,
                path: a.path,
                commit: a.commit,
            },
            CliCommand::Mcp => Command::Mcp,
        };
        Ok(ParsedCli {
            overrides,
            json,
            command,
        })
    }
}

#[derive(Debug, Clone, Subcommand)]
pub enum CliCommand {
    /// Check token discovery and ping the rumu server
    #[command(alias = "status")]
    Ping,

    /// List all decks (library.decks)
    Decks,

    /// List project decks and their workspace names (project.list)
    Projects,

    /// List registered workspaces (workspace.list)
    Workspaces,

    /// List cards (library.cards)
    Cards(CardsArgs),

    /// Read one card (`<deck> <path>`) or multiple cards (`<deck:path>...`) over one WS connection
    Read(ReadArgs),

    /// Explicit full-text search (library.search, no recall floor)
    Search(SearchArgs),

    /// Stateless BM25F recall with rumu's relevance floor
    Recall(RecallArgs),

    /// List git commits touching a card (library.history)
    History(HistoryArgs),

    /// Show a card snapshot and unified diff at a commit (library.version)
    Version(VersionArgs),

    /// Run read-only stdio MCP server exposing rumu_* tools
    Mcp,
}

#[derive(Debug, Clone, Args)]
pub struct CardsArgs {
    /// Scope to one deck (display name or id)
    #[arg(long, value_name = "NAME|ID")]
    pub deck: Option<String>,

    /// Optional positional deck name or id
    #[arg(value_name = "DECK", conflicts_with = "deck")]
    pub deck_pos: Option<String>,

    /// Filter cards by directory path prefix
    #[arg(long, value_name = "DIR")]
    pub prefix: Option<String>,

    /// Only include pinned cards
    #[arg(long)]
    pub pinned: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ReadArgs {
    /// Force batch array output even for a single `<deck:path>` target
    #[arg(long)]
    pub batch: bool,

    /// Either `<deck> <path>` or one or more `<deck:path>` specs
    #[arg(required = true, value_name = "TARGET")]
    pub targets: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct SearchArgs {
    /// Search query text
    pub query: String,

    /// Optional deck name or id to scope the search
    #[arg(long, value_name = "NAME|ID")]
    pub deck: Option<String>,

    /// Maximum number of results (1..=50)
    #[arg(long, default_value_t = 50, value_name = "N")]
    pub limit: usize,
}

#[derive(Debug, Clone, Args)]
pub struct RecallArgs {
    /// Prompt or query text to recall relevant cards for
    pub query: String,

    /// Deck name or id to include in recall scope (repeatable)
    #[arg(long, value_name = "NAME|ID")]
    pub deck: Vec<String>,

    /// Recall across every deck instead of listing --deck
    #[arg(long = "all-decks")]
    pub all_decks: bool,

    /// Maximum number of recalled cards (1..=50)
    #[arg(long, default_value_t = 5, value_name = "N")]
    pub limit: usize,
}

#[derive(Debug, Clone, Args)]
pub struct HistoryArgs {
    /// Deck display name or id
    pub deck: String,

    /// Card path within the deck (without .md)
    pub path: String,
}

#[derive(Debug, Clone, Args)]
pub struct VersionArgs {
    /// Deck display name or id
    pub deck: String,

    /// Card path within the deck (without .md)
    pub path: String,

    /// Commit hash from `history`
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCli {
    pub overrides: ConnectionOverrides,
    pub json: bool,
    pub command: Command,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Ping,
    Decks,
    Projects,
    Workspaces,
    Cards {
        deck: Option<String>,
        prefix: Option<String>,
        pinned_only: bool,
    },
    Read {
        targets: Vec<(String, String)>,
        batch: bool,
    },
    Search {
        query: String,
        deck: Option<String>,
        limit: usize,
    },
    Recall {
        query: String,
        decks: Vec<String>,
        all_decks: bool,
        limit: usize,
    },
    History {
        deck: String,
        path: String,
    },
    CardVersion {
        deck: String,
        path: String,
        commit: String,
    },
    Mcp,
}

#[derive(Debug, Serialize)]
pub struct ReadCardOutput {
    pub deck: String,
    pub deck_name: String,
    pub path: String,
    pub effective_rev: String,
    pub body: String,
    #[serde(flatten)]
    pub detail: LibraryCardDetail,
}

#[derive(Debug, Serialize)]
pub struct BatchReadEntry {
    pub deck: String,
    pub path: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<ReadCardOutput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_found: bool,
}

#[derive(Debug, Serialize)]
pub struct RecallMatch {
    pub deck: String,
    pub deck_name: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    pub pinned: bool,
    pub view_rev: String,
    pub effective_rev: String,
    pub view: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_view: Option<String>,
    pub score: f64,
}

/// Parse command-line arguments (excluding argv[0]) via `clap`.
pub fn parse_args<I, S>(iter: I) -> Result<ParsedCli>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let argv = std::iter::once("rumu-mem".to_owned()).chain(iter.into_iter().map(Into::into));
    let cli = Cli::try_parse_from(argv)?;
    cli.into_parsed()
}

fn parse_read_targets(pos: &[String], mut batch: bool) -> Result<Command> {
    if pos.is_empty() {
        bail!("usage: rumu-mem read <deck> <path> | rumu-mem read <deck:path>...");
    }
    if !batch && pos.len() == 2 && !pos[0].contains(':') && !pos[1].contains(':') {
        return Ok(Command::Read {
            targets: vec![(pos[0].clone(), pos[1].clone())],
            batch: false,
        });
    }
    let mut targets = Vec::with_capacity(pos.len());
    for spec in pos {
        let Some((deck, path)) = spec.split_once(':') else {
            bail!(
                "invalid card target `{spec}` (expected `<deck>:<path>` or `read <deck> <path>`)"
            );
        };
        if deck.trim().is_empty() || path.trim().is_empty() {
            bail!("invalid card target `{spec}` (empty deck or path)");
        }
        targets.push((deck.to_owned(), path.to_owned()));
    }
    if targets.len() > 1 {
        batch = true;
    }
    Ok(Command::Read { targets, batch })
}

/// Execute a parsed CLI command, returning stdout text (empty for `mcp`).
pub async fn execute(parsed: &ParsedCli, config: &ConnectionConfig) -> Result<String> {
    match &parsed.command {
        Command::Mcp => {
            let stdin = tokio::io::BufReader::new(tokio::io::stdin());
            let stdout = tokio::io::stdout();
            let mut server = McpServer::new(config.clone());
            server.run(stdin, stdout).await?;
            Ok(String::new())
        }
        Command::Ping => run_ping(config, parsed.json).await,
        Command::Decks => run_decks(config, parsed.json).await,
        Command::Projects => run_projects(config, parsed.json).await,
        Command::Workspaces => run_workspaces(config, parsed.json).await,
        Command::Cards {
            deck,
            prefix,
            pinned_only,
        } => {
            run_cards(
                config,
                deck.as_deref(),
                prefix.as_deref(),
                *pinned_only,
                parsed.json,
            )
            .await
        }
        Command::Read { targets, batch } => run_read(config, targets, *batch, parsed.json).await,
        Command::Search { query, deck, limit } => {
            run_search(config, query, deck.as_deref(), *limit, parsed.json).await
        }
        Command::Recall {
            query,
            decks,
            all_decks,
            limit,
        } => run_recall(config, query, decks, *all_decks, *limit, parsed.json).await,
        Command::History { deck, path } => run_history(config, deck, path, parsed.json).await,
        Command::CardVersion { deck, path, commit } => {
            run_version(config, deck, path, commit, parsed.json).await
        }
    }
}

async fn connect(config: &ConnectionConfig) -> Result<RumuClient> {
    let token = config.require_token()?;
    Ok(RumuClient::connect(&config.ws_url, token, config.timeout).await?)
}

async fn run_ping(config: &ConnectionConfig, as_json: bool) -> Result<String> {
    let mut client = connect(config).await?;
    client.ping().await?;
    if as_json {
        return Ok(format!(
            "{}\n",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "ws_url": config.ws_url,
                "rumu_home": config.rumu_home,
                "token_source": config.token_source,
            }))?
        ));
    }
    Ok(format!(
        "ok ({}; token from {})\n",
        config.ws_url,
        config.token_source.as_deref().unwrap_or("unknown")
    ))
}

async fn run_decks(config: &ConnectionConfig, as_json: bool) -> Result<String> {
    let mut client = connect(config).await?;
    let decks = client.decks().await?;
    if as_json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&decks)?));
    }
    let mut out = String::new();
    for d in &decks {
        out.push_str(&format!(
            "{}\t[{}]\t{} cards\t{}",
            d.name,
            d.kind(),
            d.cards,
            d.id
        ));
        if let Some(desc) = d
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str(&format!("\t— {desc}"));
        }
        out.push('\n');
    }
    Ok(out)
}

async fn run_projects(config: &ConnectionConfig, as_json: bool) -> Result<String> {
    let mut client = connect(config).await?;
    let projects = client.projects().await?;
    if as_json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&projects)?));
    }
    let mut out = String::new();
    for p in &projects {
        let priv_tag = if p.private { " [private]" } else { "" };
        out.push_str(&format!(
            "{}{priv_tag}\t{}\tworkspaces=[{}]\n",
            p.name,
            p.id,
            p.workspaces.join(", ")
        ));
    }
    Ok(out)
}

async fn run_workspaces(config: &ConnectionConfig, as_json: bool) -> Result<String> {
    let mut client = connect(config).await?;
    let workspaces = client.workspaces().await?;
    if as_json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&workspaces)?));
    }
    let mut out = String::new();
    for w in &workspaces {
        let loc = match &w.ssh {
            Some(host) => format!("ssh:{host}"),
            None => "local".to_owned(),
        };
        let ro = if w.read_only { "\t[ro]" } else { "" };
        out.push_str(&format!("{}\t{loc}\t{}{ro}\n", w.name, w.root));
    }
    Ok(out)
}

async fn run_cards(
    config: &ConnectionConfig,
    deck_sel: Option<&str>,
    prefix: Option<&str>,
    pinned_only: bool,
    as_json: bool,
) -> Result<String> {
    let mut client = connect(config).await?;
    let decks = client.decks().await?;
    let deck_names: BTreeMap<&str, &str> = decks
        .iter()
        .map(|d| (d.id.as_str(), d.name.as_str()))
        .collect();

    let deck_id = match deck_sel {
        Some(sel) => {
            let d =
                resolve_deck(&decks, sel).ok_or_else(|| anyhow::anyhow!("unknown deck `{sel}`"))?;
            Some(d.id.as_str())
        }
        None => None,
    };

    let mut cards = client.cards(deck_id).await?;
    if let Some(pref) = prefix
        .map(|p| p.trim().trim_matches('/'))
        .filter(|p| !p.is_empty())
    {
        let dir_prefix = format!("{pref}/");
        cards.retain(|c| c.path == pref || c.path.starts_with(&dir_prefix));
    }
    if pinned_only {
        cards.retain(|c| c.pinned);
    }

    if as_json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&cards)?));
    }

    let mut out = String::new();
    for c in &cards {
        let dname = deck_names.get(c.deck.as_str()).copied().unwrap_or(&c.deck);
        let pin = if c.pinned { " [pinned]" } else { "" };
        out.push_str(&format!("{dname}/{}{pin}", c.path));
        if let Some(desc) = c
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str(&format!(" — {desc}"));
        }
        out.push('\n');
    }
    Ok(out)
}

async fn run_read(
    config: &ConnectionConfig,
    targets: &[(String, String)],
    batch: bool,
    as_json: bool,
) -> Result<String> {
    let mut client = connect(config).await?;
    let decks = client.decks().await?;

    if !batch && targets.len() == 1 {
        let (deck_sel, raw_path) = &targets[0];
        let deck = resolve_deck(&decks, deck_sel)
            .ok_or_else(|| anyhow::anyhow!("unknown deck `{deck_sel}`"))?;
        let path = normalize_card_path(raw_path);
        let detail = client.card(&deck.id, path).await?;
        let entry = make_read_output(deck, detail);
        if as_json {
            return Ok(format!("{}\n", serde_json::to_string_pretty(&entry)?));
        }
        return Ok(format_read_text(&entry));
    }

    let mut results = Vec::with_capacity(targets.len());
    for (deck_sel, raw_path) in targets {
        let path = normalize_card_path(raw_path).to_owned();
        let Some(deck) = resolve_deck(&decks, deck_sel) else {
            results.push(BatchReadEntry {
                deck: deck_sel.clone(),
                path,
                ok: false,
                card: None,
                error: Some(format!("unknown deck `{deck_sel}`")),
                not_found: true,
            });
            continue;
        };
        match client.card(&deck.id, &path).await {
            Ok(detail) => {
                let entry = make_read_output(deck, detail);
                results.push(BatchReadEntry {
                    deck: deck.id.clone(),
                    path: entry.path.clone(),
                    ok: true,
                    card: Some(entry),
                    error: None,
                    not_found: false,
                });
            }
            Err(err) => {
                let not_found = err.is_not_found();
                results.push(BatchReadEntry {
                    deck: deck.id.clone(),
                    path,
                    ok: false,
                    card: None,
                    error: Some(err.to_string()),
                    not_found,
                });
            }
        }
    }

    if as_json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&results)?));
    }
    let mut out = String::new();
    for item in &results {
        match &item.card {
            Some(c) => {
                out.push_str(&format_read_text(c));
                out.push('\n');
            }
            None => {
                out.push_str(&format!(
                    "# {}/{} [ERROR]: {}\n\n",
                    item.deck,
                    item.path,
                    item.error.as_deref().unwrap_or("unknown error")
                ));
            }
        }
    }
    Ok(out)
}

fn make_read_output(deck: &LibraryDeck, detail: LibraryCardDetail) -> ReadCardOutput {
    let effective_rev = detail.effective_rev();
    let body = detail.effective_body().to_owned();
    let path = detail.card.path.clone();
    ReadCardOutput {
        deck: deck.id.clone(),
        deck_name: deck.name.clone(),
        path,
        effective_rev,
        body,
        detail,
    }
}

fn format_read_text(entry: &ReadCardOutput) -> String {
    let mut out = format!(
        "# {}/{} (rev: {})\n{}\n",
        entry.deck_name,
        entry.path,
        entry.effective_rev,
        entry.detail.view.trim_end()
    );
    if let Some(target) = &entry.detail.target_view {
        out.push_str(&format!("\n--- target_view ---\n{}\n", target.trim_end()));
    }
    out
}

async fn run_search(
    config: &ConnectionConfig,
    query: &str,
    deck_sel: Option<&str>,
    limit: usize,
    as_json: bool,
) -> Result<String> {
    let mut client = connect(config).await?;
    let decks = client.decks().await?;
    let deck_names: BTreeMap<&str, &str> = decks
        .iter()
        .map(|d| (d.id.as_str(), d.name.as_str()))
        .collect();

    let deck_id = match deck_sel {
        Some(sel) => {
            let d =
                resolve_deck(&decks, sel).ok_or_else(|| anyhow::anyhow!("unknown deck `{sel}`"))?;
            Some(d.id.as_str())
        }
        None => None,
    };

    let mut hits = client.search(query, deck_id).await?;
    hits.truncate(limit);

    if as_json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&hits)?));
    }

    let mut out = String::new();
    for c in &hits {
        let dname = deck_names.get(c.deck.as_str()).copied().unwrap_or(&c.deck);
        out.push_str(&format!("{dname}/{}", c.path));
        if let Some(desc) = c
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str(&format!(" — {desc}"));
        }
        out.push('\n');
        if let Some(snip) = c
            .snippet
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str(&format!("  {snip}\n"));
        }
    }
    Ok(out)
}

async fn run_recall(
    config: &ConnectionConfig,
    query: &str,
    deck_selectors: &[String],
    all_decks: bool,
    limit: usize,
    as_json: bool,
) -> Result<String> {
    if recall_query_terms(query).is_empty() {
        return Ok(if as_json {
            "[]\n".to_owned()
        } else {
            String::new()
        });
    }

    let mut client = connect(config).await?;
    let all = client.decks().await?;
    let deck_names: BTreeMap<&str, &str> = all
        .iter()
        .map(|d| (d.id.as_str(), d.name.as_str()))
        .collect();

    let mut scoped_ids: BTreeSet<String> = BTreeSet::new();
    if all_decks {
        for d in &all {
            scoped_ids.insert(d.id.clone());
        }
    } else {
        for sel in deck_selectors {
            let d =
                resolve_deck(&all, sel).ok_or_else(|| anyhow::anyhow!("unknown deck `{sel}`"))?;
            scoped_ids.insert(d.id.clone());
        }
    }

    let mut corpus_size = 0usize;
    for deck_id in &scoped_ids {
        if let Ok(cards) = client.cards(Some(deck_id)).await {
            corpus_size += cards.iter().filter(|c| !c.dangling).count();
        }
    }

    let raw_hits: Vec<LibraryCard> = search_scoped(&mut client, query, &scoped_ids)
        .await
        .into_iter()
        .filter(|h| !h.dangling)
        .collect();
    let total_hits = raw_hits.len();

    let mut candidates: Vec<(LibraryCard, LibraryCardDetail)> = Vec::new();
    for hit in raw_hits.into_iter().take(MAX_RECALL_CANDIDATES) {
        if let Ok(detail) = client.card(&hit.deck, &hit.path).await {
            candidates.push((hit, detail));
        }
    }

    let recall_docs: Vec<RecallDoc<'_>> = candidates
        .iter()
        .map(|(hit, detail)| RecallDoc {
            keywords: &detail.card.keywords,
            path: &hit.path,
            description: detail
                .card
                .description
                .as_deref()
                .or(hit.description.as_deref())
                .unwrap_or(""),
            body: detail.effective_body(),
        })
        .collect();

    let ranked = rank_candidates(&recall_docs, corpus_size, total_hits, query, limit);
    let matches: Vec<RecallMatch> = ranked
        .into_iter()
        .map(|(idx, score)| {
            let (hit, detail) = &candidates[idx];
            let deck_name = deck_names
                .get(hit.deck.as_str())
                .copied()
                .unwrap_or(&hit.deck)
                .to_owned();
            RecallMatch {
                deck: hit.deck.clone(),
                deck_name,
                path: hit.path.clone(),
                description: detail
                    .card
                    .description
                    .clone()
                    .or_else(|| hit.description.clone()),
                snippet: hit.snippet.clone(),
                pinned: detail.card.pinned,
                view_rev: detail.view_rev.clone(),
                effective_rev: detail.effective_rev(),
                view: detail.view.clone(),
                body: detail.effective_body().to_owned(),
                target_view: detail.target_view.clone(),
                score,
            }
        })
        .collect();

    if as_json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&matches)?));
    }

    let mut out = String::new();
    for m in &matches {
        out.push_str(&format!(
            "{}/{} (score={:.2})",
            m.deck_name, m.path, m.score
        ));
        if let Some(desc) = m
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str(&format!(" — {desc}"));
        }
        out.push('\n');
    }
    Ok(out)
}

async fn search_scoped(
    client: &mut RumuClient,
    query: &str,
    scoped_ids: &BTreeSet<String>,
) -> Vec<LibraryCard> {
    let global = match client.search(query, None).await {
        Ok(hits) => hits,
        Err(_) => return Vec::new(),
    };
    let filtered: Vec<LibraryCard> = global
        .iter()
        .filter(|c| scoped_ids.contains(&c.deck))
        .cloned()
        .collect();
    if !filtered.is_empty() || global.len() < 50 {
        return filtered;
    }
    let mut fallback = Vec::new();
    let mut seen = BTreeSet::new();
    for deck_id in scoped_ids {
        if let Ok(hits) = client.search(query, Some(deck_id)).await {
            for hit in hits {
                if seen.insert((hit.deck.clone(), hit.path.clone())) {
                    fallback.push(hit);
                }
            }
        }
    }
    fallback
}

async fn run_history(
    config: &ConnectionConfig,
    deck_sel: &str,
    raw_path: &str,
    as_json: bool,
) -> Result<String> {
    let mut client = connect(config).await?;
    let decks = client.decks().await?;
    let deck = resolve_deck(&decks, deck_sel)
        .ok_or_else(|| anyhow::anyhow!("unknown deck `{deck_sel}`"))?;
    let path = normalize_card_path(raw_path);
    let commits = client.history(&deck.id, path).await?;

    if as_json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&commits)?));
    }
    let mut out = String::new();
    for c in &commits {
        out.push_str(&format!(
            "{} {} {} {}\n",
            c.short, c.at, c.author, c.subject
        ));
    }
    Ok(out)
}

async fn run_version(
    config: &ConnectionConfig,
    deck_sel: &str,
    raw_path: &str,
    commit: &str,
    as_json: bool,
) -> Result<String> {
    let mut client = connect(config).await?;
    let decks = client.decks().await?;
    let deck = resolve_deck(&decks, deck_sel)
        .ok_or_else(|| anyhow::anyhow!("unknown deck `{deck_sel}`"))?;
    let path = normalize_card_path(raw_path);
    let ver = client.version(&deck.id, path, commit).await?;

    if as_json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&ver)?));
    }
    let mut out = String::new();
    let diff = format_hunks(&ver.hunks);
    if !diff.is_empty() {
        out.push_str(&diff);
    }
    if let Some(view) = &ver.view {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(view.trim_end());
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_global_flags_and_subcommands() {
        let p = parse_args([
            "--ws",
            "ws://127.0.0.1:9999/ws",
            "--json",
            "cards",
            "--deck",
            "user",
            "--pinned",
        ])
        .unwrap();
        assert_eq!(p.overrides.ws.as_deref(), Some("ws://127.0.0.1:9999/ws"));
        assert!(p.json);
        assert_eq!(
            p.command,
            Command::Cards {
                deck: Some("user".into()),
                prefix: None,
                pinned_only: true
            }
        );

        // Global flags also work after the subcommand.
        let p_after = parse_args(["cards", "user", "--json", "--pinned"]).unwrap();
        assert!(p_after.json);
        assert_eq!(
            p_after.command,
            Command::Cards {
                deck: Some("user".into()),
                prefix: None,
                pinned_only: true
            }
        );

        let r1 = parse_args(["read", "user", "about"]).unwrap();
        assert_eq!(
            r1.command,
            Command::Read {
                targets: vec![("user".into(), "about".into())],
                batch: false
            }
        );

        let r2 = parse_args(["read", "user:about", "world:tools/git"]).unwrap();
        assert_eq!(
            r2.command,
            Command::Read {
                targets: vec![
                    ("user".into(), "about".into()),
                    ("world".into(), "tools/git".into())
                ],
                batch: true
            }
        );

        assert!(parse_args(["recall", "deploy"]).is_err());
        let rec = parse_args([
            "recall",
            "deploy",
            "--deck",
            "user",
            "--deck=world",
            "--limit",
            "3",
        ])
        .unwrap();
        assert_eq!(
            rec.command,
            Command::Recall {
                query: "deploy".into(),
                decks: vec!["user".into(), "world".into()],
                all_decks: false,
                limit: 3
            }
        );
    }
}
