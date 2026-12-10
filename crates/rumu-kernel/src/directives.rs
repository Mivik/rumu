//! What a session is set to do: the goal the user gave it (`/goal`), the
//! mode it works in (`/plan`), and the task list the model keeps (the `todo`
//! tool).
//!
//! The goal and the mode belong to the session; the task list belongs to the
//! branch that wrote it, so a sub-agent's list never overwrites the main
//! line's. All three live in the session's journal, so a restart brings them
//! back; the kernel keeps the live table beside it.

use rumu_core::{
    BranchId, Directives, Goal, SessionDirectives, SessionId, SessionMode, TodoItem, TodoList,
    TodoStatus, now,
};
use serde_json::{Value, json};

use crate::{Kernel, Result};

/// The tools that change something, and are refused while the session is in
/// plan mode: the workspace plugin's own mutating tools. A plan is a proposal,
/// so the plan mode must not quietly become the doing.
pub const PLAN_MODE_DENIED_TOOLS: &[&str] = &["write", "edit", "delete"];

/// What the plan mode tells the model, appended to the system prompt.
const PLAN_MODE_PROMPT: &str = "\
The user put this session in plan mode. Work out what to do and say it out: read \
the files and run the commands you need to know the answer, but change nothing. No \
file writes, no edits, no deletes: those are refused while you are in plan mode. \
End with a plan the user can agree to; they leave plan mode (`/plan`) before any of \
it happens.";

/// The kernel's side of a session's directives.
impl Kernel {
    /// What the session is set to do, as `branch` sees it: the session's goal
    /// and mode, and that branch's own task list.
    pub fn directives(&self, session: &SessionId, branch: Option<&BranchId>) -> Directives {
        self.session_directives(session).view(branch)
    }

    /// The session's directives, from the live table, or from the journal the
    /// first time they are asked for.
    fn session_directives(&self, session: &SessionId) -> SessionDirectives {
        let inner = self.inner.lock().unwrap();
        if let Some(dirs) = inner.directives.get(session) {
            return dirs.clone();
        }
        drop(inner);
        let dirs = self
            .store
            .directives_of(session)
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut inner = self.inner.lock().unwrap();
        inner
            .directives
            .entry(session.clone())
            .or_insert_with(|| dirs.clone())
            .clone()
    }

    /// Set the session's goal, or clear it with `None`. Returns the new
    /// directives.
    pub fn set_goal(&self, session: &SessionId, goal: Option<String>) -> Result<Directives> {
        let mut dirs = self.session_directives(session);
        dirs.goal = goal
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
            .map(|text| Goal {
                text,
                set_at: now(),
            });
        self.save_directives(session, dirs, None)
    }

    /// Set the mode the session works in. Returns the new directives.
    pub fn set_mode(&self, session: &SessionId, mode: SessionMode) -> Result<Directives> {
        let mut dirs = self.session_directives(session);
        if dirs.mode == mode {
            return Ok(dirs.view(None));
        }
        dirs.mode = mode;
        self.save_directives(session, dirs, None)
    }

    /// Record the task list of `branch` (the `todo` tool). Returns the new
    /// directives, as that branch sees them.
    ///
    /// A list with nothing left to do is no list: it is dropped, so the next
    /// piece of work starts from a clean one instead of leaving a finished
    /// checklist standing.
    pub fn set_todo(&self, branch: &BranchId, list: TodoList) -> Result<Directives> {
        let session = self.session_of(branch)?;
        let mut dirs = self.session_directives(&session);
        if list.is_spent() {
            dirs.todos.remove(branch);
        } else {
            dirs.todos.insert(branch.clone(), list);
        }
        let view = self.save_directives(&session, dirs, Some(branch.clone()))?;
        Ok(view)
    }

