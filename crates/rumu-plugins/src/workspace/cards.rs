//! The `@rumu:/cards` part of the `@rumu` workspace: read/write/edit/delete
//! on the cards of the branch's mounted decks, with read-before-write (CAS)
//! backed by git history.

use async_trait::async_trait;
use rumu_cards::deck::Action;
use rumu_cards::usage::CardOp;
use rumu_cards::{Cards, card, usage};
use rumu_core::{Content, Cx, Effect, RUMU_WORKSPACE, ToolError, ToolOutput, ToolResult};
use serde_json::json;

use super::WorkspacePlugin;
use super::time::iso_local;
use super::tools::{
    card_load_err, invalid_card_ref, no_card_err, replace_occurrences, slice_lines,
};
use super::vfs::{At, Node, Out};
use super::{history, patch};
use crate::approve::{approve, deck_name};

/// `/cards`: the mount points.
pub(super) struct CardsDir;

#[async_trait]
impl Node for CardsDir {
    fn about(&self) -> &'static str {
        "cards of the decks mounted on this branch: your memory"
    }

    fn doc(&self, _at: &At<'_>) -> &'static str {
        "Cards of the decks mounted on this branch, under their mount points (`/cards/self` is \
         your own deck); `list` a mount point for its cards. A card is \
         `@rumu:/cards/<mount>/<path>`: `read` gives its editable view (YAML frontmatter, then \
         the body), and `write` / `edit` / `delete` need a read of its current version (a card \
         changed since is refused: read it again and merge). `write` with `from` moves one. \
         Writing a deck that is neither yours nor the project's asks the user unless a grant \
         covers it; pinned cards are the user's to delete. Card edits survive a rewind. \
         `list @rumu:/cards/<path>@` lists a card's past versions (a deleted card's too; a moved \
         card starts anew) and `read @rumu:/cards/<path>@<commit>` reads one, with its diff from \
         the version before. `search` with this scope (or a prefix) finds cards."
    }

    async fn list(&self, at: &At<'_>) -> Out {
        at.p.card_list("", at.cx).await
    }

    fn holds_files(&self) -> bool {
        true
    }

    async fn search(&self, at: &At<'_>, query: &str, limit: Option<usize>) -> Out {
        search_cards(at, "", query, limit)
    }
}

/// `/cards/<mount>/<path>[.md]`: a card; for `list` and `search`, a prefix.
pub(super) struct Card;

impl Card {
    /// The card path (a trailing `.md` is the same card).
    fn path<'a>(at: &'a At<'_>) -> &'a str {
        let path = at.param("path");
        path.strip_suffix(".md").unwrap_or(path)
    }

    /// `<path>@<commit>` (`<path>@` for all of them): a past version, as the
    /// card path and the commit.
    fn version<'a>(at: &'a At<'_>) -> Option<(&'a str, &'a str)> {
        let (path, rev) = at.param("path").rsplit_once('@')?;
        Some((path.strip_suffix(".md").unwrap_or(path), rev))
    }

    /// The path, refused when it names a past version.
    fn current<'a>(at: &'a At<'_>) -> ToolResult<&'a str> {
        match Self::version(at) {
            Some((path, _)) => Err(ToolError::model(format!(
                "past versions are read-only; write `{}`",
                rumu_cards::card_uri(path)
            ))),
            None => Ok(Self::path(at)),
        }
    }
}

