use std::collections::HashMap;

use serde_json::Value;

use crate::chat::{Event, Wire, WorkState, WorkerUpdate};

use super::field;

#[derive(Default)]
pub(super) struct Workers {
    calls: HashMap<String, Launch>,
    rows: HashMap<String, Row>,
}

#[derive(Default)]
struct Launch {
    task: Option<String>,
    run: Option<String>,
    name: Option<String>,
    detail: Option<String>,
}

struct Row {
    state: WorkState,
    run: Option<String>,
    background: Background,
}

enum Background { Absent, Previous, Seen }

impl Workers {
    // A tool_use is a request, not a launched agent. Wait for the SDK's task or
    // agent ID before publishing: one worker must not get both tool- and task-ID rows.
    pub(super) fn call(&mut self, block: &Value) {
        if !matches!(field(block, "name"), Some("Agent" | "Task")) { return; }
        let Some(id) = field(block, "id") else { return };
        let launch = self.calls.entry(id.to_owned()).or_default();
        let input = &block["input"];
        launch.name = field(input, "name").or_else(|| field(input, "subagent_type")).map(str::to_owned);
        launch.detail = field(input, "description").map(str::to_owned);
    }

    pub(super) fn result(&mut self, block: &Value, output: &Value, io: &mut Wire) {
        let Some(tool) = field(block, "tool_use_id") else { return };
        let Some(call) = self.calls.remove(tool) else { return };
        let id = call.task.as_deref().or_else(|| field(output, "agentId"))
            .or_else(|| field(output, "taskId")).unwrap_or(tool);
        let state = if block["is_error"] == true {
            WorkState::Failed
        } else {
            match field(output, "status") {
                Some("completed") => WorkState::Done,
                Some("async_launched" | "remote_launched") => WorkState::Running,
                _ if self.rows.contains_key(id) => return,
                _ => WorkState::Unknown, // e.g. a legacy text-only tool_result
            }
        };
        // The return speaks for the originating invocation, never for a newer run
        // of the same agent, nor in place of an explicit SDK terminal notification.
        if self.rows.get(id).is_some_and(|row| terminal(row.state)) {
            return;
        }
        update(&mut self.rows, id, call.run.as_deref(), Some(state),
            call.name.as_deref().or_else(|| field(output, "agentType")),
            field(output, "description").or(call.detail.as_deref()), io);
    }

    pub(super) fn assistant(&mut self, frame: &Value, io: &mut Wire) {
        let Some(id) = field(frame, "agent_id") else { return };
        let call = field(frame, "parent_tool_use_id").and_then(|tool| self.calls.get_mut(tool));
        // Publish once for older producers that only identify a subagent on its
        // forwarded assistant frames; subsequent text blocks are not progress events.
        let known = self.rows.contains_key(id);
        if let Some(call) = call {
            if call.task.as_deref() != Some(id) { call.task = Some(id.into()); }
        }
        if !known {
            update(&mut self.rows, id, None, Some(WorkState::Running), field(frame, "subagent_type"),
                field(frame, "task_description"), io);
        }
    }

