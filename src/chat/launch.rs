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
        self.chat_args(true).is_some()
    }

    pub(super) fn chat_args(self, full_access: bool) -> Option<impl Iterator<Item = &'static str>> {
        let protocol: &[&str] = match self {
            Self::Codex => &["app-server"],
            Self::Claude => &[
                "--print", "--verbose", "--input-format", "stream-json", "--output-format",
                "stream-json", "--include-partial-messages", "--permission-prompt-tool", "stdio",
            ],
            Self::Omp | Self::OpenCode => &["acp"],
        };
        let policy: &[&str] = match (self, full_access) {
            (Self::Claude, false) => &["--permission-mode", "default"],
            (Self::Claude | Self::Omp, true) => self.full_terminal_args(),
            // OpenCode2's --auto belongs to the TUI, not ACP. Injecting an allow-all
            // config is not equivalent: it can supersede explicit project/user denies.
            (Self::OpenCode, true) => return None,
            // Codex app-server receives its opt-in on thread/start, not on argv.
            (Self::Codex, _) | (Self::Omp | Self::OpenCode, false) => &[],
        };
        Some(protocol.iter().chain(policy).copied())
    }
}

#[cfg(test)]
mod tests {
    use super::Agent;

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
            assert_eq!(agent.chat_args(false).unwrap().collect::<Vec<_>>(), default_chat, "{agent:?} default chat");
            assert_eq!(agent.chat_args(true).map(Iterator::collect::<Vec<_>>), full_chat, "{agent:?} full chat");
        }
    }
}
