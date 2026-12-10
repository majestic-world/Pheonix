use super::{Browser, navigation::Change};
use crate::{NewPowerShellTab, Phoenix, RunProject, ToggleSettings, search::ToggleSearch};
use async_channel::Sender;
use gpui::{Action, Context, Focusable as _, Window};
use std::rc::Rc;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, ProcessFailedEventHandler,
    Microsoft::Web::WebView2::Win32::*,
};
use windows::{Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_F1, VK_F3, VK_LWIN, VK_MENU, VK_OEM_COMMA, VK_RWIN,
    VK_SHIFT, VK_T,
}, core::Result};

pub(super) enum Event {
    BrowserExited,
    NewShell,
    Settings,
    Run,
    Search,
}

impl Browser {
    pub(super) fn install_host(
        controller: &ICoreWebView2Controller, web: &ICoreWebView2, events: Sender<Change>,
    ) -> Result<()> {
        let mut token = 0;
        let process_events = events.clone();
        unsafe {
            web.add_ProcessFailed(&ProcessFailedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                    args.ProcessFailedKind(&mut kind)?;
                    // Only a browser-process exit invalidates the entire controller. Every
                    // controller sharing that process receives its own ProcessFailed event.
                    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
                        let _ = process_events.try_send(Change::Host(Event::BrowserExited));
                    }
                }
                Ok(())
            })), &mut token)?;
            controller.add_AcceleratorKeyPressed(&AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                args.KeyEventKind(&mut kind)?;
                if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN { return Ok(()) }
                let mut key = 0;
                args.VirtualKey(&mut key)?;
                let key = VIRTUAL_KEY(key as u16);
                if !matches!(key, VK_T | VK_OEM_COMMA | VK_F1 | VK_F3) { return Ok(()) }
                let down = |key: VIRTUAL_KEY| GetKeyState(i32::from(key.0)) < 0;
                if down(VK_MENU) || down(VK_LWIN) || down(VK_RWIN) { return Ok(()) }
                let event = match (key, down(VK_CONTROL), down(VK_SHIFT)) {
                    (VK_T, true, _) => Event::NewShell,
                    (VK_OEM_COMMA, true, false) => Event::Settings,
                    (VK_F1, false, false) => Event::Run,
                    (VK_F3, false, false) => Event::Search,
                    _ => return Ok(()),
                };
                let mut physical = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
                args.PhysicalKeyStatus(&mut physical)?;
                // Complete the synchronous accelerator callback before touching Phoenix or
                // moving focus. Swallow repeats so a held shortcut cannot open many shells.
                args.SetHandled(true)?;
                if !physical.WasKeyDown.as_bool() { let _ = events.try_send(Change::Host(event)); }
                Ok(())
            })), &mut token)?;
        }
        Ok(())
    }

    pub(super) fn handle_host(
        self: &Rc<Self>, event: Event, tab: u64, host: &mut Phoenix, w: &mut Window, cx: &mut Context<Phoenix>,
    ) {
        let action: Box<dyn Action> = match event {
            Event::BrowserExited => {
                let listed = host.tabs.iter().any(|t| t.id == tab);
                if host.active == tab && self.address.focus_handle(cx).is_focused(w) {
                    w.focus(&host.workspace_focus, cx);
                }
                host.browser_start_failed(tab, self, "O processo do navegador foi encerrado. Tente novamente para reabrir a página.".into());
                if listed { cx.notify(); }
                return;
            }
            Event::NewShell => Box::new(NewPowerShellTab),
            Event::Settings => Box::new(ToggleSettings),
            Event::Run => Box::new(RunProject),
            Event::Search => Box::new(ToggleSearch),
        };
        if self.visible.get() && host.active == tab && w.is_window_active()
            && host.browser.as_ref().is_some_and(|current| Rc::ptr_eq(self, current))
        {
            Self::focus_host(w);
            w.focus(&host.workspace_focus, cx);
            // Use the same action dispatch (including modal guards) as GPUI key bindings.
            w.dispatch_action(action, cx);
        }
    }

    // GPUI reports parent movement even when the client-relative WebView bounds did not
    // change. Hidden controllers catch up once, on their next transition to visible.
    pub(crate) fn parent_moved(&self) {
        if self.visible.get() && let Some(controller) = self.controller.get() {
            let _ = unsafe { controller.NotifyParentWindowPositionChanged() };
        }
    }
}
