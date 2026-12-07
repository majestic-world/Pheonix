use super::{Driver, Event, Wire, rows, s};
use crate::chat::{Agent, ChatCommand, Prompt, PromptPart};
use serde_json::{Value, json};
use std::path::Path;

impl Driver {
    pub(super) fn list_skills(&mut self, refresh: bool, io: &mut Wire) {
        self.rpc("skills/list", json!({"cwds":[self.cwd],"forceReload":refresh}), io);
    }

    pub(super) fn invalidate_skills(&mut self, io: &mut Wire) {
        if !self.skills.is_empty() {
            self.skills.clear();
            io.emit(Event::Commands(vec![]));
        }
        if self.pending.values().any(|method| *method == "skills/list") {
            // Coalesce invalidations without publishing an already obsolete response.
            self.skills_dirty = true;
        } else {
            self.list_skills(true, io);
        }
    }

    pub(super) fn received_skills(&mut self, result: &Value, io: &mut Wire) {
        if std::mem::take(&mut self.skills_dirty) {
            self.list_skills(true, io);
            return;
        }
        let mut available: Vec<_> = rows(&result["data"]).iter()
            .filter(|entry| entry["cwd"].as_str().is_some_and(|cwd| Path::new(cwd) == Path::new(&self.cwd)))
            .flat_map(|entry| rows(&entry["skills"]))
            .filter(|skill| {
                let name = s(skill, "name");
                skill["enabled"] == true && !name.is_empty() && !name.contains(char::is_whitespace)
                    && !s(skill, "path").trim().is_empty()
            })
            .collect();
        available.sort_unstable_by(|a, b| s(a, "name").cmp(s(b, "name")));
        self.skills.clear();
        let mut commands = Vec::new();
        for group in available.chunk_by(|a, b| s(a, "name") == s(b, "name")) {
            let skill = group[0];
            let name = s(skill, "name");
            let path = s(skill, "path");
            // The composer inserts a name, not a path. Never guess between installations.
            if group[1..].iter().any(|other| s(other, "path") != path) {
                continue;
            }
            let description = [s(&skill["interface"], "shortDescription"), s(skill, "shortDescription"), s(skill, "description")]
                .into_iter().find(|d| !d.is_empty()).unwrap_or_default();
            commands.push(ChatCommand {
                name: name.into(), description: description.into(), invocation: format!("${name}"),
            });
            self.skills.push((name.into(), path.into()));
        }
        io.emit(Event::Commands(commands));
    }

    pub(super) fn turn_input(&self, prompt: Prompt) -> Value {
        let mut selected = Vec::new();
        if !self.skills.is_empty() {
            let authored = prompt.0.iter().filter_map(|part| match part {
                PromptPart::Text(text) if text.contains('$') => Some(text.as_str()),
                _ => None,
            });
            for word in authored.flat_map(str::split_whitespace) {
                if let Some(name) = word.strip_prefix('$')
                    && let Ok(i) = self.skills.binary_search_by(|(known, _)| known.as_str().cmp(name))
                    && !selected.contains(&i)
                {
                    selected.push(i);
                }
            }
        }
        let mut content = prompt.into_content(Agent::Codex);
        if !selected.is_empty() && let Some(blocks) = content.as_array_mut() {
            for i in selected {
                let (name, path) = &self.skills[i];
                blocks.push(json!({"type":"skill","name":name,"path":path}));
            }
        }
        content
    }
}
