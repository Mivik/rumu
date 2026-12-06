//! Starting the rumu stack over one `RUMU_HOME`: store, decks, workspaces,
//! plugins, settings and the kernel. The web server and `rumu acp` both
//! serve what [`boot`] returns.

use std::ffi::OsString;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rumu_blob::Blobs;
use rumu_kernel::{Kernel, Llm, LlmResponse, Script, ScriptedLlm};
use rumu_llm::GenaiLlm;
use rumu_store::Store;
use tracing::info;

use crate::{settings, ws};

/// How often unreferenced blobs are collected.
const BLOB_GC_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// How long an unreferenced blob survives: an upload stays unreferenced until
/// the node carrying it is written, and the grace covers that gap.
const BLOB_GC_GRACE: Duration = Duration::from_secs(24 * 60 * 60);
/// The lock file every process serving a home holds.
const LOCK_FILE: &str = "lock";

/// A running stack: the handler state, and the home's lock, held as long as
/// this lives.
pub struct Booted {
    pub state: ws::AppState,
    _lock: File,
}

/// `RUMU_HOME`, else the platform data directory, created when missing:
///
/// - macOS: `~/Library/Application Support/rumu`
/// - Windows: `%LOCALAPPDATA%\rumu` (falling back to `%APPDATA%\rumu`)
/// - Linux / other Unix: `$XDG_DATA_HOME/rumu` (or `~/.local/share/rumu`)
pub fn home() -> Result<PathBuf> {
    let home = resolve_home(|key| std::env::var_os(key), std::env::home_dir)?;
    std::fs::create_dir_all(&home)
        .with_context(|| format!("creating RUMU_HOME at {}", home.display()))?;
    Ok(home)
}

fn resolve_home(
    env: impl Fn(&str) -> Option<OsString>,
    home_dir: impl FnOnce() -> Option<PathBuf>,
) -> Result<PathBuf> {
    if let Some(dir) = env("RUMU_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir));
    }

    #[cfg(target_os = "macos")]
    {
        let _ = env;
        home_dir()
            .map(|h| h.join("Library/Application Support/rumu"))
            .context("cannot determine default RUMU_HOME; set RUMU_HOME explicitly")
    }

    #[cfg(target_os = "windows")]
    {
        for key in ["LOCALAPPDATA", "APPDATA"] {
            if let Some(dir) = env(key).filter(|v| !v.is_empty()) {
                return Ok(PathBuf::from(dir).join("rumu"));
            }
        }
        home_dir()
            .map(|h| h.join("AppData").join("Local").join("rumu"))
            .context("cannot determine default RUMU_HOME; set RUMU_HOME explicitly")
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(dir) = env("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            return Ok(dir.join("rumu"));
        }
        home_dir()
            .map(|h| h.join(".local/share/rumu"))
            .context("cannot determine default RUMU_HOME; set RUMU_HOME explicitly")
    }
}

/// Take the home's exclusive lock: the store has no locking of its own, so
/// two processes writing one home would corrupt it.
fn lock(home: &Path) -> Result<File> {
    let path = home.join(LOCK_FILE);
    let file = File::create(&path).with_context(|| format!("opening {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => bail!(
            "another rumu process is using RUMU_HOME at {}; stop it or point RUMU_HOME elsewhere",
            home.display()
        ),
        Err(TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("locking {}", path.display()))
        }
    }
}

/// Boot the stack over `home`, after taking its lock.
pub async fn boot(home: &Path) -> Result<Booted> {
    let lock = lock(home)?;
    let store = Arc::new(Store::open_indexed(
        &home.join("sessions"),
        &home.join("seen.json"),
        &home.join("cache/session-index"),
    )?);
    let blobs = Blobs::in_home(home)?;
    // A home without a registry starts with the current directory as its
    // one workspace, in a project of its own unless it is $HOME.
    let fresh = !home.join(rumu_plugins::WORKSPACES_FILE).exists();
    let workspaces = rumu_plugins::load_workspaces(home)?;
    let names: Vec<String> = workspaces.list().into_iter().map(|w| w.name).collect();
    info!(workspaces = %names.join(", "), "workspaces loaded");
    let decks = rumu_cards::Decks::load(home)?;
    if fresh {
        rumu_plugins::seed_project(home, &decks, &workspaces)?;
    }
    let mcp = rumu_plugins::McpHub::new(home);
    let skills = Arc::new(rumu_plugins::Skills::new(home));
    let plugins = Arc::new(rumu_plugins::PluginSet::new(
        home,
        decks.clone(),
        workspaces.clone(),
        mcp.clone(),
        skills.clone(),
        &[rumu_kernel::agent_tool()],
    ));
    let genai = Arc::new(GenaiLlm::default().with_blobs(blobs.clone()));
    let settings = Arc::new(
        settings::Settings::load(home, genai.clone(), mcp.clone())?
            .with_skills(skills)
            .with_plugins(plugins.external.clone()),
    );
    // The first sessions see the plugins' tools.
    plugins.external.settled().await;
    let llm = load_llm(genai)?;
    let kernel = Kernel::new(store.clone(), llm, plugins.all(), workspaces.clone())?;
    follow_plugins(&plugins, &kernel, &settings);
    // Every deck configuration change (the web's or a model's) reaches the
    // clients. Weak: the kernel outlives nothing it is handed here.
    let weak = Arc::downgrade(&kernel);
    decks.on_change(move || {
        if let Some(kernel) = weak.upgrade() {
            kernel.decks_changed();
        }
    });
    kernel.set_assistant_model({
        let decks = decks.clone();
        Arc::new(move |id| decks.get(id).and_then(|d| d.meta.model))
    });
    settings::spawn_mcp_updates(&settings, &kernel, &mcp);
    spawn_blob_gc(store, blobs.clone());
    let stale = settings.stale_lists();
    settings::spawn_refresh(&settings, &kernel, settings.catalog_stale(), stale);
    Ok(Booted {
        state: ws::AppState {
            kernel,
            decks,
            home: home.to_owned(),
            workspaces,
            blobs,
            settings,
            mcp,
            http: reqwest::Client::new(),
        },
        _lock: lock,
    })
}

