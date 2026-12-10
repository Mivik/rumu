//! The session's directives: the goal the user set (`/goal`), the mode it
//! works in (`/plan`) and the task list the model keeps (the `todo` tool).
//!
//! Covers: the goal and the task list reaching the system prompt, the plan
//! mode telling the model what it may not do, the `todo` tool recording the
//! list, and the directives surviving a restart.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rumu_core::{BranchId, SessionId, SessionMode, TodoList, TodoStatus, ToolCall};
use rumu_kernel::{Kernel, Llm, LlmError, LlmResponse, OnDelta};
use rumu_store::Store;
use serde_json::json;

/// An LLM that plays a script and remembers the system prompt and the tool
/// list of every call, so a test can see what the model was told.
struct Recorder {
    script: Mutex<VecDeque<LlmResponse>>,
    systems: Mutex<Vec<String>>,
    tools: Mutex<Vec<Vec<String>>>,
}

impl Recorder {
    fn new(script: Vec<LlmResponse>) -> Self {
        Self {
            script: Mutex::new(script.into()),
            systems: Mutex::new(vec![]),
            tools: Mutex::new(vec![]),
        }
    }

    /// The system prompt of the `n`th call (0-based).
    fn system(&self, n: usize) -> String {
        self.systems.lock().unwrap()[n].clone()
    }

    /// The tool names of the `n`th call (0-based).
    fn tools(&self, n: usize) -> Vec<String> {
        self.tools.lock().unwrap()[n].clone()
    }
}

#[async_trait]
impl Llm for Recorder {
    async fn complete(
        &self,
        _pick: rumu_core::ModelPick<'_>,
        system: &str,
        tools: &[rumu_core::ToolSpec],
        _nodes: &[rumu_core::Node],
        _on_delta: Option<OnDelta>,
    ) -> std::result::Result<LlmResponse, LlmError> {
        self.systems.lock().unwrap().push(system.to_owned());
        self.tools
            .lock()
            .unwrap()
            .push(tools.iter().map(|t| t.name.clone()).collect());
        Ok(self
            .script
            .lock()
            .unwrap()
            .pop_front()
            .expect("the script ran out"))
    }
}

/// A kernel over an in-memory store, with a session and its main line.
async fn setup(script: Vec<LlmResponse>) -> (Arc<Kernel>, Arc<Recorder>, SessionId, BranchId) {
    let store = Store::in_memory();
    let llm = Arc::new(Recorder::new(script));
    let kernel = Kernel::new(Arc::new(store), llm.clone(), vec![], Default::default()).unwrap();
    let (info, branch) = kernel.create_session("assistant".into()).await.unwrap();
    (kernel, llm, info.id.clone(), branch.id)
}

/// Drive one turn and wait for it to end.
async fn run(kernel: &Arc<Kernel>, branch: &BranchId, text: &str) {
    let mut rx = kernel.tap_pushes();
    kernel.prompt(branch, text).await.unwrap();
    while let Some(v) = rx.recv().await {
        let m = v["method"].as_str().unwrap_or_default();
        if m == "turn.done" || m == "turn.error" {
            return;
        }
    }
    panic!("the push stream ended before the turn finished");
}

