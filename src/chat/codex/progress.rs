use super::{rows, s};
use crate::chat::{Event, PlanItem, Wire, WorkState, WorkerUpdate};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Progress {
    has_plan: bool,
    // Receiver-only calls and thread metadata carry identity without necessarily
    // reporting a new worker state. Preserve the last actual observation.
    workers: HashMap<String, Observation>,
}

struct Observation {
    state: WorkState,
    at_ms: Option<i64>,
}

pub(super) fn item_time(params: &Value) -> Option<i64> {
    params["completedAtMs"].as_i64().or_else(|| params["startedAtMs"].as_i64())
}

fn nonblank(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}

impl Progress {
    pub(super) fn start_turn(&mut self, io: &mut Wire) {
        if std::mem::take(&mut self.has_plan) {
            io.emit(Event::Plan(Vec::new()));
        }
    }

    pub(super) fn plan(&mut self, value: &Value, io: &mut Wire) {
        let Some(steps) = value.as_array() else { return };
        let Some(plan) = steps.iter().map(|step| Some(PlanItem {
            title: nonblank(&step["step"])?.into(),
            state: match s(step, "status") {
                "pending" => WorkState::Pending,
                "inProgress" => WorkState::Running,
                "completed" => WorkState::Done,
                _ => WorkState::Unknown,
            },
        })).collect::<Option<Vec<_>>>() else { return };
        self.has_plan = !plan.is_empty();
        io.emit(Event::Plan(plan));
    }

    fn update(&mut self, id: &str, reported: Option<WorkState>, at_ms: Option<i64>, name: Option<&str>, detail: Option<&str>, io: &mut Wire) {
        let state;
        if let Some(previous) = self.workers.get_mut(id) {
            if at_ms.zip(previous.at_ms).is_some_and(|(new, old)| new < old) { return; }
            state = reported.unwrap_or(previous.state);
            if reported.is_some() {
                previous.at_ms = at_ms;
            }
            if state == previous.state && name.is_none() && detail.is_none() { return; }
            previous.state = state;
        } else {
            state = reported.unwrap_or(WorkState::Unknown);
            self.workers.insert(id.into(), Observation { state, at_ms });
        }
        io.emit(Event::Worker(WorkerUpdate {
            id: id.into(), name: name.map(str::to_owned), detail: detail.map(str::to_owned), state,
        }));
    }

    pub(super) fn collab(&mut self, item: &Value, root: &str, at_ms: Option<i64>, io: &mut Wire) {
        // A wait can finish (or time out) with zero or only some receivers
        // reporting. The call's own status is never the status of a receiver.
        let states = item["agentsStates"].as_object();
        let prompt = (item["tool"] == "spawnAgent").then(|| nonblank(&item["prompt"])).flatten();
        for id in rows(&item["receiverThreadIds"]).iter().filter_map(nonblank) {
            if id != root && states.is_none_or(|states| !states.contains_key(id)) {
                self.update(id, None, at_ms, None, prompt, io);
            }
        }
        if let Some(states) = states {
            for (id, report) in states {
                if id.trim().is_empty() || id == root { continue; }
                let state = match nonblank(&report["status"]) {
                    Some("pendingInit") => Some(WorkState::Pending),
                    Some("running") => Some(WorkState::Running),
                    Some("completed") => Some(WorkState::Done),
                    Some("errored") => Some(WorkState::Failed),
                    Some("interrupted") => Some(WorkState::Cancelled),
                    // Closing or looking up an already-finished thread is not a
                    // new outcome for the work that finished in it.
                    Some("shutdown" | "notFound") if self.workers.get(id).is_some_and(|w|
                        matches!(w.state, WorkState::Done | WorkState::Failed | WorkState::Cancelled)
                    ) => None,
                    Some(_) => Some(WorkState::Unknown),
                    None => None,
                };
                self.update(id, state, at_ms, None, nonblank(&report["message"]).or(prompt), io);
            }
        }
    }

    pub(super) fn activity(&mut self, item: &Value, root: &str, at_ms: Option<i64>, recent_turn: bool, io: &mut Wire) {
        let Some(id) = nonblank(&item["agentThreadId"]).filter(|id| *id != root) else { return };
        // Async completions name the initiating parent turn, even if another
        // turn is already active. Accept an older turn's activity only with
        // strictly newer evidence for a worker already observed in this chat.
        if !recent_turn && !self.workers.get(id).and_then(|w| w.at_ms).zip(at_ms)
            .is_some_and(|(old, new)| new > old) { return; }
        let state = match s(item, "kind") {
            "started" => Some(WorkState::Running),
            "completed" => Some(WorkState::Done),
            "interrupted" => Some(WorkState::Cancelled),
            // Merely interacting with an agent need not start another task.
            _ => None,
        };
        self.update(id, state, at_ms, nonblank(&item["agentPath"]), None, io);
    }

    pub(super) fn child_started(&mut self, thread: &Value, root: &str, io: &mut Wire) {
        let Some(id) = nonblank(&thread["id"]).filter(|id| *id != root) else { return };
        let spawn = &thread["source"]["subAgent"]["thread_spawn"];
        let parent = nonblank(&thread["parentThreadId"]).or_else(|| nonblank(&spawn["parent_thread_id"]));
        if !parent.is_some_and(|parent| parent == root || self.workers.contains_key(parent)) { return; }
        let name = nonblank(&thread["agentNickname"]).or_else(|| nonblank(&spawn["agent_nickname"]))
            .or_else(|| nonblank(&thread["agentRole"]));
        self.update(id, runtime_state(&thread["status"]), None, name, None, io);
    }

    pub(super) fn child_status(&mut self, id: &str, status: &Value, io: &mut Wire) {
        if self.workers.contains_key(id) && let Some(state) = runtime_state(status) {
            self.update(id, Some(state), None, None, None, io);
        }
    }
}

fn runtime_state(status: &Value) -> Option<WorkState> {
    match s(status, "type") {
        "active" => Some(WorkState::Running),
        "systemError" => Some(WorkState::Failed),
        // Idle and notLoaded describe the thread, not the outcome of its work.
        _ => None,
    }
}
