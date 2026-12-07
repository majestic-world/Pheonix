//! Provider-specific structured data supplementing ACP's portable `plan` update.
use super::{Agent, Event, PlanItem, Wire, WorkState, WorkerUpdate};
use serde_json::Value;
use std::collections::HashMap;

fn text<'a>(row: &'a Value, field: &str) -> Option<&'a str> {
    row[field].as_str().filter(|s| !s.trim().is_empty())
}

fn state(status: Option<&str>) -> WorkState {
    match status {
        Some("created" | "pending" | "queued") => WorkState::Pending,
        Some("running" | "in_progress") => WorkState::Running,
        Some("completed") => WorkState::Done,
        Some("failed") => WorkState::Failed,
        Some("abandoned" | "aborted" | "cancelled" | "interrupted") => WorkState::Cancelled,
        _ => WorkState::Unknown,
    }
}

fn plan_item(row: &Value) -> Option<PlanItem> {
    Some(PlanItem { title: text(row, "content")?.into(), state: state(text(row, "status")) })
}

#[derive(Default)]
pub(super) struct Tracker {
    calls: HashMap<String, Call>,
    // The requested name can be absent or changed by OMP's allocator. A wait or
    // proc snapshot refers to the real agent ID, not the spawning call's batch slot.
    omp_slots: HashMap<String, OmpRow>,
    // OMP sends the detailed snapshot, then immediately sends a flattened ACP mirror
    // with no phase names and even maps abandoned -> completed.
    omp_mirror: Option<Vec<PlanItem>>,
    // OpenCode's lifecycle is authoritative over a (possibly late) spawn acknowledgement.
    children: HashMap<String, WorkState>,
}

struct OmpRow {
    key: String,
    state: WorkState,
    detail: Option<String>,
}

enum Call {
    OmpTodo,
    OmpTask { background: bool, turn: u64, slots: HashMap<u64, Slot> },
    OmpWait,
    OmpProc,
    OpenCodeTodo,
    OpenCodeTask { agent: Option<String>, detail: Option<String> },
}

enum Slot { Requested, Resolved }

// A terminal spawning call tells us about unallocated slots, not confirmed children.
fn close_requested(turn: u64, call: &str, slots: &mut HashMap<u64, Slot>, state: WorkState, io: &mut Wire) {
    for (index, slot) in slots {
        if matches!(slot, Slot::Requested) {
            *slot = Slot::Resolved;
            io.emit(Event::Worker(WorkerUpdate {
                id: format!("omp:{turn}:{call}:{index}"), name: None, detail: None, state,
            }));
        }
    }
}

impl Tracker {
    pub(super) fn end_turn(&mut self, unresolved: WorkState, io: &mut Wire) {
        self.calls.retain(|id, call| {
            if let Call::OmpTask { background, turn, slots } = call {
                if *background { return true; }
                close_requested(*turn, id, slots, unresolved, io);
            }
            false
        });
        self.omp_mirror = None;
    }

    pub(super) fn plan(&mut self, entries: &[Value], io: &mut Wire) {
        let plan: Vec<_> = entries.iter().filter_map(plan_item).collect();
        if self.omp_mirror.take().as_ref() != Some(&plan) {
            io.emit(Event::Plan(plan));
        }
    }

