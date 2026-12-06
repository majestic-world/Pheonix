use super::ChatView;
use gpui::{Context, Window};

impl ChatView {
    pub(super) fn run_local_command(&mut self, text: &str, w: &mut Window, cx: &mut Context<Self>) -> bool {
        match text.trim() {
            "/skills" => self.show_command_picker(w, cx),
            "/config" => {
                self.composer.update(cx, |s, cx| s.set_value("", w, cx));
                self.has_draft = false;
                self.options_open = true;
                self.focus(w, cx);
                cx.notify();
            }
            _ => return false,
        }
        true
    }
}