#[async_trait]
impl Node for Card {
    fn about(&self) -> &'static str {
        "a card, or a directory of cards"
    }

    async fn list(&self, at: &At<'_>) -> Out {
        match Self::version(at) {
            Some((path, "")) => history::list_versions(at, path),
            Some((path, _)) => Err(ToolError::model(format!(
                "`list @rumu:/cards/{path}@` lists a card's versions; `read` one"
            ))),
            None => at.p.card_list(at.param("path"), at.cx).await,
        }
    }

    async fn read(&self, at: &At<'_>, offset: Option<u64>, limit: Option<u64>) -> Out {
        match Self::version(at) {
            Some((path, "")) => history::list_versions(at, path),
            Some((path, rev)) => history::read_version(at, path, rev, offset, limit),
            None => at.p.card_read(Self::path(at), offset, limit, at.cx).await,
        }
    }

    async fn write(&self, at: &At<'_>, content: &str, from: Option<&str>) -> Out {
        let path = Self::current(at)?;
        at.p.card_write(path, content, CardOp::Write, from, at.cx)
            .await
    }

    /// Edit = string replace on the card's view, then the write path. The
    /// read-freshness check comes first: a stale read is the more
    /// fundamental problem than a non-matching string.
    async fn edit(&self, at: &At<'_>, old: &str, new: &str, all: bool) -> Out {
        let (path, cx) = (Self::current(at)?, at.cx);
        let cards = at.p.cards(cx)?;
        if let Some(err) = invalid_card_ref(&cards, path) {
            return Err(err);
        }
        let existing = match cards.raw(path) {
            Ok(Some(c)) => c,
            Ok(None) => return Err(no_card_err(path, &[])),
            Err(e) => return Err(card_load_err(path, e)),
        };
        if existing.link().is_some() {
            return Err(ToolError::model(format!(
                "card `{}` is a link; write its target instead",
                rumu_cards::card_uri(path)
            )));
        }
        if let Some(err) = at.p.ensure_fresh_read(&cards, path, &existing, cx) {
            return Err(err);
        }
        let view = card::view_of(&existing);
        let (new_view, n) = replace_occurrences(&view, old, new, all).map_err(ToolError::model)?;
        let mut out =
            at.p.card_write(path, &new_view, CardOp::Edit, None, cx)
                .await?;
        if out.is_error {
            return Ok(out);
        }
        // Keep the write's diff payload; only the text is edit-specific.
        out.content.text = format!(
            "edited card `{}` ({n} replacement{})",
            rumu_cards::card_uri(path),
            if n == 1 { "" } else { "s" }
        );
        Ok(out)
    }

    async fn delete(&self, at: &At<'_>) -> Out {
        at.p.card_delete(Self::current(at)?, at.cx).await
    }

    async fn search(&self, at: &At<'_>, query: &str, limit: Option<usize>) -> Out {
        search_cards(at, at.param("path"), query, limit)
    }
}

/// `search` over the mounted cards under `prefix`.
fn search_cards(at: &At<'_>, prefix: &str, query: &str, limit: Option<usize>) -> Out {
    let args = json!({ "prefix": prefix, "limit": limit.unwrap_or(10) });
    rumu_cards::search_text(&at.p.cards(at.cx)?, query, &args)
}

/// The git author of a tool write: the assistant deck, session, and the
/// assistant node that asked for the call.
pub(super) fn author_of(cx: &Cx, decks: &rumu_cards::Decks) -> rumu_cards::deck::Author {
    let deck_id = cx
        .state()
        .map(|s| s.assistant.clone())
        .unwrap_or_else(|_| rumu_cards::deck::USER.to_owned());
    let name = decks
        .get(&deck_id)
        .map(|d| d.meta.name)
        .unwrap_or_else(|| deck_id.clone());
    let session = Some(cx.session.0.clone());
    let node = cx.call().and_then(|call| {
        cx.path().ok()?.iter().find_map(|n| match &n.body {
            rumu_core::NodeBody::Assistant { tool_calls, .. }
                if tool_calls.iter().any(|c| c.call_id == call.id) =>
            {
                Some(n.id.0.clone())
            }
            _ => None,
        })
    });
    rumu_cards::deck::Author {
        id: deck_id,
        name,
        session,
        node,
    }
}

impl WorkspacePlugin {
    /// The mounted card space of the branch.
    pub(super) fn cards(&self, cx: &Cx) -> ToolResult<Cards> {
        let state = cx.state()?;
        Ok(Cards::new(self.decks(), &state.mounts))
    }

