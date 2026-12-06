use super::ChatView;
use gpui::{Context, Window};

impl ChatView {
    pub(super) fn run_local_command(&mut self, text: &str, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let command = text.trim();
        let replacement = match command {
            "/skills" => "/",
            "/config" => "",
            _ => return false,
        };
        self.attachments.reset();
        self.composer.update(cx, |s, cx| {
            s.set_value(replacement, w, cx);
            s.set_selected_range(replacement.len()..replacement.len(), cx);
        });
        self.has_draft = !replacement.is_empty();
        self.focus(w, cx);
        if command == "/config" { self.options_open = true; }
        // A new '/' opens the picker even if it was dismissed in the old draft.
        self.completion.reset_target();
        self.sync_completion(true, w, cx);
        cx.notify();
        true
    }
}