/// The text of the tool result of the call `id`.
fn result_text(kernel: &Arc<Kernel>, branch: &BranchId, id: &str) -> String {
    let (nodes, _) = kernel.branch_path(branch).unwrap();
    nodes
        .iter()
        .find_map(|n| match &n.body {
            rumu_core::NodeBody::ToolResult {
                call_id, content, ..
            } if call_id == id => Some(content.text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// The goal reaches the model, and it stops reaching it once it is cleared.
#[tokio::test]
async fn the_goal_reaches_the_system_prompt() {
    let (kernel, llm, session, branch) =
        setup(vec![LlmResponse::text("ok"), LlmResponse::text("ok")]).await;

    kernel
        .set_goal(&session, Some("ship the parser".into()))
        .unwrap();
    run(&kernel, &branch, "go").await;
    let system = llm.system(0);
    assert!(system.contains("## Goal"), "the goal is missing: {system}");
    assert!(
        system.contains("ship the parser"),
        "the goal text is missing: {system}"
    );

    kernel.set_goal(&session, None).unwrap();
    run(&kernel, &branch, "go again").await;
    assert!(
        !llm.system(1).contains("## Goal"),
        "the goal is still there: {}",
        llm.system(1)
    );
}

/// The task list reaches the model, marked by its status.
#[tokio::test]
async fn the_task_list_reaches_the_system_prompt() {
    let (kernel, llm, session, branch) = setup(vec![
        LlmResponse::calls(vec![ToolCall::new(
            "c1",
            "todo",
            json!({"items": [
                {"content": "read the file", "status": "in_progress"},
                {"content": "write the fix", "status": "pending"},
            ]}),
        )]),
        LlmResponse::text("on it"),
    ])
    .await;

    run(&kernel, &branch, "start").await;

    // The model is offered the tool to write the list with.
    assert!(
        llm.tools(0).contains(&"todo".to_owned()),
        "the `todo` tool is missing: {:?}",
        llm.tools(0)
    );

    // The list is on the second call's prompt (the first call had none yet).
    let system = llm.system(1);
    assert!(
        system.contains("## Task list"),
        "the list is missing: {system}"
    );
    assert!(
        system.contains("[~] read the file"),
        "the marks are wrong: {system}"
    );
    assert!(
        system.contains("[ ] write the fix"),
        "the marks are wrong: {system}"
    );

    // And the kernel kept it: the session's own view of the branch.
    let dirs = kernel.directives(&session, Some(&branch));
    let list = dirs.todo.expect("the list was not kept");
    assert_eq!(list.items.len(), 2);
    assert_eq!(list.items[0].status, TodoStatus::InProgress);
}

/// The `todo` tool answers with the list it recorded, and the list is the
/// branch's own: a sub-agent's list never touches the main line's.
#[tokio::test]
async fn the_todo_tool_records_the_list() {
    let (kernel, _llm, session, branch) = setup(vec![
        LlmResponse::calls(vec![ToolCall::new(
            "c1",
            "todo",
            json!({"items": [{"content": "one thing", "status": "in_progress"}]}),
        )]),
        LlmResponse::text("done"),
    ])
    .await;

    run(&kernel, &branch, "start").await;

    let text = result_text(&kernel, &branch, "c1");
    assert!(
        text.contains("[~] one thing"),
        "the answer is wrong: {text}"
    );

    let dirs = kernel.directives(&session, Some(&branch));
    assert_eq!(dirs.todo.unwrap().items[0].content, "one thing");

    // Another branch of the same session has no list of its own.
    let other = BranchId::new();
    assert!(kernel.directives(&session, Some(&other)).todo.is_none());
}

/// A list nobody has work left in is dropped, so a finished checklist never
/// stands there: the next piece of work starts from a clean one.
#[tokio::test]
async fn a_finished_list_is_cleared() {
    let (kernel, llm, session, branch) = setup(vec![
        LlmResponse::calls(vec![ToolCall::new(
            "c1",
            "todo",
            json!({"items": [{"content": "one thing", "status": "in_progress"}]}),
        )]),
        LlmResponse::calls(vec![ToolCall::new(
            "c2",
            "todo",
            json!({"items": [{"content": "one thing", "status": "done"}]}),
        )]),
        LlmResponse::text("done"),
    ])
    .await;

    run(&kernel, &branch, "go").await;

    // The list was set up (c1) and finished (c2), and is gone.
    assert!(
        kernel.directives(&session, Some(&branch)).todo.is_none(),
        "a finished list should be cleared"
    );
    let text = result_text(&kernel, &branch, "c2");
    assert!(text.contains("cleared"), "the answer is wrong: {text}");
    // And it left the prompt with it.
    let system = llm.system(2);
    assert!(
        !system.contains("## Task list"),
        "the list is still in the prompt: {system}"
    );
}

/// An empty list clears the checklist too.
#[tokio::test]
async fn an_empty_list_is_cleared() {
    let (kernel, _llm, session, branch) = setup(vec![
        LlmResponse::calls(vec![ToolCall::new(
            "c1",
            "todo",
            json!({"items": [{"content": "one thing", "status": "pending"}]}),
        )]),
        LlmResponse::calls(vec![ToolCall::new("c2", "todo", json!({"items": []}))]),
        LlmResponse::text("done"),
    ])
    .await;

    run(&kernel, &branch, "go").await;

    assert!(kernel.directives(&session, Some(&branch)).todo.is_none());
    assert!(result_text(&kernel, &branch, "c2").contains("empty"));
}

/// Plan mode tells the model what it may not do, and the tools that would
/// change something refuse.
#[tokio::test]
async fn plan_mode_refuses_the_tools_that_change_something() {
    let (kernel, llm, session, branch) = setup(vec![
        LlmResponse::calls(vec![ToolCall::new("c1", "write", json!({"path": "a.txt"}))]),
        LlmResponse::text("planned"),
    ])
    .await;

    kernel.set_mode(&session, SessionMode::Plan).unwrap();
    run(&kernel, &branch, "write it").await;

    let system = llm.system(0);
    assert!(
        system.contains("## Plan mode"),
        "the plan mode is missing: {system}"
    );

    // `write` is not a plugin's tool here, so the plan-mode refusal is what
    // the model hears rather than "no plugin provides tool `write`".
    let text = result_text(&kernel, &branch, "c1");
    assert!(text.contains("plan mode"), "the refusal is wrong: {text}");
}

/// Leaving plan mode gives the tools back.
#[tokio::test]
async fn leaving_plan_mode_gives_the_tools_back() {
    let (kernel, llm, session, branch) = setup(vec![LlmResponse::text("ok")]).await;

    kernel.set_mode(&session, SessionMode::Plan).unwrap();
    kernel.set_mode(&session, SessionMode::Normal).unwrap();
    run(&kernel, &branch, "go").await;

    assert!(
        !llm.system(0).contains("## Plan mode"),
        "the mode is still on"
    );
    assert_eq!(kernel.directives(&session, None).mode, SessionMode::Normal);
}

/// The directives are kept beside the session, so a restart brings them back.
#[tokio::test]
async fn the_directives_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let sessions = dir.path().join("sessions");
    let seen = dir.path().join("seen.json");

    let store = Store::open(&sessions, &seen).unwrap();
    let llm = Arc::new(Recorder::new(vec![]));
    let kernel = Kernel::new(Arc::new(store), llm, vec![], Default::default()).unwrap();
    let (info, branch) = kernel.create_session("assistant".into()).await.unwrap();
    let session = info.id.clone();

    kernel.set_goal(&session, Some("keep me".into())).unwrap();
    kernel.set_mode(&session, SessionMode::Plan).unwrap();
    kernel.set_todo(&branch.id, TodoList::default()).ok();

    // A new store over the same directory: the journal has it all.
    let store = Store::open(&sessions, &seen).unwrap();
    let dirs = store
        .directives_of(&session)
        .unwrap()
        .expect("no directives");
    assert_eq!(dirs.goal.unwrap().text, "keep me");
    assert_eq!(dirs.mode, SessionMode::Plan);
}

/// A goal the user cleared is no goal: an empty text is not a goal.
#[tokio::test]
async fn an_empty_goal_is_no_goal() {
    let (kernel, _llm, session, _branch) = setup(vec![]).await;
    kernel.set_goal(&session, Some("   ".into())).unwrap();
    assert!(kernel.directives(&session, None).goal.is_none());
}