    pub(super) async fn card_read(
        &self,
        public: &str,
        offset: Option<u64>,
        limit: Option<u64>,
        cx: &Cx,
    ) -> ToolResult<ToolOutput> {
        let cards = self.cards(cx)?;
        let read_dir = || -> ToolResult<Option<ToolOutput>> {
            let cap = if offset.is_none() && limit.is_none() {
                super::tools::LIST_LIMIT
            } else {
                usize::MAX
            };
            let Some(out) = rumu_cards::list_dir(&cards, public, cap)? else {
                return Ok(None);
            };
            slice_lines(out.content.text, offset, limit)
                .map(ToolOutput::ok)
                .map(Some)
                .map_err(ToolError::model)
        };
        if cards
            .mounts()
            .iter()
            .any(|m| m.point() == public.trim_matches('/'))
            && let Some(out) = read_dir()?
        {
            return Ok(out);
        }
        if let Some(err) = invalid_card_ref(&cards, public) {
            return Err(err);
        }
        let existing = match cards.load(public) {
            Ok(Some(c)) => c,
            Ok(None) => {
                if let Some(out) = read_dir()? {
                    return Ok(out);
                }
                let known: Vec<String> = cards.walk().unwrap_or_default();
                return Err(no_card_err(public, &known));
            }
            Err(e) => return Err(card_load_err(public, e)),
        };
        if existing.dangling.is_some() {
            return Err(ToolError::model(format!(
                "card `{}` links to a card that no longer exists",
                rumu_cards::card_uri(public)
            )));
        }
        let view = card::view_of(&existing.card);
        let view_rev = card::view_rev_of(&view);
        // The CAS base is the commit of the deck that holds the content (the
        // target's deck for a link).
        let commit = self
            .decks()
            .get(&existing.deck)
            .and_then(|deck| deck.head().ok().flatten());
        let effect = record_card_use(
            cx,
            &existing.deck,
            &existing.content_path,
            &existing.card.revision,
            &view_rev,
            commit.as_deref(),
            CardOp::Read,
        );
        let header = card::CardReadHeader {
            deck: existing.deck.clone(),
            path: existing.content_path.clone(),
        };
        let link_header = existing.link.is_some().then(|| {
            format!(
                "(`{}` links to `{}`; write the target to change it)\n",
                rumu_cards::card_uri(public),
                rumu_cards::card_uri(&existing.card.path)
            )
        });
        match slice_lines(view, offset, limit) {
            Ok(text) => {
                // A successful model read is use; a read through a link counts
                // for the target (`existing` already holds its deck and path).
                if let Some(deck) = self.decks().get(&existing.deck)
                    && let Some(id) = existing.card.id()
                {
                    rumu_cards::usage_index::bump(
                        &deck.dir,
                        id,
                        rumu_cards::usage_index::READ_WEIGHT,
                        rumu_core::now(),
                    );
                }
                let text = match link_header {
                    Some(h) => format!("{h}{text}"),
                    None => text,
                };
                Ok(ToolOutput::ok(text).with_data(&header).with_effect(effect))
            }
            Err(e) => Err(ToolError::model(e)),
        }
    }

    /// The `list @rumu:/cards[/<prefix>]` output. At the root it names the
    /// mount points; below one it lists its cards (`read` with `offset` /
    /// `limit` pages them all).
    pub(super) async fn card_list(&self, prefix: &str, cx: &Cx) -> ToolResult<ToolOutput> {
        let cards = self.cards(cx)?;
        if cards.is_empty() {
            return Ok(
                "no decks mounted; `invoke deck.mount` on a `@rumu:/decks/<name>` mounts one"
                    .into(),
            );
        }
        rumu_cards::list_text(&cards, prefix, super::tools::LIST_LIMIT)
    }

