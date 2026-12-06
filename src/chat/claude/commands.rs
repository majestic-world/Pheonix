use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use serde_json::Value;

use super::{ChatCommand, Event, Wire};

#[derive(Default)]
pub(super) struct Commands {
    // Control initialize and commands_changed carry descriptions. System/init is
    // name-only, and may be repeated on every turn with exactly the same lists.
    descriptions: BTreeMap<String, String>,
    slash: Value,
    skills: Value,
    terminal: Value,
}

fn name(value: &Value) -> Option<&str> {
    let name = value.as_str()?;
    let name = name.strip_suffix(" (MCP)").unwrap_or(name);
    let name = name.strip_prefix('/').unwrap_or(name);
    (!name.starts_with('/')).then_some(name)
}

fn names(list: &Value) -> impl Iterator<Item = &str> {
    list.as_array().into_iter().flatten().filter_map(name)
}

impl Commands {
    pub(super) fn detailed(&mut self, data: &Value, io: &mut Wire) {
        let Some(rows) = data["commands"].as_array() else { return };
        let mut descriptions = BTreeMap::new();
        for row in rows {
            let Some(name) = name(&row["name"]) else { continue };
            let description = row["description"].as_str().filter(|s| !s.is_empty())
                .or_else(|| row["argumentHint"].as_str()).unwrap_or_default();
            // Older CLIs can report a shadowed custom command alongside the
            // built-in that actually runs when the user types the shared name.
            match descriptions.entry(name.to_owned()) {
                Entry::Vacant(entry) => { entry.insert(description.to_owned()); }
                Entry::Occupied(mut entry) if row["builtin"] == true => {
                    entry.insert(description.to_owned());
                }
                Entry::Occupied(_) => {}
            }
        }
        if self.descriptions != descriptions || !self.slash.is_null() || !self.skills.is_null() {
            self.descriptions = descriptions;
            self.slash = Value::Null;
            self.skills = Value::Null;
            self.publish(io);
        }
    }

    pub(super) fn init(&mut self, frame: &mut Value, io: &mut Wire) {
        let mut changed = false;
        let has_slash = frame["slash_commands"].is_array();
        if !frame["skills"].is_array() {
            if !has_slash { return; }
            if !self.skills.is_null() {
                // A fresh command list without a skills extension still replaces
                // the previous list; don't retain skills unique to the old one.
                self.skills = Value::Null;
                changed = true;
            }
        }
        for (key, previous) in [("slash_commands", &mut self.slash), ("skills", &mut self.skills)] {
            if let Some(list) = frame.get_mut(key).filter(|v| v.is_array())
                && list != previous
            {
                *previous = list.take();
                changed = true;
            }
        }
        // The SDK omits terminal_slash_commands when no command is terminal-bound.
        match frame.get_mut("terminal_slash_commands") {
            Some(list) if list.is_array() && *list != self.terminal => {
                self.terminal = list.take();
                changed = true;
            }
            None if !self.terminal.is_null() => {
                self.terminal = Value::Null;
                changed = true;
            }
            _ => {}
        }
        if changed { self.publish(io); }
    }

    fn publish(&self, io: &mut Wire) {
        let mut available: BTreeSet<&str> = if self.slash.is_array() {
            names(&self.slash).collect()
        } else {
            self.descriptions.keys().map(String::as_str).collect()
        };
        available.extend(names(&self.skills));
        for name in names(&self.terminal) { available.remove(name); }
        let commands = available.into_iter().filter_map(|name| {
            let description = self.descriptions.get(name).map(String::as_str).unwrap_or_default();
            ChatCommand::slash(name, description)
        }).collect();
        io.emit(Event::Commands(commands));
    }
}
