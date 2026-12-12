//! Interactive CLI launches for terminals that participate in workspace restoration.
use crate::chat::Agent;
use anyhow::{Result, ensure};
use windows::core::GUID;

pub(super) struct Launch {
    command: &'static [&'static str],
    pub(super) id: Option<String>,
    access: &'static [&'static str],
}

impl Launch {
    pub(super) fn new(agent: Agent, full_access: bool, resume: Option<&str>) -> Result<Self> {
        let command: &'static [&str] = match (agent, resume) {
            // The Codex TUI chooses its own thread ID. Never open the interactive picker.
            (Agent::Codex, None) => &[],
            (Agent::Codex, Some("")) => &["resume", "--last"],
            (Agent::Codex, Some(_)) => &["resume"],
            (_, Some("")) => &["--continue"],
            (Agent::Claude | Agent::Omp, Some(_)) => &["--resume"],
            (Agent::Claude | Agent::Omp, None) => &["--session-id"],
            // OpenCode opens the supplied ID or creates it on first use.
            (Agent::OpenCode, _) => &["--session"],
        };
        let id = match (agent, resume) {
            (Agent::Codex, None) | (_, Some("")) => None,
            (Agent::OpenCode, None) => {
                // Keep OpenCode's ses_ prefix and 26-character alphanumeric payload.
                Some(format!("ses_{:026x}", GUID::new()?.to_u128() >> 24))
            }
            (Agent::Claude | Agent::Omp, None) => {
                let mut id = format!("{:?}", GUID::new()?);
                id.make_ascii_lowercase();
                Some(id)
            }
            (_, Some(id)) => {
                // Workspace data must not be interpreted as flags, paths or session names.
                let valid = match agent {
                    Agent::OpenCode => id.strip_prefix("ses_").is_some_and(|key| {
                        key.len() == 26 && key.bytes().all(|b| b.is_ascii_alphanumeric())
                    }),
                    Agent::Codex | Agent::Claude | Agent::Omp => GUID::try_from(id).is_ok(),
                };
                ensure!(valid, "Identificador de sessão inválido.");
                Some(id.to_owned())
            }
        };
        let access = if full_access { agent.full_terminal_args() } else { &[] };
        Ok(Self { command, id, access })
    }

    pub(super) fn args(&self) -> impl Iterator<Item = &str> {
        self.command.iter().copied().chain(self.id.as_deref()).chain(self.access.iter().copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_terminal_ids_round_trip_without_resuming_the_other_tab() {
        for (agent, create, reopen) in [
            (Agent::Omp, "--session-id", "--resume"),
            (Agent::Claude, "--session-id", "--resume"),
            (Agent::OpenCode, "--session", "--session"),
        ] {
            let first = Launch::new(agent, false, None).unwrap();
            let id = first.id.as_deref().unwrap();
            assert_ne!(first.id, Launch::new(agent, false, None).unwrap().id);
            assert!(first.args().eq([create, id]));
            let restored = Launch::new(agent, false, Some(id)).unwrap();
            assert!(restored.args().eq([reopen, id]));
            assert_eq!(restored.id, first.id);
        }
        let codex = Launch::new(Agent::Codex, false, None).unwrap();
        assert!(codex.args().next().is_none());
        let id = "0189ae40-4853-7ae8-a98d-000000000001";
        let restored = Launch::new(Agent::Codex, false, Some(id)).unwrap();
        assert!(restored.args().eq(["resume", id]));
    }

    #[test]
    fn latest_uses_no_picker_and_preserves_only_explicit_full_access() {
        for agent in [Agent::Codex, Agent::Claude, Agent::Omp, Agent::OpenCode] {
            let latest: &[&str] = if agent == Agent::Codex { &["resume", "--last"] } else { &["--continue"] };
            let default = Launch::new(agent, false, Some("")).unwrap();
            assert!(default.args().eq(latest.iter().copied()));
            assert!(default.id.is_none());
            let full = Launch::new(agent, true, Some("")).unwrap();
            assert!(full.args().eq(latest.iter().chain(agent.full_terminal_args()).copied()));
        }
    }

    #[test]
    fn saved_ids_cannot_become_cli_options_or_session_paths() {
        for agent in [Agent::Codex, Agent::Claude, Agent::Omp, Agent::OpenCode] {
            for invalid in ["--auto", "--dangerously-skip-permissions", "../session.jsonl", "ses_../../other"] {
                assert!(Launch::new(agent, false, Some(invalid)).is_err());
            }
        }
    }
}