    /// Write (or move, with `from`) a card's editable view. Overwriting an
    /// existing card requires the latest `card.use` on this branch to carry
    /// the card's current `view_rev` — read it first.
    pub(super) async fn card_write(
        &self,
        public: &str,
        view_text: &str,
        op: CardOp,
        from: Option<&str>,
        cx: &Cx,
    ) -> ToolResult<ToolOutput> {
        let from = from.map(|f| {
            f.strip_prefix(rumu_cards::cards::LINK_PREFIX)
                .or_else(|| f.strip_prefix("/cards/"))
                .unwrap_or(f)
        });
        let cards = self.cards(cx)?;
        let state = cx.state()?;
        if let Some(err) = invalid_card_ref(&cards, public) {
            return Err(err);
        }
        let existing = match cards.raw(public) {
            Ok(o) => o,
            Err(e) => return Err(card_load_err(public, e)),
        };
        if let Some(old) = &existing
            && old.link().is_some()
        {
            return Err(ToolError::model(format!(
                "card `{}` is a link; write its target instead",
                rumu_cards::card_uri(public)
            )));
        }
        let source = match from.filter(|src| *src != public) {
            Some(src) => {
                if let Some(err) = invalid_card_ref(&cards, src) {
                    return Err(err);
                }
                let Some(source) = cards.raw(src).map_err(|e| card_load_err(src, e))? else {
                    return Err(no_card_err(src, &[]));
                };
                if source.link().is_some() {
                    return Err(ToolError::model(format!(
                        "cannot move `{}`: it is a link",
                        rumu_cards::card_uri(src)
                    )));
                }
                if let Some(err) = self.ensure_fresh_read(&cards, src, &source, cx) {
                    return Err(err);
                }
                if existing.is_some() {
                    return Err(ToolError::model(format!(
                        "move destination `{}` already exists",
                        rumu_cards::card_uri(public)
                    )));
                }
                Some(source)
            }
            None => None,
        };
        // Post-validator: nothing touches disk until the view parses clean.
        let new_card = match card::card_from_view(public, view_text) {
            Ok(c) => c,
            Err(e) => return Err(ToolError::model(e)),
        };
        if let Some(old) = &existing
            && let Some(err) = self.ensure_fresh_read(&cards, public, old, cx)
        {
            return Err(err);
        }
        // Linking another deck's card shares it with every session mounting
        // this deck; that needs the user's approval unless it is the
        // assistant's own card.
        if let Some(target) = new_card.link() {
            let (target_deck, target_path) = cards
                .resolve_link(target)
                .map_err(|e| ToolError::model(format!("link: {e}")))?;
            let dest = cards
                .split(public)
                .map(|(m, p)| (m.deck.id().to_owned(), p.to_owned()));
            if dest.as_ref() == Some(&(target_deck.clone(), target_path.clone())) {
                return Err(ToolError::model("a card cannot link to itself"));
            }
            let link_deck = cards.deck_for(public).map(|d| d.meta.id);
            if let Some(from_deck) = &link_deck
                && !self.decks().link_allowed(from_deck, &target_deck)
            {
                return Err(ToolError::model(
                    "a card in a private deck can only be linked from its own deck",
                ));
            }
            // Links are one level deep, even when the target deck is not
            // mounted right now.
            if let Some(deck) = self.decks().get(&target_deck)
                && let Ok(Some(text)) = deck.read(&target_path)
                && card::parse_card(&target_path, &text).link().is_some()
            {
                return Err(ToolError::model(
                    "the target is itself a link; links are one level deep",
                ));
            }
            let stored = format!("{target_deck}:{target_path}");
            let changed = existing.as_ref().and_then(|c| c.link()) != Some(stored.as_str());
            // Only a link into another deck shares anything new.
            if changed && Some(&target_deck) != link_deck.as_ref() {
                let request = serde_json::json!({
                    "kind": "card_link",
                    "from": deck_name(self.decks(), &state.assistant),
                    "from_id": state.assistant,
                    "to": deck_name(self.decks(), &target_deck),
                    "to_id": target_deck,
                    "target": target,
                    "path": public,
                });
                if !approve(self.decks(), cx, Action::Link, &target_deck, request)
                    .await
                    .map_err(|e| ToolError::model(format!("link: {e}")))?
                {
                    return Err(ToolError::model(format!(
                        "the user declined to link `{target}` into this card"
                    )));
                }
            }
        }
        // Writing to (or moving out of) another assistant's or a shared deck
        // needs the user's approval, deck by deck.
        let source_deck = from
            .filter(|src| *src != public)
            .and_then(|src| cards.deck_for(src))
            .map(|d| d.meta.id);
        let target_deck = cards.deck_for(public).map(|d| d.meta.id);
        let mut touched: Vec<String> = target_deck.into_iter().chain(source_deck).collect();
        touched.dedup();
        for deck in touched {
            let request = serde_json::json!({
                "kind": "card_write",
                "from": deck_name(self.decks(), &state.assistant),
                "from_id": state.assistant,
                "deck": deck_name(self.decks(), &deck),
                "deck_id": deck,
                "path": public,
                "move_from": from.filter(|src| *src != public),
                "content": view_text,
            });
            if !approve(self.decks(), cx, Action::Write, &deck, request)
                .await
                .map_err(|e| ToolError::model(format!("write: {e}")))?
            {
                return Err(ToolError::model(format!(
                    "the user declined this write to deck `{}`",
                    deck_name(self.decks(), &deck)
                )));
            }
        }
        let author = author_of(cx, self.decks());
        // The view this write was checked against (a move's source, else the
        // destination); the store re-checks it under its write lock, after
        // any wait for the user's approval.
        let base = source
            .as_ref()
            .or(existing.as_ref())
            .map(|c| card::view_rev_of(&card::view_of(c)))
            .unwrap_or_default();
        if let Err(e) = cards.write(public, view_text, from, Some(&base), &author) {
            return Err(ToolError::model(format!("write failed: {e}")));
        }
        let current = cards.raw(public).ok().flatten();
        let view = current.as_ref().map(card::view_of).unwrap_or_default();
        let view_rev = card::view_rev_of(&view);
        let rev = current
            .as_ref()
            .map(|c| c.revision.clone())
            .unwrap_or_default();
        let commit = cards.head(public).unwrap_or_default();
        let (deck_id, content_path) = cards
            .split(public)
            .map(|(m, p)| (m.deck.id().to_owned(), p.to_owned()))
            .unwrap_or_default();
        let effect = record_card_use(
            cx,
            &deck_id,
            &content_path,
            &rev,
            &view_rev,
            commit.as_deref(),
            op,
        );
        // The UI diff is view → view: what the model read against what it wrote.
        let patch = match &existing {
            Some(cur) => patch::update(card::view_of(cur), view).await,
            None => patch::create(),
        };
        let mut text = format!("wrote cards/{public}.md (rev {rev}, view rev {view_rev})");
        if let Some((mounted, _)) = cards.split(public).filter(|_| new_card.link().is_none()) {
            text.push_str(&link_warnings(&mounted.deck, &content_path, &new_card.body));
        }
        Ok(ToolOutput::ok(text).with_data(&patch).with_effect(effect))
    }