    pub(super) fn system(&mut self, frame: &Value, io: &mut Wire) -> bool {
        let subtype = field(frame, "subtype");
        if subtype == Some("background_tasks_changed") {
            self.background_set(frame, io);
            return true;
        }
        if !matches!(subtype, Some("task_started" | "task_progress" | "task_notification" | "task_updated")) {
            return false;
        }
        let Some(id) = field(frame, "task_id") else { return false };
        let name = field(frame, "subagent_type");
        if name == Some("main-session") || frame["ambient"] == true || frame["skip_transcript"] == true { return false; }
        let tool = field(frame, "tool_use_id");
        let known_call = tool.is_some_and(|id| self.calls.contains_key(id));
        match field(frame, "task_type") {
            Some("local_agent") => {}
            // Remote Workflow and Agent launches share this type. Require an
            // independently identified Agent invocation, not just its task_type.
            Some("remote_agent") if known_call || self.rows.contains_key(id) => {}
            // Never treat a shell/monitor/workflow as an agent, including when it
            // was started by an agent (parent_task_id is not a worker identity).
            Some(_) => return false,
            None if !known_call && name.is_none() && !self.rows.contains_key(id) => return false,
            None => {}
        }
        let (mut name, mut detail) = (name, field(frame, "summary").or_else(|| field(frame, "description")));
        let state = match subtype {
            Some("task_started" | "task_progress") => Some(WorkState::Running),
            Some("task_notification") => Some(field(frame, "status").map_or(WorkState::Unknown, status)),
            Some("task_updated") => {
                let patch = &frame["patch"];
                detail = field(patch, "error").or_else(|| field(patch, "description"));
                field(patch, "status").map(status)
            }
            _ => unreachable!(),
        };
        // A start can precede the finalized tool_use block. Keep that explicit
        // binding even when the originating call has not arrived yet.
        let call = tool.and_then(|tool| if subtype == Some("task_started") && !known_call {
            Some(self.calls.entry(tool.into()).or_default())
        } else {
            self.calls.get_mut(tool)
        });
        if let Some(call) = call {
            if call.task.as_deref() != Some(id) { call.task = Some(id.into()); }
            if let Some(run) = field(frame, "run_id") && call.run.as_deref() != Some(run) {
                call.run = Some(run.into());
            }
            name = call.name.as_deref().or(name);
            detail = detail.or(call.detail.as_deref());
        }
        update(&mut self.rows, id, field(frame, "run_id"), state, name, detail, io);
        true
    }

    fn background_set(&mut self, frame: &Value, io: &mut Wire) {
        let Some(tasks) = frame["tasks"].as_array() else { return };
        // The set is a level signal. An unexplained disappearance is not a success.
        for task in tasks {
            let Some(id) = field(task, "task_id") else { continue };
            if task["task_type"] != "local_agent" || task["subagent_type"] == "main-session" || task["ambient"] == true {
                continue;
            }
            update(&mut self.rows, id, field(task, "run_id"), Some(WorkState::Running),
                field(task, "subagent_type"), field(task, "description"), io);
            if let Some(row) = self.rows.get_mut(id) { row.background = Background::Seen; }
        }
        for (id, row) in &mut self.rows {
            row.background = match row.background {
                Background::Seen => Background::Previous,
                Background::Previous if row.state == WorkState::Running => {
                    row.state = WorkState::Unknown;
                    io.emit(Event::Worker(WorkerUpdate { id: id.clone(), name: None, detail: None, state: row.state }));
                    Background::Absent
                }
                _ => Background::Absent,
            };
        }
    }
}

fn update(rows: &mut HashMap<String, Row>, id: &str, run: Option<&str>, state: Option<WorkState>, name: Option<&str>, detail: Option<&str>, io: &mut Wire) {
    let row = match rows.get_mut(id) {
        Some(row) => row,
        None => rows.entry(id.into()).or_insert(Row { state: WorkState::Unknown, run: None, background: Background::Absent }),
    };
    let newer = run.zip(row.run.as_deref()).is_some_and(|(next, last)| next > last);
    if run.zip(row.run.as_deref()).is_some_and(|(next, last)| next < last) { return; }
    if let Some(run) = run && row.run.as_deref() != Some(run) { row.run = Some(run.into()); }
    if let Some(state) = state {
        if !newer && terminal(row.state) && !terminal(state) { return; }
        row.state = state;
    }
    io.emit(Event::Worker(WorkerUpdate { id: id.into(), name: name.map(str::to_owned), detail: detail.map(str::to_owned), state: row.state }));
}

fn terminal(state: WorkState) -> bool {
    matches!(state, WorkState::Done | WorkState::Failed | WorkState::Cancelled)
}

fn status(value: &str) -> WorkState {
    match value {
        "pending" => WorkState::Pending,
        "running" => WorkState::Running,
        "completed" => WorkState::Done,
        "failed" => WorkState::Failed,
        "killed" | "stopped" => WorkState::Cancelled,
        _ => WorkState::Unknown,
    }
}