/// Collect blobs no session references: at startup, then every
/// [`BLOB_GC_INTERVAL`]. The store scan and the directory walk are blocking,
/// so the whole pass runs off the async executor.
fn spawn_blob_gc(store: Arc<Store>, blobs: Blobs) {
    tokio::spawn(async move {
        loop {
            let store = store.clone();
            let blobs = blobs.clone();
            let result = tokio::task::spawn_blocking(move || -> anyhow::Result<usize> {
                let live = store.referenced_blobs()?;
                Ok(blobs.gc(&live, BLOB_GC_GRACE)?)
            })
            .await
            .expect("blob gc task panicked");
            match result {
                Ok(n) => info!(removed = n, "blob gc pass complete"),
                Err(e) => tracing::warn!(error = %e, "blob gc failed"),
            }
            tokio::time::sleep(BLOB_GC_INTERVAL).await;
        }
    });
}

/// The model backend. `RUMU_LLM=script:<path>` replays a YAML/JSON turn
/// script through [`ScriptedLlm`] (no model endpoint is needed); otherwise
/// it is `genai`, configured from `settings.yaml`.
fn load_llm(genai: Arc<GenaiLlm>) -> Result<Arc<dyn Llm>> {
    let Some(spec) = std::env::var("RUMU_LLM").ok() else {
        return Ok(genai);
    };
    let Some(path) = spec.strip_prefix("script:") else {
        bail!("RUMU_LLM must be `script:<path>` (got `{spec}`)");
    };
    let text = std::fs::read_to_string(path).with_context(|| format!("reading script {path}"))?;
    let script: Script =
        rumu_cards::yaml::from_str(&text).with_context(|| format!("parsing script {path}"))?;
    info!(path, turns = script.turns.len(), "scripted LLM mode");
    Ok(Arc::new(
        ScriptedLlm::looping(script.turns.into_iter().map(LlmResponse::from))
            .with_chunk_delay(Duration::from_millis(35)),
    ))
}

/// Keep the kernel on the current plugin set: each time an external plugin
/// starts, stops or fails, hand the kernel the set again and push the
/// settings (they show the plugins' status). The plugins' problems reach the
/// clients as warnings; their rebuilds reload them.
fn follow_plugins(
    plugins: &Arc<rumu_plugins::PluginSet>,
    kernel: &Arc<Kernel>,
    settings: &Arc<settings::Settings>,
) {
    let names: Vec<_> = plugins.all().iter().map(|p| p.manifest().name).collect();
    info!(plugins = %names.join(", "), "plugins loaded");
    let weak = Arc::downgrade(kernel);
    plugins.external.on_warning(move |message| {
        if let Some(kernel) = weak.upgrade() {
            kernel.warn(message);
        }
    });
    plugins.external.watch_builds();
    let mut changed = plugins.external.subscribe();
    let (plugins, kernel, settings) = (plugins.clone(), kernel.clone(), settings.clone());
    tokio::spawn(async move {
        loop {
            for r in kernel.set_plugins(plugins.all()) {
                plugins.external.reject(&r.plugin, &r.error);
            }
            kernel.settings_changed(serde_json::json!(settings.info()));
            if changed.changed().await.is_err() {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_from<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn explicit_rumu_home_wins() {
        let got = resolve_home(env_from(&[("RUMU_HOME", "/custom/rumu")]), || {
            Some(PathBuf::from("/users/alice"))
        })
        .unwrap();
        assert_eq!(got, PathBuf::from("/custom/rumu"));
    }

    #[test]
    fn empty_rumu_home_falls_back_to_default() {
        let got = resolve_home(env_from(&[("RUMU_HOME", "")]), || {
            Some(PathBuf::from("/users/alice"))
        })
        .unwrap();
        assert_ne!(got, PathBuf::from(""));
    }

    #[test]
    fn missing_home_errors_without_env() {
        assert!(resolve_home(env_from(&[]), || None).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_default_uses_application_support() {
        let got = resolve_home(env_from(&[]), || Some(PathBuf::from("/Users/alice"))).unwrap();
        assert_eq!(
            got,
            PathBuf::from("/Users/alice/Library/Application Support/rumu")
        );
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    #[test]
    fn unix_default_respects_xdg_data_home() {
        let got = resolve_home(env_from(&[("XDG_DATA_HOME", "/var/lib/alice")]), || {
            Some(PathBuf::from("/home/alice"))
        })
        .unwrap();
        assert_eq!(got, PathBuf::from("/var/lib/alice/rumu"));

        // Relative XDG_DATA_HOME is ignored per the XDG Base Directory spec.
        let got = resolve_home(env_from(&[("XDG_DATA_HOME", "relative/path")]), || {
            Some(PathBuf::from("/home/alice"))
        })
        .unwrap();
        assert_eq!(got, PathBuf::from("/home/alice/.local/share/rumu"));
    }
}