    /// Delete a card. A pinned card (a deck's charter, an assistant's
    /// instructions) is the user's to delete; any other must have been read
    /// in its current version first, except a link, which holds nothing to
    /// lose. Writing another deck's cards needs the same approval.
    pub(super) async fn card_delete(&self, public: &str, cx: &Cx) -> ToolResult<ToolOutput> {
        let cards = self.cards(cx)?;
        let state = cx.state()?;
        if let Some(err) = invalid_card_ref(&cards, public) {
            return Err(err);
        }
        let shown = rumu_cards::card_uri(public);
        let Some(existing) = cards.raw(public).map_err(|e| card_load_err(public, e))? else {
            return Err(no_card_err(public, &[]));
        };
        if existing.pinned() {
            return Err(ToolError::model(format!(
                "card `{shown}` is pinned (a deck's charter or an assistant's instructions); the \
                 user deletes pinned cards in the web UI"
            )));
        }
        if existing.link().is_none()
            && let Some(err) = self.ensure_fresh_read(&cards, public, &existing, cx)
        {
            return Err(err);
        }
        let (deck, path) = cards
            .split(public)
            .map(|(m, p)| (m.deck.id().to_owned(), p.to_owned()))
            .unwrap_or_default();
        let view = card::view_of(&existing);
        let request = json!({
            "kind": "card_delete",
            "from": deck_name(self.decks(), &state.assistant),
            "from_id": state.assistant,
            "deck": deck_name(self.decks(), &deck),
            "deck_id": deck,
            "path": public,
            "content": view,
        });
        if !approve(self.decks(), cx, Action::Write, &deck, request)
            .await
            .map_err(|e| ToolError::model(format!("delete: {e}")))?
        {
            return Err(ToolError::model(format!(
                "the user declined deleting `{shown}` from deck `{}`",
                deck_name(self.decks(), &deck)
            )));
        }
        // Checked against the version read; the store re-checks it under its
        // write lock, after any wait for the user's approval.
        let base = card::view_rev_of(&view);
        cards
            .remove(public, Some(&base), &author_of(cx, self.decks()))
            .map_err(|e| ToolError::model(format!("delete failed: {e}")))?;
        // Seen as deleted: the branch gets no "was deleted" notice for it.
        let seen = Content::marker(&usage::CardUpdate {
            deck,
            path,
            rev: "deleted".into(),
        });
        Ok(ToolOutput::ok(format!(
            "deleted cards/{public}.md (`list {RUMU_WORKSPACE}:/cards/{public}@` lists its versions)"
        ))
        .with_data(&patch::delete(Some(view)).await)
        .with_effect(seen))
    }