    pub(super) fn tool(&mut self, agent: Agent, turn: u64, id: &str, frame: &Value, io: &mut Wire) {
        let input = &frame["rawInput"];
        if let Some(name) = text(frame, "name")
            && (frame["sessionUpdate"] == "tool_call" || !self.calls.contains_key(id))
        {
            let call = match (agent, name) {
                (Agent::Omp, "todo") => Call::OmpTodo,
                (Agent::Omp, "task") => Call::OmpTask { background: false, turn, slots: HashMap::new() },
                (Agent::Omp, "wait") => Call::OmpWait,
                (Agent::Omp, "read" | "write") if text(input, "path").is_some_and(|p| p.starts_with("proc://")) => Call::OmpProc,
                (Agent::OpenCode, "todowrite") => Call::OpenCodeTodo,
                (Agent::OpenCode, "subagent" | "task") => Call::OpenCodeTask { agent: None, detail: None },
                _ => { self.calls.remove(id); return; }
            };
            self.calls.insert(id.into(), call);
        }
        let output = &frame["rawOutput"];
        let details = &output["details"];
        let metadata = &output["metadata"];
        match self.calls.get_mut(id) {
            Some(Call::OmpTodo) => {
                let Some(phases) = details["phases"].as_array() else { return };
                let mut rich = Vec::new();
                let mut mirror = Vec::new();
                for phase in phases {
                    for mut item in phase["tasks"].as_array().into_iter().flatten().filter_map(plan_item) {
                        mirror.push(PlanItem { title: item.title.clone(), state: match item.state {
                            WorkState::Cancelled => WorkState::Done,
                            WorkState::Unknown => WorkState::Pending,
                            other => other,
                        }});
                        if let Some(name) = text(phase, "name") {
                            item.title = format!("{name} · {}", item.title);
                        }
                        rich.push(item);
                    }
                }
                // Error results still carry the actual, unchanged phases. Only success
                // is followed by the provider's lossy mirror.
                self.omp_mirror = (frame["status"] == "completed" && output["isError"] != true).then_some(mirror);
                io.emit(Event::Plan(rich));
            }
            Some(Call::OmpTask { background, turn, slots }) => {
                if let Some(tasks) = input["tasks"].as_array() {
                    for (index, task) in tasks.iter().enumerate() {
                        requested(*turn, id, index as u64, task, slots, io);
                    }
                } else {
                    requested(*turn, id, 0, input, slots, io);
                }
                if let Some(s) = text(&details["async"], "state") {
                    *background = matches!(s, "running" | "pending" | "queued");
                }
                // A result may accompany the last (stale) progress observation. Apply
                // results last. Never apply the spawning tool's status to its children.
                for (field, result) in [("progress", false), ("results", true)] {
                    for row in details[field].as_array().into_iter().flatten() {
                        let Some(real_id) = text(row, "id") else { continue };
                        let slot = row["index"].as_u64().map(|index| {
                            slots.insert(index, Slot::Resolved);
                            format!("omp:{turn}:{id}:{index}")
                        });
                        let status = if result { Some(result_state(row)) } else { text(row, "status").map(|s| state(Some(s))) };
                        let detail = text(row, "currentToolIntent").or_else(|| text(row, "stage"))
                            .or_else(|| text(row, "description")).or_else(|| text(row, "task"));
                        publish_omp(&mut self.omp_slots, real_id, slot, status, detail, io);
                    }
                }
                if !*background {
                    if frame["status"] == "failed" || output["isError"] == true {
                        close_requested(*turn, id, slots, WorkState::Failed, io);
                    } else if frame["status"] == "cancelled" {
                        close_requested(*turn, id, slots, WorkState::Cancelled, io);
                    }
                }
            }
            Some(Call::OmpWait) if details["op"] == "wait" => job_snapshot(&mut self.omp_slots, details, io),
            Some(Call::OmpProc) => job_snapshot(&mut self.omp_slots, &details["proc"], io),
            Some(Call::OpenCodeTodo) if frame["status"] == "completed" => {
                if let Some(todos) = metadata["todos"].as_array() {
                    io.emit(Event::Plan(todos.iter().filter_map(plan_item).collect()));
                }
            }
            Some(Call::OpenCodeTask { agent, detail }) => {
                if let Some(name) = text(input, "agent").or_else(|| text(input, "subagent_type")) {
                    *agent = Some(name.into());
                }
                if let Some(title) = text(input, "description") { *detail = Some(title.into()); }
                if let Some(child) = text(metadata, "sessionID").or_else(|| text(metadata, "sessionId")) {
                    io.emit(Event::Worker(WorkerUpdate {
                        id: child.into(), name: agent.clone(), detail: detail.clone(),
                        state: self.children.get(child).copied().filter(|s| *s != WorkState::Unknown)
                            .unwrap_or_else(|| state(text(metadata, "status"))),
                    }));
                }
            }
            _ => {}
        }
    }

