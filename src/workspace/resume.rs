//! Persist only launch metadata. Conversation contents stay with the provider.
use super::Profile;
use crate::{Phoenix, TOOLS, chat::Agent, tabs::Content};
use gpui::{App, Context, Window};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct SavedAgent {
    command: String,
    chat: bool,
    id: Option<String>,
    selected: bool,
}

impl SavedAgent {
    fn new(tool: &str, chat: bool, id: Option<String>, selected: bool) -> Option<Self> {
        let &(_, command) = TOOLS.iter().find(|&&(name, _)| name == tool)?;
        Agent::for_command(command)?;
        Some(Self { command: command.into(), chat, id, selected })
    }
}

impl Profile {
    // Claim under the same lock as preference writes. A second window may have
    // already opened this folder since we read the profile.
    fn claim_agents(&mut self, folder: &Path) -> anyhow::Result<Vec<SavedAgent>> {
        let agents = self.save_with(|latest| latest.pending_agents.remove(folder))?;
        self.prefs.pending_agents.remove(folder);
        self.saved.pending_agents.remove(folder);
        Ok(agents.unwrap_or_default())
    }
}

impl Phoenix {
    pub(crate) fn remember_agents(&mut self, cx: &App) {
        if !self.prefs.resume_agents { return; }
        // Leave unvisited projects in the queue, including across repeated restarts.
        let groups = std::iter::once((&self.directory, &self.tabs, self.active))
            .chain(self.parked.iter().map(|(dir, group)| (dir, &group.items, group.active)));
        for (dir, tabs, active) in groups {
            let mut agents = Vec::new();
            for tab in tabs {
                match &tab.content {
                    Content::Chat { tool, view, .. } => {
                        let chat = view.read(cx);
                        if chat.running() {
                            agents.extend(SavedAgent::new(tool, true, chat.resume_id(), tab.id == active));
                        }
                    }
                    Content::Terminal(terminal) => {
                        for pane in terminal.panes() {
                            if crate::is_agent_tool(pane.tool)
                                && (pane.session.running() || pane.session.job.has_active_members().unwrap_or(false))
                            {
                                agents.extend(SavedAgent::new(pane.tool, false, pane.session.resume_id(), tab.id == active));
                            }
                        }
                    }
                    Content::File { .. } | Content::Diff { .. } | Content::Browser(_) => {}
                }
            }
            if !agents.is_empty() {
                self.prefs.pending_agents.entry(dir.clone()).or_default().extend(agents);
            }
        }
        self.prefs.current = Some(self.directory.clone());
        self.persist();
    }

    pub(crate) fn resume_current(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let agents = match self.prefs.claim_agents(&self.directory) {
            Ok(agents) => agents,
            Err(error) => {
                self.notice = format!("Não foi possível recuperar as sessões: {error:#}");
                return cx.notify();
            }
        };
        let mut selected = None;
        let mut failures = Vec::new();
        for saved in agents {
            let Some(index) = TOOLS.iter().position(|&(_, command)| command == saved.command) else { continue };
            if Agent::for_command(&saved.command).is_none() { continue; }
            let resume = saved.id.as_deref().or_else(|| (!saved.chat).then_some(""));
            match self.start_agent_or_shell(index, saved.chat, resume, w, cx) {
                Some(id) if saved.selected => selected = Some(id),
                Some(_) => {}
                None => {
                    failures.push(std::mem::take(&mut self.notice));
                    self.prefs.pending_agents.entry(self.directory.clone()).or_default().push(saved);
                }
            }
        }
        if let Some(id) = selected.filter(|&id| id != self.active) { self.activate_tab(id, w, cx); }
        if !failures.is_empty() {
            self.notice = failures.join("\n");
            self.persist();
            cx.notify();
        }
    }
}