    /// Write the directives to the journal and the live table, and tell the
    /// clients. `branch` is the branch whose task list changed, if any.
    fn save_directives(
        &self,
        session: &SessionId,
        dirs: SessionDirectives,
        branch: Option<BranchId>,
    ) -> Result<Directives> {
        self.store.append_directives(session, &dirs)?;
        {
            let mut inner = self.inner.lock().unwrap();
            inner.directives.insert(session.clone(), dirs.clone());
        }
        let view = dirs.view(branch.as_ref());
        self.push(
            "session.directives",
            json!({
                "session": session,
                "branch": branch,
                "goal": view.goal,
                "mode": view.mode,
                "todo": view.todo,
            }),
        );
        Ok(view)
    }

    /// The system prompt for a turn on `branch`: the frozen one, plus what
    /// the session is set to do.
    pub(crate) fn system_for(&self, session: &SessionId, branch: &BranchId, base: &str) -> String {
        let dirs = self.session_directives(session);
        let mut system = base.to_owned();
        if let Some(goal) = &dirs.goal {
            system.push_str("\n\n## Goal\n\n");
            system.push_str(&goal.text);
        }
        if let Some(list) = dirs.todos.get(branch)
            && !list.items.is_empty()
        {
            system.push_str("\n\n## Task list\n\n");
            system.push_str(&list.to_prompt());
            system.push_str(
                "\n\nKeep this list current with `todo`: it is what the user watches \
to see where you are.",
            );
        }
        if dirs.mode == SessionMode::Plan {
            system.push_str("\n\n## Plan mode\n\n");
            system.push_str(PLAN_MODE_PROMPT);
        }
        system
    }

    /// Is the session in plan mode? The tools that change something ask.
    pub(crate) fn is_planning(&self, session: &SessionId) -> bool {
        self.session_directives(session).mode == SessionMode::Plan
    }
}

/// The list a `todo` call carries: the whole list, every time.
pub(crate) fn todo_from_args(args: &Value) -> std::result::Result<TodoList, String> {
    let items = args
        .get("items")
        .and_then(Value::as_array)
        .ok_or("todo: `items` must be an array")?;
    let mut list = Vec::with_capacity(items.len());
    for item in items {
        let content = item
            .get("content")
            .and_then(Value::as_str)
            .ok_or("todo: every item needs a `content`")?
            .trim()
            .to_owned();
        if content.is_empty() {
            return Err("todo: an item's `content` must not be empty".into());
        }
        let status = match item.get("status").and_then(Value::as_str) {
            Some(s) => TodoStatus::parse(s).ok_or_else(|| {
                format!("todo: `{s}` is not a status (pending, in_progress, done)")
            })?,
            None => TodoStatus::Pending,
        };
        list.push(TodoItem { content, status });
    }
    Ok(TodoList { items: list })
}

/// The `todo` tool: the model's own task list for the branch it works on.
pub fn todo_tool() -> rumu_core::ToolSpec {
    rumu_core::ToolSpec {
        name: "todo".into(),
        description: "Keep the task list for this session, so the user can see where you are. \
Send the whole list every time, not only what changed: the list you send replaces the one \
before. Use it when the work has three or more steps; mark an item `in_progress` while you \
work on it and `done` when it is done. The list is dropped once every item is done, so it \
never stands there finished. Do not use it for a single step; just do the work."
            .into(),
        schema: json!({
            "type": "object",
            "properties": {
                "items": {
                    "type": "array",
                    "description": "The whole task list, in order.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "content": {
                                "type": "string",
                                "description": "What the item is (an imperative phrase, one line)."
                            },
                            "status": {
                                "type": "string",
                                "enum": ["pending", "in_progress", "done"],
                                "description": "Where the item stands."
                            }
                        },
                        "required": ["content", "status"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["items"],
            "additionalProperties": false
        }),
        background: false,
        output_schema: None,
        parallel: false,
    }
}

/// What a plan-mode refusal says: the model may not change anything while
/// the session is in plan mode.
pub(crate) fn plan_mode_refusal(tool: &str) -> String {
    format!(
        "`{tool}` is refused in plan mode: plan first, and the user leaves plan mode \
(`/plan`) before anything changes"
    )
}
