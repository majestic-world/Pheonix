use super::{driver, events};
use crate::chat::{Event, Kind, PlanItem, Protocol, Wire, WorkState, WorkerUpdate, claude::Driver};
use async_channel::Receiver;
use serde_json::{Value, json};

struct Session { driver: Driver, io: Wire, rx: Receiver<Event> }

impl Session {
    fn new() -> Self {
        let (driver, io, rx) = driver();
        Self { driver, io, rx }
    }
    fn frame(&mut self, value: Value) { self.driver.frame(value, &mut self.io); }
    fn call(&mut self, id: &str, name: &str, input: Value) {
        self.frame(json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":id,"name":name,"input":input}]}}));
    }
    fn result(&mut self, id: &str, output: Value, error: bool) {
        self.frame(json!({"type":"user","tool_use_result":output,"message":{"content":[{
            "type":"tool_result","tool_use_id":id,"is_error":error,"content":"tool result"
        }]}}));
    }
    fn plans(&self) -> Vec<Vec<PlanItem>> {
        events(&self.rx).into_iter().filter_map(|e| match e { Event::Plan(p) => Some(p), _ => None }).collect()
    }
    fn workers(&self) -> Vec<WorkerUpdate> {
        events(&self.rx).into_iter().filter_map(|e| match e { Event::Worker(w) => Some(w), _ => None }).collect()
    }
}

fn row(title: &str, state: WorkState) -> PlanItem { PlanItem { title: title.into(), state } }

#[test]
fn todo_commit_uses_applied_parent_list_and_never_promotes_a_denied_update() {
    let mut s = Session::new();
    s.call("a", "TodoWrite", json!({"todos":[{"content":"proposed","status":"pending"}]}));
    let before = events(&s.rx);
    assert!(before.iter().all(|e| !matches!(e, Event::Plan(_))));
    assert!(before.iter().all(|e| !matches!(e, Event::Text { text, .. } if text.contains("proposed"))));
    s.result("a", json!({"newTodos":[{"content":"applied","status":"in_progress"}]}), false);
    assert_eq!(s.plans(), [vec![row("applied", WorkState::Running)]]);

    for identity in ["agent_id", "parent_tool_use_id"] {
        let mut child = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"child","name":"TodoWrite","input":{"todos":[]}}]}});
        child[identity] = json!("worker");
        s.frame(child);
        s.result("child", json!({"newTodos":[]}), false);
        assert!(s.plans().is_empty(), "child tools must not replace the parent plan");
    }
    s.call("b", "TodoWrite", json!({"todos":[]}));
    s.result("b", json!({"newTodos":[]}), true);
    let denied = events(&s.rx);
    assert!(denied.iter().any(|e| matches!(e, Event::Text { kind: Kind::Error, .. })));
    assert!(denied.iter().all(|e| !matches!(e, Event::Plan(_))));
    s.call("c", "TodoWrite", json!({"todos":[]}));
    s.result("c", Value::Null, false);
    assert_eq!(s.plans(), [Vec::<PlanItem>::new()]);
}

#[test]
fn task_mutations_use_result_ids_and_statuses_and_survive_between_turns() {
    let mut s = Session::new();
    s.call("a", "TaskList", json!({}));
    s.result("a", json!({"tasks":[{"id":"41","subject":"first","status":"in_progress"}]}), false);
    s.call("b", "TaskCreate", json!({"subject":"proposed"}));
    s.result("b", json!({"task":{"id":"42","subject":"persisted"}}), false);
    let first = row("first", WorkState::Running);
    let second = row("persisted", WorkState::Pending);
    assert_eq!(s.plans(), [vec![first.clone()], vec![first.clone(), second.clone()]]);
    s.frame(json!({"type":"result","subtype":"success"}));

    s.call("c", "TaskUpdate", json!({"taskId":"42","status":"completed"}));
    s.result("c", json!({"taskId":"42","success":false,"updatedFields":[],"error":"locked"}), false);
    assert!(s.plans().is_empty());
    s.call("d", "TaskUpdate", json!({"taskId":"42","status":"completed"}));
    s.result("d", json!({"taskId":"42","success":true,"updatedFields":["status"],"statusChange":{"from":"pending","to":"in_progress"}}), false);
    assert_eq!(s.plans(), [vec![first.clone(), row("persisted", WorkState::Running)]]);
    s.call("e", "TaskGet", json!({"taskId":"42"}));
    s.result("e", json!({"task":{"id":"42","subject":"renamed","status":"completed"}}), false);
    assert_eq!(s.plans(), [vec![first.clone(), row("renamed", WorkState::Done)]]);
    s.call("f", "TaskUpdate", json!({"taskId":"42","status":"deleted"}));
    s.result("f", json!({"taskId":"42","success":true,"updatedFields":["deleted"]}), false);
    assert_eq!(s.plans(), [vec![first]]);
    s.call("g", "TaskList", json!({}));
    s.result("g", json!({"tasks":[]}), false);
    assert_eq!(s.plans(), [Vec::<PlanItem>::new()]);
}