    /// Read-before-write concurrency: the latest `card.use` for the card's
    /// `(deck, path)` on the branch path must carry the card's current
    /// on-disk `view_rev`. A refusal lists the git commits since the read that
    /// touch the path, and the diff from the read version to the current one.
    pub(super) fn ensure_fresh_read(
        &self,
        cards: &Cards,
        public: &str,
        current: &rumu_cards::Card,
        cx: &Cx,
    ) -> Option<ToolError> {
        let shown = rumu_cards::card_uri(public);
        let on_disk = card::view_rev_of(&card::view_of(current));
        let (deck_id, path) = cards.split(public)?;
        let seen = cx
            .path()
            .ok()
            .and_then(|nodes| usage::latest_tool_use(&nodes, deck_id.deck.id(), path));
        let message = match seen {
            None => format!("card `{shown}` exists; read it first (`read {shown}`) before writing"),
            Some(use_) if use_.view_rev.as_deref() != Some(on_disk.as_str()) => {
                let mut message = format!(
                    "card `{shown}` changed since you last read it (you saw view rev {}, on disk \
                     {on_disk}).",
                    use_.view_rev.as_deref().unwrap_or("?")
                );
                let mut listed = false;
                if let Some(deck) = cards.deck_for(public)
                    && let Some(commit) = use_.commit.as_deref()
                    && let Ok(changes) = deck.touching(path, Some(commit))
                {
                    if !changes.is_empty() {
                        message.push_str("\nChanges since then:");
                        listed = true;
                        for c in &changes {
                            let (op, path) = c.op_path();
                            let who = match &c.session {
                                Some(session) => {
                                    format!("{} (session {session})", c.author)
                                }
                                None => c.author.clone(),
                            };
                            message.push_str(&format!(
                                "\n- {op} {path} by {who} at {}",
                                iso_local(c.at * 1000)
                            ));
                        }
                    }
                    if let Ok(Some(old_text)) = deck.text_at(commit, &format!("{path}.md"))
                        && let Ok(Some(now_text)) = cards.current_text(public)
                    {
                        let old_view = card::view_of(&card::parse_card(path, &old_text));
                        let now_view = card::parse_card(path, &now_text);
                        let diff = rumu_cards::diff::unified(&old_view, &card::view_of(&now_view));
                        if !diff.trim().is_empty() {
                            message.push_str("\nDiff (seen → current):\n");
                            message.push_str(&diff);
                        }
                    }
                }
                let _ = listed;
                message.push_str(
                    "\nre-read the card and merge your edit; there is no automatic merge.",
                );
                message
            }
            _ => return None,
        };
        Some(ToolError::model(message))
    }
}

/// The `card.use` marker recording a tool read/write (the result itself is
/// the snapshot). Keyed by the card's deck and path; the commit is the CAS
/// base.
fn record_card_use(
    cx: &Cx,
    deck: &str,
    path: &str,
    rev: &str,
    view_rev: &str,
    commit: Option<&str>,
    op: CardOp,
) -> Effect {
    usage::card_use(
        deck,
        path,
        rev,
        view_rev,
        commit,
        op,
        cx.call().map(|c| c.id.as_str()),
    )
}

/// Warnings for the body links of a card just written at deck-local `path`:
/// relative links that name no card in its deck, and mount paths, which break
/// wherever the deck is mounted elsewhere. Empty when every link is fine.
fn link_warnings(deck: &rumu_cards::Deck, path: &str, body: &str) -> String {
    let mut broken = Vec::new();
    let mut mounted = Vec::new();
    for (href, link) in card::body_links(path, body) {
        match link {
            Ok(target) => {
                let exists = rumu_cards::valid_card_path(&target)
                    && matches!(deck.read(&target), Ok(Some(_)));
                if !exists && !broken.contains(&href) {
                    broken.push(href);
                }
            }
            Err(()) if !mounted.contains(&href) => mounted.push(href),
            Err(()) => {}
        }
    }
    let list = |hrefs: &[&str]| {
        hrefs
            .iter()
            .map(|h| format!("`{h}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut out = String::new();
    if !broken.is_empty() {
        out.push_str(&format!(
            "\nThese links name no card in this deck: {}.",
            list(&broken)
        ));
    }
    if !mounted.is_empty() {
        out.push_str(&format!(
            "\nThese links use a mount path, which differs wherever the deck is mounted: {}. \
             Link to a card in the same deck by its path relative to this card (`./x`, `../d/y`); \
             for a card in another deck, link to a link card in this deck.",
            list(&mounted)
        ));
    }
    out
}
