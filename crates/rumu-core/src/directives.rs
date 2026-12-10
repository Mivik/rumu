//! What a session is set to do: the goal the user gave it (`/goal`), the
//! mode it works in (`/plan`), and the task list the model keeps (the `todo`
//! tool).
//!
//! The goal and the mode belong to the session; the task list belongs to the
//! branch that wrote it, so a sub-agent's list never overwrites the main
//! line's.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{BranchId, Structured, Timestamp};

/// The tag the task list travels under: on a `todo` tool result, and in the
/// web's own reads of it.
pub const TODO_TAG: &str = "session.todo";

/// What the session is trying to achieve, set by the user with `/goal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct Goal {
    /// The goal, in the user's own words.
    pub text: String,
    /// When it was set (ms since the epoch).
    pub set_at: Timestamp,
}

/// How the session works.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SessionMode {
    /// Act as usual.
    #[default]
    Normal,
    /// Work out a plan and propose it; change nothing until the user leaves
    /// the mode.
    Plan,
}

impl SessionMode {
    /// The mode's name on the wire (`normal`, `plan`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Plan => "plan",
        }
    }

    /// The mode a name stands for; `None` for a name that is neither.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "normal" => Some(Self::Normal),
            "plan" => Some(Self::Plan),
            _ => None,
        }
    }
}

/// Where one item of the task list stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TodoStatus {
    /// Not started.
    Pending,
    /// Being worked on.
    InProgress,
    /// Finished.
    Done,
}

impl TodoStatus {
    /// The status's name on the wire.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Done => "done",
        }
    }

    /// The status a name stands for; `None` for a name that is neither.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

/// One item of the model's task list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct TodoItem {
    /// What the item is (an imperative phrase, one line).
    pub content: String,
    pub status: TodoStatus,
}

/// The model's task list for a branch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct TodoList {
    pub items: Vec<TodoItem>,
}

impl Structured for TodoList {
    const TAG: &'static str = TODO_TAG;
    const V: u32 = 1;
}

impl TodoList {
    /// Nothing is left to do: every item is done. An empty list is not one
    /// of these — it has nothing to finish, and is dropped on its own.
    pub fn all_done(&self) -> bool {
        !self.items.is_empty() && self.items.iter().all(|i| i.status == TodoStatus::Done)
    }

    /// Nothing for the checklist to show: no items, or nothing left to do.
    /// Such a list is not kept (see [`SessionDirectives::view`]).
    pub fn is_spent(&self) -> bool {
        self.items.is_empty() || self.all_done()
    }

    /// The items that are done, and the ones that are not.
    pub fn counts(&self) -> (usize, usize) {
        let done = self
            .items
            .iter()
            .filter(|i| i.status == TodoStatus::Done)
            .count();
        (done, self.items.len())
    }

    /// The list as the model reads it: one line per item, marked by its
    /// status.
    pub fn to_prompt(&self) -> String {
        self.items
            .iter()
            .map(|i| {
                let mark = match i.status {
                    TodoStatus::Pending => "[ ]",
                    TodoStatus::InProgress => "[~]",
                    TodoStatus::Done => "[x]",
                };
                format!("{mark} {}", i.content)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Everything set for a session: the goal and the mode (the session's) and
/// the task list (the branch's).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct Directives {
    /// The goal the user set, if any.
    pub goal: Option<Goal>,
    /// The mode the session works in.
    pub mode: SessionMode,
    /// The task list of the branch asked about.
    pub todo: Option<TodoList>,
}

/// What a session is set to do, kept beside the session in the store: the
/// goal and the mode (the session's) and the task list of every branch that
/// wrote one.
///
/// This is the shape on disk; the wire carries one branch's view of it
/// ([`Directives`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDirectives {
    /// The goal the user set, if any.
    #[serde(default)]
    pub goal: Option<Goal>,
    /// The mode the session works in.
    #[serde(default)]
    pub mode: SessionMode,
    /// The task list of each branch that has one.
    #[serde(default)]
    pub todos: BTreeMap<BranchId, TodoList>,
}

impl SessionDirectives {
    /// The view of these directives for `branch`: the session's goal and
    /// mode, and the branch's own task list.
    pub fn view(&self, branch: Option<&BranchId>) -> Directives {
        Directives {
            goal: self.goal.clone(),
            mode: self.mode,
            todo: branch
                .and_then(|b| self.todos.get(b))
                .filter(|list| !list.is_spent())
                .cloned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_round_trip_by_name() {
        assert_eq!(SessionMode::parse("plan"), Some(SessionMode::Plan));
        assert_eq!(SessionMode::parse("normal"), Some(SessionMode::Normal));
        assert_eq!(SessionMode::parse("paused"), None);
        assert_eq!(SessionMode::Plan.as_str(), "plan");
        assert_eq!(SessionMode::default(), SessionMode::Normal);
    }

    #[test]
    fn statuses_round_trip_by_name() {
        assert_eq!(
            TodoStatus::parse("in_progress"),
            Some(TodoStatus::InProgress)
        );
        assert_eq!(TodoStatus::parse("doing"), None);
    }

    #[test]
    fn a_branch_sees_its_own_list_only() {
        let main = BranchId::new();
        let other = BranchId::new();
        let mut dirs = SessionDirectives {
            goal: Some(Goal {
                text: "ship it".into(),
                set_at: 7,
            }),
            mode: SessionMode::Plan,
            ..Default::default()
        };
        dirs.todos.insert(
            main.clone(),
            TodoList {
                items: vec![TodoItem {
                    content: "a".into(),
                    status: TodoStatus::Pending,
                }],
            },
        );
        let seen = dirs.view(Some(&main));
        assert_eq!(seen.goal.as_ref().unwrap().text, "ship it");
        assert_eq!(seen.mode, SessionMode::Plan);
        assert_eq!(seen.todo.as_ref().unwrap().items.len(), 1);
        assert!(dirs.view(Some(&other)).todo.is_none());
        assert!(dirs.view(None).todo.is_none());
    }

    #[test]
    fn a_finished_list_is_spent() {
        let done = |status| TodoList {
            items: vec![TodoItem {
                content: "x".into(),
                status,
            }],
        };
        assert!(done(TodoStatus::Done).all_done());
        assert!(!done(TodoStatus::InProgress).all_done());
        assert!(TodoList::default().is_spent(), "an empty list is spent");
        assert!(done(TodoStatus::Done).is_spent());
        assert!(!done(TodoStatus::Pending).is_spent());
    }

    #[test]
    fn a_spent_list_is_not_in_the_view() {
        let branch = BranchId::new();
        let mut dirs = SessionDirectives::default();
        dirs.todos.insert(
            branch.clone(),
            TodoList {
                items: vec![TodoItem {
                    content: "done".into(),
                    status: TodoStatus::Done,
                }],
            },
        );
        assert!(dirs.view(Some(&branch)).todo.is_none());
    }

    #[test]
    fn the_prompt_marks_each_status() {
        let list = TodoList {
            items: vec![
                TodoItem {
                    content: "read it".into(),
                    status: TodoStatus::Pending,
                },
                TodoItem {
                    content: "fix it".into(),
                    status: TodoStatus::InProgress,
                },
                TodoItem {
                    content: "done".into(),
                    status: TodoStatus::Done,
                },
            ],
        };
        assert_eq!(list.to_prompt(), "[ ] read it\n[~] fix it\n[x] done");
        assert_eq!(list.counts(), (1, 3));
    }
}