    pub(super) fn child_status(&mut self, child: &str, frame: &Value, io: &mut Wire) {
        let state = state(text(frame, "status"));
        self.children.insert(child.into(), state);
        io.emit(Event::Worker(WorkerUpdate {
            id: child.into(), name: text(frame, "title").map(str::to_owned), state,
            detail: text(&frame["error"], "message").map(str::to_owned),
        }));
    }

    pub(super) fn observed_child(&mut self, child: &str, title: Option<&str>, io: &mut Wire) {
        if !self.children.contains_key(child) {
            self.children.insert(child.into(), WorkState::Unknown);
            io.emit(Event::Worker(WorkerUpdate {
                id: child.into(), name: title.map(str::to_owned), detail: None, state: WorkState::Unknown,
            }));
        }
    }
}

// OMP streams whole progress arrays, often with only token counters changing.
// Do not repaint every row or copy its assignment on each token.
fn publish_omp(rows: &mut HashMap<String, OmpRow>, agent: &str, slot: Option<String>,
    state: Option<WorkState>, detail: Option<&str>, io: &mut Wire) {
    let row = if let Some(row) = rows.get_mut(agent) {
        let same_slot = slot.as_ref().is_none_or(|key| key == &row.key);
        if same_slot && state.is_none_or(|s| s == row.state)
            && detail.is_none_or(|s| Some(s) == row.detail.as_deref()) {
            return;
        }
        if !same_slot {
            row.key = slot.unwrap();
            row.state = WorkState::Unknown;
            row.detail = None;
        }
        row
    } else {
        rows.entry(agent.into()).or_insert_with(|| OmpRow {
            key: slot.unwrap_or_else(|| format!("omp:agent:{agent}")), state: WorkState::Unknown, detail: None,
        })
    };
    if let Some(s) = state { row.state = s; }
    if let Some(s) = detail { row.detail = Some(s.into()); }
    io.emit(Event::Worker(WorkerUpdate {
        id: row.key.clone(), name: Some(agent.into()), detail: detail.map(str::to_owned), state: row.state,
    }));
}

fn job_snapshot(slots: &mut HashMap<String, OmpRow>, details: &Value, io: &mut Wire) {
    let jobs = details["jobs"].as_array().into_iter().flatten().chain(details.get("job"));
    for job in jobs.filter(|j| j["type"] == "task") {
        let Some(agent) = text(job, "agentUrlId").or_else(|| text(job, "id")) else { continue };
        publish_omp(slots, agent, None, Some(state(text(job, "status"))), text(job, "intent"), io);
    }
    // proc:// also reports registered, non-job-backed subagents. A stale
    // registration is not evidence that its last assignment succeeded.
    for row in details["agents"].as_array().into_iter().flatten() {
        let Some(agent) = text(row, "id") else { continue };
        let status = if row["live"] == true { WorkState::Running } else { WorkState::Unknown };
        publish_omp(slots, agent, None, Some(status), text(row, "activity"), io);
    }
}

fn requested(turn: u64, call: &str, index: u64, row: &Value, slots: &mut HashMap<u64, Slot>, io: &mut Wire) {
    let task = text(row, "task").or_else(|| row["steps"].as_array()?.first()?.as_str());
    let Some(task) = task else { return };
    if slots.contains_key(&index) { return; }
    slots.insert(index, Slot::Requested);
    io.emit(Event::Worker(WorkerUpdate {
        id: format!("omp:{turn}:{call}:{index}"),
        name: text(row, "name").or_else(|| text(row, "agent")).map(str::to_owned),
        detail: Some(task.into()), state: WorkState::Pending,
    }));
}

fn result_state(row: &Value) -> WorkState {
    if row["aborted"] == true { return WorkState::Cancelled; }
    if text(row, "error").is_some() { return WorkState::Failed; }
    match row["exitCode"].as_i64() {
        Some(0) => WorkState::Done,
        Some(_) => WorkState::Failed,
        None => WorkState::Unknown,
    }
}