#[test]
fn background_launch_and_notifications_share_one_task_id_without_claiming_early_completion() {
    let mut s = Session::new();
    s.call("tool", "Agent", json!({"name":"reviewer","description":"Check parser"}));
    s.frame(json!({"type":"system","subtype":"task_started","task_id":"agent","tool_use_id":"tool","task_type":"local_agent","run_id":"1"}));
    s.result("tool", json!({"agentId":"agent","status":"async_launched"}), false);
    s.frame(json!({"type":"system","subtype":"task_progress","task_id":"agent","summary":"Reading tests"}));
    s.frame(json!({"type":"result","subtype":"success"}));
    s.frame(json!({"type":"system","subtype":"task_notification","task_id":"agent","run_id":"1","status":"stopped","summary":"Interrupted"}));
    let rows = s.workers();
    assert!(rows.iter().all(|w| w.id == "agent" && w.state != WorkState::Done));
    assert!(rows.iter().any(|w| w.name.as_deref() == Some("reviewer") && w.state == WorkState::Running));
    assert!(rows.iter().any(|w| w.detail.as_deref() == Some("Reading tests")));
    assert_eq!(rows.last().unwrap().state, WorkState::Cancelled);

    s.frame(json!({"type":"system","subtype":"task_started","task_id":"agent","run_id":"2","task_type":"local_agent"}));
    s.frame(json!({"type":"system","subtype":"task_notification","task_id":"agent","run_id":"1","status":"completed"}));
    s.frame(json!({"type":"system","subtype":"task_updated","task_id":"agent","run_id":"2","patch":{"status":"failed","error":"Limit"}}));
    s.frame(json!({"type":"system","subtype":"task_progress","task_id":"agent","run_id":"2"}));
    let rows = s.workers();
    assert_eq!(rows.iter().map(|w| w.state).collect::<Vec<_>>(), [WorkState::Running, WorkState::Failed]);
    assert_eq!(rows[1].detail.as_deref(), Some("Limit"));
}

#[test]
fn standalone_agent_results_are_typed_and_other_background_work_is_not_an_agent() {
    let mut s = Session::new();
    s.call("agent-tool", "Task", json!({"subagent_type":"Explore"}));
    s.result("agent-tool", json!({"agentId":"child","status":"completed"}), false);
    s.call("denied", "Agent", json!({}));
    s.result("denied", Value::Null, true);
    s.frame(json!({"type":"system","subtype":"task_started","task_type":"local_bash","task_id":"shell","description":"Run tests"}));
    s.frame(json!({"type":"system","subtype":"task_progress","task_id":"shell","description":"Compiling"}));
    s.frame(json!({"type":"system","subtype":"task_notification","task_id":"shell","status":"completed","summary":"Compiled"}));
    let log = events(&s.rx);
    assert!(log.iter().any(|e| matches!(e, Event::Text { text, .. } if text == "Compiled")));
    let workers: Vec<_> = log.iter().filter_map(|e| match e { Event::Worker(w) => Some((w.id.as_str(), w.state)), _ => None }).collect();
    assert_eq!(workers, [("child", WorkState::Done), ("denied", WorkState::Failed)]);
}

#[test]
fn background_snapshot_does_not_invent_a_success_when_an_agent_disappears() {
    let mut s = Session::new();
    s.frame(json!({"type":"system","subtype":"background_tasks_changed","tasks":[
        {"task_type":"local_agent","task_id":"main","subagent_type":"main-session"},
        {"task_type":"local_agent","task_id":"agent","subagent_type":"Explore"},
        {"task_type":"local_workflow","task_id":"workflow"}]}));
    s.frame(json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}));
    let rows = s.workers();
    assert_eq!(rows.iter().map(|w| (w.id.as_str(), w.state)).collect::<Vec<_>>(),
        [("agent", WorkState::Running), ("agent", WorkState::Unknown)]);
}

#[test]
fn start_before_tool_block_still_routes_a_failed_launch_to_the_real_agent() {
    let mut s = Session::new();
    s.frame(json!({"type":"system","subtype":"task_started","task_type":"local_agent","task_id":"agent","tool_use_id":"tool"}));
    s.call("tool", "Agent", json!({"description":"Check fixtures"}));
    s.result("tool", Value::Null, true);
    let rows = s.workers();
    assert_eq!(rows.iter().map(|w| (w.id.as_str(), w.state)).collect::<Vec<_>>(),
        [("agent", WorkState::Running), ("agent", WorkState::Failed)]);
}

#[test]
fn a_batched_result_cannot_commit_one_tools_structured_output_to_another_tools_plan() {
    let mut s = Session::new();
    s.call("todo", "TodoWrite", json!({"todos":[]}));
    s.call("list", "TaskList", json!({}));
    s.frame(json!({"type":"user","tool_use_result":{"tasks":[]},"message":{"content":[
        {"type":"tool_result","tool_use_id":"todo","content":"Result"},
        {"type":"tool_result","tool_use_id":"list","content":"Result"}
    ]}}));
    assert!(s.plans().is_empty());
}
