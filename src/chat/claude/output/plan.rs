use std::collections::HashMap;

use serde_json::Value;

use crate::chat::{Event, PlanItem, Wire, WorkState};

use super::field;

#[derive(Default)]
pub(super) struct Plans {
    calls: HashMap<String, Call>,
    // TaskList order is provider order; incremental creates append to it.
    tasks: Vec<(String, PlanItem)>,
}

enum Call {
    Todos(Option<Vec<PlanItem>>),
    Create,
    Get(String),
    Update { id: String, title: Option<String>, status: Option<String> },
    List,
}

pub(super) fn is_todo_write(block: &Value) -> bool {
    block["type"] == "tool_use" && block["name"] == "TodoWrite"
}

fn state(status: &str) -> WorkState {
    match status {
        "pending" => WorkState::Pending,
        "in_progress" => WorkState::Running,
        "completed" => WorkState::Done,
        _ => WorkState::Unknown,
    }
}

fn item(value: &Value, title: &str) -> Option<PlanItem> {
    Some(PlanItem { title: field(value, title)?.into(), state: state(field(value, "status")?) })
}

fn todos(value: &Value) -> Option<Vec<PlanItem>> {
    value.as_array()?.iter().map(|row| item(row, "content")).collect()
}

impl Plans {
    pub(super) fn call(&mut self, block: &Value) -> Option<()> {
        let id = field(block, "id")?;
        let input = &block["input"];
        let call = match field(block, "name")? {
            "TodoWrite" => Call::Todos(todos(&input["todos"])),
            "TaskCreate" => Call::Create,
            "TaskGet" => Call::Get(field(input, "taskId")?.into()),
            "TaskUpdate" => Call::Update {
                id: field(input, "taskId")?.into(),
                title: field(input, "subject").map(str::to_owned),
                status: field(input, "status").map(str::to_owned),
            },
            "TaskList" => Call::List,
            _ => return None,
        };
        self.calls.insert(id.into(), call);
        Some(())
    }

    pub(super) fn reset_calls(&mut self) {
        self.calls.clear();
    }

    fn remove(&mut self, id: &str) -> Option<()> {
        let index = self.tasks.iter().position(|(key, _)| key == id)?;
        self.tasks.remove(index);
        Some(())
    }

    fn upsert(&mut self, id: &str, item: PlanItem) {
        if let Some((_, previous)) = self.tasks.iter_mut().find(|(key, _)| key == id) {
            *previous = item;
        } else {
            self.tasks.push((id.into(), item));
        }
    }

    // A proposed call can be denied, rewritten by a permission hook, or fail. Only
    // its matching successful tool_result commits changes to the displayed plan.
    // Return true only when the structured snapshot replaces the flat result.
    pub(super) fn result(&mut self, block: &Value, output: Option<&Value>, io: &mut Wire) -> Option<bool> {
        let call = self.calls.remove(field(block, "tool_use_id")?)?;
        if block["is_error"] == true { return None; }
        let output = output?;
        let snapshot = matches!(call, Call::List);
        match call {
            Call::Todos(proposed) => {
                let rows = if output.is_null() { proposed? } else { todos(&output["newTodos"])? };
                self.tasks.clear();
                io.emit(Event::Plan(rows));
                return Some(true);
            }
            Call::List => {
                self.tasks = output["tasks"].as_array()?.iter().map(|row| {
                    Some((field(row, "id")?.into(), item(row, "subject")?))
                }).collect::<Option<_>>()?;
            }
            Call::Create => {
                let task = &output["task"];
                self.upsert(field(task, "id")?, PlanItem {
                    title: field(task, "subject")?.into(), state: WorkState::Pending,
                });
            }
            Call::Get(requested) => match output.get("task")? {
                Value::Null => self.remove(&requested)?,
                task => self.upsert(field(task, "id")?, item(task, "subject")?),
            },
            Call::Update { id: requested, title, status } => {
                if output["success"] != true { return None; }
                let id = field(output, "taskId")?;
                let fields = output["updatedFields"].as_array()?;
                let changed = |key: &str| fields.iter().any(|f| f.as_str() == Some(key));
                // Prefer the effective transition. Do not apply requested fields to a
                // different task if a hook changed the target ID.
                let same = requested == id;
                let status = field(&output["statusChange"], "to").or_else(|| {
                    (same && changed("status")).then_some(status.as_deref()).flatten()
                });
                if changed("deleted") || status == Some("deleted") {
                    self.remove(id)?;
                } else {
                    let row = &mut self.tasks.iter_mut().find(|(key, _)| key == id)?.1;
                    if status.is_none() && !(same && changed("subject") && title.is_some()) {
                        return None; // e.g. a dependency-only update: retain the tool result
                    }
                    if let Some(status) = status { row.state = state(status); }
                    if same && changed("subject") && let Some(title) = title { row.title = title; }
                }
            }
        }
        io.emit(Event::Plan(self.tasks.iter().map(|(_, item)| item.clone()).collect()));
        Some(snapshot)
    }
}
