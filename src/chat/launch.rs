use super::Agent;

impl Agent {
    /// Extra native TUI arguments only for a terminal explicitly launched in full mode.
    pub(crate) fn full_terminal_args(self) -> &'static [&'static str] {
        match self {
            Self::Codex => &["--dangerously-bypass-approvals-and-sandbox"],
            Self::Claude => &["--dangerously-skip-permissions"],
            Self::Omp => &["--approval-mode", "yolo"],
            Self::OpenCode => &["--auto"],
        }
    }

    pub(crate) fn supports_full_chat(self) -> bool {
        self.chat_args(true, None).is_some()
    }

    pub(super) fn chat_args<'a>(self, full_access: bool, resume: Option<&'a str>) -> Option<impl Iterator<Item = &'a str>> {
        let protocol: &'a [&'a str] = match self {
            Self::Codex => &["app-server"],
            Self::Claude => &[
                "--print", "--verbose", "--input-format", "stream-json", "--output-format",
                "stream-json", "--include-partial-messages", "--permission-prompt-tool", "stdio",
            ],
            Self::Omp | Self::OpenCode => &["acp"],
        };
        let policy: &'a [&'a str] = match (self, full_access) {
            (Self::Claude, false) => &["--permission-mode", "default"],
            (Self::Claude | Self::Omp, true) => self.full_terminal_args(),
            // OpenCode2's --auto belongs to the TUI, not ACP. Injecting an allow-all
            // config is not equivalent: it can supersede explicit project/user denies.
            (Self::OpenCode, true) => return None,
            // Codex app-server receives its opt-in when opening the thread, not on argv.
            (Self::Codex, _) | (Self::Omp | Self::OpenCode, false) => &[],
        };
        // Codex and ACP select their conversation during the protocol handshake.
        let resume = resume.filter(|_| self == Self::Claude).into_iter().flat_map(|id| ["--resume", id]);
        Some(protocol.iter().chain(policy).copied().chain(resume))
    }
}

#[cfg(test)]
mod tests {
    use super::Agent;

    #[test]
    fn only_claude_resumes_chat_by_command_line() {
        let id = "5b3f2c1a-8d4e-4f6b-9a7c-2e1d0f9b8a6c";
        for full in [false, true] {
            let normal = Agent::Claude.chat_args(full, None).unwrap();
            assert!(Agent::Claude.chat_args(full, Some(id)).unwrap().eq(normal.chain(["--resume", id])));
        }
        for agent in [Agent::Codex, Agent::Omp, Agent::OpenCode] {
            assert!(agent.chat_args(false, Some(id)).unwrap().eq(agent.chat_args(false, None).unwrap()));
        }
    }

    #[test]
    fn native_arguments_are_scoped_to_the_selected_provider_and_transport() {
        let claude = ["--print", "--verbose", "--input-format", "stream-json", "--output-format",
            "stream-json", "--include-partial-messages", "--permission-prompt-tool", "stdio"];
        for (agent, terminal, default_chat, full_chat) in [
            (Agent::Codex, vec!["--dangerously-bypass-approvals-and-sandbox"], vec!["app-server"], Some(vec!["app-server"])),
            (Agent::Claude, vec!["--dangerously-skip-permissions"], [claude.as_slice(), &["--permission-mode", "default"]].concat(), Some([claude.as_slice(), &["--dangerously-skip-permissions"]].concat())),
            (Agent::Omp, vec!["--approval-mode", "yolo"], vec!["acp"], Some(vec!["acp", "--approval-mode", "yolo"])),
            (Agent::OpenCode, vec!["--auto"], vec!["acp"], None),
        ] {
            assert_eq!(agent.full_terminal_args(), terminal, "{agent:?} terminal");
            assert_eq!(agent.chat_args(false, None).unwrap().collect::<Vec<_>>(), default_chat, "{agent:?} default chat");
            assert_eq!(agent.chat_args(true, None).map(Iterator::collect::<Vec<_>>), full_chat, "{agent:?} full chat");
        }
    }
}
