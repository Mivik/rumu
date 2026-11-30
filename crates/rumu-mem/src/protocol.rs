//! Wire types matching `rumu-server`'s `/ws` JSON-RPC 2.0 responses.

use serde::{Deserialize, Serialize};

/// One deck returned by `library.decks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryDeck {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub assistant: bool,
    #[serde(default)]
    pub project: bool,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub cards: usize,
}

impl LibraryDeck {
    pub fn kind(&self) -> &'static str {
        if self.assistant {
            "assistant"
        } else if self.project {
            "project"
        } else {
            "deck"
        }
    }
}

/// A link target `{ deck, path }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryRef {
    pub deck: String,
    pub path: String,
}

/// One card row returned by `library.cards` or `library.search`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryCard {
    pub deck: String,
    pub path: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub link: Option<LibraryRef>,
    #[serde(default)]
    pub dangling: bool,
    #[serde(default)]
    pub snippet: Option<String>,
}

/// Full card detail returned by `library.card`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryCardDetail {
    pub card: LibraryCard,
    pub view: String,
    pub view_rev: String,
    #[serde(default)]
    pub linked: bool,
    #[serde(default)]
    pub target_view: Option<String>,
}

impl LibraryCardDetail {
    /// Content view shown to the reader: `target_view` for a live link card,
    /// or `view` otherwise.
    pub fn effective_view(&self) -> &str {
        self.target_view.as_deref().unwrap_or(&self.view)
    }

    /// Revision string for change detection. Incorporates a deterministic
    /// fingerprint of `target_view` for live link cards so target edits are
    /// detectable without extra RPC calls.
    pub fn effective_rev(&self) -> String {
        match &self.target_view {
            Some(target) => format!("{}->{}", self.view_rev, short_hash(target)),
            None => self.view_rev.clone(),
        }
    }

    /// Card body with optional YAML frontmatter stripped.
    pub fn effective_body(&self) -> &str {
        strip_frontmatter(self.effective_view())
    }
}

/// One commit returned by `library.history`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryCommit {
    pub commit: String,
    pub short: String,
    pub author: String,
    pub at: i64,
    pub subject: String,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
}

/// One unified-diff hunk returned by `library.version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<String>,
}

/// One version returned by `library.version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryVersion {
    #[serde(default)]
    pub view: Option<String>,
    #[serde(default)]
    pub previous: Option<String>,
    #[serde(default)]
    pub hunks: Vec<Hunk>,
}

/// One project returned by `project.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub workspaces: Vec<String>,
    #[serde(default)]
    pub private: bool,
}

/// One registered workspace returned by `workspace.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub name: String,
    #[serde(default)]
    pub ssh: Option<String>,
    pub root: String,
    #[serde(default)]
    pub read_only: bool,
}

impl Workspace {
    pub fn is_local(&self) -> bool {
        self.ssh.is_none()
    }
}

/// Strip a leading YAML frontmatter block (`---\n...\n---\n`) if present.
pub fn strip_frontmatter(view: &str) -> &str {
    let rest = if let Some(r) = view.strip_prefix("---\n") {
        r
    } else if let Some(r) = view.strip_prefix("---\r\n") {
        r
    } else {
        return view.trim_end();
    };

    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        offset += line.len();
        if trimmed == "---" {
            let body = &rest[offset..];
            return body.trim_start_matches(['\r', '\n']).trim_end();
        }
    }
    view.trim_end()
}

/// Normalize a user-provided card path (strip leading `/` and trailing `.md`).
pub fn normalize_card_path(raw: &str) -> &str {
    raw.trim().trim_start_matches('/').trim_end_matches(".md")
}

/// Format hunks into unified-diff text.
pub fn format_hunks(hunks: &[Hunk]) -> String {
    let mut out = String::new();
    for h in hunks {
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            h.old_start, h.old_lines, h.new_start, h.new_lines
        ));
        for line in &h.lines {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Deterministic 8-hex-char FNV-1a hash used to fingerprint link target views.
fn short_hash(text: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for b in text.as_bytes() {
        hash ^= u32::from(*b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_frontmatter_and_normalizes_path() {
        let view = "---\ndescription: Hello\npinned: true\n---\n\n# Body\nLine 2\n";
        assert_eq!(strip_frontmatter(view), "# Body\nLine 2");
        assert_eq!(strip_frontmatter("Plain body\n"), "Plain body");
        assert_eq!(normalize_card_path("/dev/notes.md"), "dev/notes");
    }

    #[test]
    fn effective_rev_tracks_link_target_changes() {
        let base = LibraryCardDetail {
            card: LibraryCard {
                deck: "d1".into(),
                path: "p1".into(),
                description: None,
                keywords: vec![],
                pinned: false,
                link: Some(LibraryRef {
                    deck: "d2".into(),
                    path: "t1".into(),
                }),
                dangling: false,
                snippet: None,
            },
            view: "---\nlink: d2:t1\n---\n".into(),
            view_rev: "abcd1234".into(),
            linked: false,
            target_view: Some("v1".into()),
        };
        let mut updated = base.clone();
        updated.target_view = Some("v2".into());
        assert_ne!(base.effective_rev(), updated.effective_rev());
        assert!(base.effective_rev().starts_with("abcd1234->"));
    }
}
