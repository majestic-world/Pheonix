#![windows_subsystem = "windows"]
mod changes;
mod input;
mod repository;
mod review;
mod session;
mod surface;
mod workspace;
mod worktrees;
use alacritty_terminal::grid::Scroll;
use alacritty_terminal::term::TermMode;
use gpui::{prelude::*, *};
use session::{Session, Size};
use std::path::PathBuf;
actions!(terminal, [ForwardTab, BackwardTab]);

const TOOLS: [(&str, &str); 4] = [
    ("PowerShell", "pwsh"),
    ("Codex", "codex"),
    ("Claude Code", "claude"),
    ("Oh My Pi", "omp"),
];
struct Phoenix {
    focus: FocusHandle,
    directory: PathBuf,
    session: Option<Session>,
    label: String,
    size: Size,
    composing: String,
    origin: Point<Pixels>,
    advance: f32,
    prefs: workspace::Preferences,
    tabs: Vec<workspace::Tab>,
    active: u64,
    next: u64,
    settings: bool,
    notice: String,
    review: Option<Entity<review::Review>>,
    removing: Option<PathBuf>,
}
impl Phoenix {
    fn launch(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.removing.as_ref().is_some_and(|p| {
            self.directory
                .ancestors()
                .any(|a| same_file::is_same_file(a, p).unwrap_or(true))
        }) {
            self.notice = "Worktree removal in progress".into();
            cx.notify();
            return;
        }
        let (name, default) = TOOLS[index];
        let program = self.prefs.programs[index]
            .as_ref()
            .map(|p| p.as_os_str())
            .unwrap_or(default.as_ref());
        let opened = Session::open(program, &self.directory, self.size);
        self.notice.clear();
        match opened {
            Ok(session) => {
                self.park();
                self.next += 1;
                self.active = self.next;
                let id = self.active;
                let updates = session.updates.clone();
                let exit = session.exit.clone();
                self.session = Some(session);
                self.label = name.into();
                cx.spawn(async move |this, cx| {
                    while updates.recv().await.is_ok() {
                        if this
                            .update(cx, |v, cx| {
                                if v.active == id || exit.lock().unwrap().is_some() {
                                    cx.notify();
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(error) => {
                self.notice = format!("{name}: {error:#}. Check CLI paths or the project folder.")
            }
        }
        cx.notify();
    }
    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            return;
        }
        let k = &event.keystroke;
        if event.prefer_character_input && k.key_char.is_some() {
            return;
        }
        if k.modifiers.control
            && let Some(i) = ["1", "2", "3", "4"].iter().position(|v| *v == k.key)
        {
            self.launch(i, cx);
            return;
        }
        let Some(s) = &self.session else {
            return;
        };
        if k.modifiers.control && k.modifiers.shift && k.key == "c" {
            if let Some(text) = s.grid.lock().unwrap().selection_to_string() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            cx.stop_propagation();
            return;
        }
        let mode = *s.grid.lock().unwrap().mode();
        let text = if k.modifiers.control && k.key == "v" {
            let Some(mut text) = cx.read_from_clipboard().and_then(|i| i.text()) else {
                return;
            };
            text = text.replace("\r\n", "\n");
            if mode.contains(TermMode::BRACKETED_PASTE) {
                format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', ""))
            } else {
                text.replace('\n', "\r")
            }
        } else if k.modifiers.control
            && !k.modifiers.alt
            && k.key.len() == 1
            && k.key.as_bytes()[0].is_ascii_alphabetic()
        {
            char::from(k.key.as_bytes()[0].to_ascii_uppercase() - 64).to_string()
        } else {
            match k.key.as_str() {
                "enter" => "\r".into(),
                "backspace" => "\x7f".into(),
                "escape" => "\x1b".into(),
                "delete" => "\x1b[3~".into(),
                "home" => "\x1b[H".into(),
                "end" => "\x1b[F".into(),
                "pageup" => "\x1b[5~".into(),
                "pagedown" => "\x1b[6~".into(),
                "up" | "down" | "right" | "left" => format!(
                    "\x1b{}{}",
                    if mode.contains(TermMode::APP_CURSOR) {
                        'O'
                    } else {
                        '['
                    },
                    match k.key.as_str() {
                        "up" => 'A',
                        "down" => 'B',
                        "right" => 'C',
                        _ => 'D',
                    }
                ),
                _ => return,
            }
        };
        s.send(text.into_bytes());
        cx.stop_propagation();
    }
}
impl Render for Phoenix {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self
            .review
            .as_ref()
            .is_none_or(|r| r.read(cx).folder != self.directory)
        {
            let owner = cx.weak_entity();
            self.review =
                Some(cx.new(|cx| review::Review::new(self.directory.clone(), owner, window, cx)));
        }
        let body = self.surface(cx);
        let mut status = self.label.clone();
        if let Some(s) = &self.session {
            if let Some(exit) = &*s.exit.lock().unwrap() {
                status.push_str(" · ");
                status.push_str(exit);
            } else {
                status.push_str(if s.ready.load(std::sync::atomic::Ordering::Relaxed) {
                    " · Running"
                } else {
                    " · Starting"
                });
            }
        }
        let mut tools = div().flex().gap_3();
        for (i, (name, _)) in TOOLS.iter().enumerate() {
            tools = tools.child(
                div()
                    .id((*name).to_string())
                    .px_2()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(0x385363)))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        w.focus(&v.focus, cx);
                        v.launch(i, cx)
                    }))
                    .child(*name),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .bg(rgb(0x182733))
            .text_color(rgb(0xe6eaf0))
            .child(self.workspace_bar(cx))
            .child(tools)
            .child(div().text_sm().child(format!(
                "{}   {}   {}",
                self.directory.display(),
                status,
                format_args!("{} {}", self.notice, self.composing)
            )))
            .child(self.review.clone().unwrap())
            .child(body)
    }
}
fn main() {
    gpui_platform::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.bind_keys([
                KeyBinding::new("tab", ForwardTab, Some("PhoenixTerminal")),
                KeyBinding::new("shift-tab", BackwardTab, Some("PhoenixTerminal")),
            ]);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                window.set_window_title("Phoenix IDE");
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    let loaded = workspace::Preferences::load();
                    let notice = loaded
                        .as_ref()
                        .err()
                        .map(|e| format!("Preferences unavailable: {e}"))
                        .unwrap_or_default();
                    let prefs = loaded.unwrap_or_default();
                    let weak: WeakEntity<Phoenix> = cx.weak_entity();
                    window.on_window_should_close(cx, move |w, cx| {
                        weak.upgrade()
                            .is_none_or(|e| e.update(cx, |v, cx| v.may_exit(w, cx)))
                    });
                    Phoenix {
                        focus,
                        removing: None,
                        directory: prefs
                            .current
                            .clone()
                            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default()),
                        prefs,
                        review: None,
                        tabs: Vec::new(),
                        active: 0,
                        next: 0,
                        settings: false,
                        notice,
                        session: None,
                        label: "Choose a terminal".into(),
                        size: Size(80, 24),
                        composing: String::new(),
                        origin: Point::default(),
                        advance: 8.,
                    }
                })
            })
            .expect("open Phoenix window");
            cx.activate(true);
        });
}
