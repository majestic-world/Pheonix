//! Background-only attention. The Shell owns presentation; no provider, polling or focus change.
use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::RefCell,
    collections::VecDeque,
    mem::size_of,
    process,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Shell::{
                DefSubclassProc, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_REALTIME, NIF_SHOWTIP,
                NIF_TIP, NIIF_LARGE_ICON, NIIF_RESPECT_QUIET_TIME, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY,
                NIM_SETVERSION, NIN_BALLOONHIDE, NIN_BALLOONTIMEOUT, NIN_BALLOONUSERCLICK,
                NIN_SELECT, NINF_KEY, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, RemoveWindowSubclass,
                SetWindowSubclass, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, FLASHW_TRAY, FLASHWINFO, FlashWindowEx,
                GetForegroundWindow, GetLastActivePopup, GetParent, GetWindowThreadProcessId,
                IsIconic, IsWindowVisible, LoadIconW, SW_RESTORE, SetForegroundWindow, SetTimer,
                ShowWindow, WM_APP, WM_LBUTTONUP, WM_NCDESTROY, WM_TIMER, WS_CHILD,
                WS_EX_NOPARENTNOTIFY,
            },
        },
    },
    core::{PCWSTR, w},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Attention {
    Finished,
    Bell,
    Input,
    Failed,
    Exited,
}

impl Attention {
    fn message(self) -> &'static str {
        match self {
            Self::Finished => "Atividade concluída: ",
            Self::Bell => "Solicitação de atenção: ",
            Self::Input => "Resposta necessária: ",
            Self::Failed => "Falha na execução: ",
            Self::Exited => "Sessão encerrada: ",
        }
    }
}

const APP_NAME: &str = "Phoenix IDE";
const BELL_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Default)]
struct AttentionPolicy {
    // All entries expire in insertion order. A burst from one terminal cannot silence another.
    recent_bells: VecDeque<(Instant, HWND, Box<str>)>,
}

impl AttentionPolicy {
    fn allow(&mut self, foreground: u32, target: HWND, source: &str, event: Attention, now: Instant) -> bool {
        if !other_process(foreground) {
            return false;
        }
        if event != Attention::Bell {
            return true;
        }
        while self.recent_bells.front().is_some_and(|(at, _, _)| now.duration_since(*at) >= BELL_INTERVAL) {
            self.recent_bells.pop_front();
        }
        if self.recent_bells.len() >= 64 || self.recent_bells.iter().any(|(_, w, s)| *w == target && s.as_ref() == source) {
            return false;
        }
        self.recent_bells.push_back((now, target, source.into()));
        true
    }
}

fn foreground_pid() -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    pid
}

fn other_process(pid: u32) -> bool {
    // Windows can report no foreground window during activation changes. Fail closed then.
    pid != 0 && pid != process::id()
}

/// `source` is a public agent/terminal label, never a prompt, command, output or project path.
pub(crate) fn notify(window: &Window, source: &str, event: Attention) {
    thread_local! { static POLICY: RefCell<AttentionPolicy> = RefCell::default(); }
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
    let target = HWND(handle.hwnd.get() as _);
    let foreground = foreground_pid();
    // Commit the rate limit before entering the Shell, which can dispatch messages reentrantly.
    if !POLICY.with_borrow_mut(|policy| policy.allow(foreground, target, source, event, Instant::now())) {
        return;
    }
    if balloon(target, source, event).is_err() && other_process(foreground_pid()) {
        unsafe {
            let _ = FlashWindowEx(&FLASHWINFO {
                cbSize: size_of::<FLASHWINFO>() as u32,
                hwnd: target,
                dwFlags: FLASHW_TRAY,
                uCount: 3,
                dwTimeout: 0,
            });
        }
    }
}

// A private, invisible child per balloon isolates its callbacks and timeout from GPUI and from
// other balloons. Windows destroys it when the target closes. No hook or timer survives it.
const SHELL_CALLBACK: u32 = WM_APP + 1;
const LIFETIME_TIMER: usize = 1;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

fn icon_id(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}

fn wide<const N: usize>(parts: &[&str]) -> [u16; N] {
    let mut buffer = [0; N];
    let mut offset = 0;
    for c in parts.iter().flat_map(|part| part.chars()) {
        let end = offset + c.len_utf16();
        if end >= N || c == '\0' {
            break;
        }
        c.encode_utf16(&mut buffer[offset..end]);
        offset = end;
    }
    buffer
}

fn balloon(target: HWND, source: &str, event: Attention) -> Result<HWND, &'static str> {
    unsafe {
        let module = GetModuleHandleW(None).map_err(|_| "GetModuleHandleW")?;
        // Resource 1 is Phoenix's executable icon. LoadIconW returns a shared handle.
        let icon = LoadIconW(Some(module.into()), PCWSTR(1usize as *const u16)).map_err(|_| "LoadIconW(resource 1)")?;
        let hwnd = CreateWindowExW(
            WS_EX_NOPARENTNOTIFY, w!("STATIC"), None, WS_CHILD, 0, 0, 0, 0,
            Some(target), None, Some(module.into()), None,
        ).map_err(|_| "CreateWindowExW")?;
        let mut data = icon_id(hwnd);
        data.uFlags = NIF_ICON | NIF_TIP | NIF_SHOWTIP | NIF_MESSAGE;
        data.hIcon = icon;
        data.szTip = wide(&[APP_NAME]);
        data.uCallbackMessage = SHELL_CALLBACK;
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        // Bound the lifetime even when Explorer restarts or never sends a dismissal callback.
        let result = (|| {
            if !SetWindowSubclass(hwnd, Some(balloon_proc), 1, 0).as_bool() {
                return Err("SetWindowSubclass");
            }
            if SetTimer(Some(hwnd), LIFETIME_TIMER, 60_000, None) == 0 {
                return Err("SetTimer");
            }
            if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                return Err("NIM_ADD");
            }
            if !Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool() {
                return Err("NIM_SETVERSION");
            }
            if !other_process(foreground_pid()) {
                return Err("no other process in foreground");
            }
            // Don't queue a stale balloon to appear later while the user is back in Phoenix.
            data.uFlags = NIF_INFO | NIF_REALTIME;
            // LoadIconW returns SM_CXICON, not SM_CXSMICON. The Shell rejects a custom
            // balloon icon of this size with ERROR_INCORRECT_SIZE unless marked large.
            data.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON | NIIF_RESPECT_QUIET_TIME;
            data.hBalloonIcon = icon;
            data.szInfoTitle = wide(&[APP_NAME]);
            data.szInfo = wide(&[event.message(), source]);
            if !Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
                return Err("NIM_MODIFY");
            }
            Ok(hwnd)
        })();
        if result.is_err() {
            let _ = DestroyWindow(hwnd);
        }
        result
    }
}

unsafe extern "system" fn balloon_proc(
    hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, subclass: usize, _: usize,
) -> LRESULT {
    unsafe {
        match msg {
            SHELL_CALLBACK => {
                // Version 4 packs the notification code into LOWORD(lParam).
                match (lp.0 as u32) & 0xffff {
                    WM_LBUTTONUP | NIN_SELECT | NIN_KEYSELECT | NIN_BALLOONUSERCLICK => {
                        if let Ok(target) = GetParent(hwnd) {
                            if IsIconic(target).as_bool() {
                                let _ = ShowWindow(target, SW_RESTORE);
                            }
                            let popup = GetLastActivePopup(target);
                            let _ = SetForegroundWindow(if IsWindowVisible(popup).as_bool() { popup } else { target });
                        }
                    }
                    NIN_BALLOONHIDE | NIN_BALLOONTIMEOUT => {}
                    _ => return LRESULT(0),
                }
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == LIFETIME_TIMER => {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                // Detach before Shell IPC: nested messages must not operate on a dying child.
                let _ = RemoveWindowSubclass(hwnd, Some(balloon_proc), subclass);
                let _ = Shell_NotifyIconW(NIM_DELETE, &icon_id(hwnd));
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{IsWindow, WS_POPUP};

    #[test]
    fn native_dialog_and_unknown_foreground_suppress_without_spending_the_cooldown() {
        let mut p = AttentionPolicy::default();
        let w = HWND::default();
        let now = Instant::now();
        for pid in [process::id(), 0] {
            assert!(!p.allow(pid, w, "Claude", Attention::Bell, now));
            assert!(!p.allow(pid, w, "Claude", Attention::Finished, now));
        }
        assert!(p.allow(process::id() + 1, w, "Claude", Attention::Bell, now));
    }

    #[test]
    fn repeated_bells_do_not_postpone_the_next_alert_or_hide_other_events() {
        let mut p = AttentionPolicy::default();
        let w = HWND::default();
        let pid = process::id() + 1;
        let now = Instant::now();
        assert!(p.allow(pid, w, "PowerShell", Attention::Bell, now));
        let later = now + Duration::from_secs(9);
        assert!(!p.allow(pid, w, "PowerShell", Attention::Bell, later));
        assert!(p.allow(pid, w, "Claude", Attention::Bell, later));
        assert!(p.allow(pid, w, "Claude", Attention::Input, later));
        assert!(p.allow(pid, w, "Claude", Attention::Input, later));
        assert!(p.allow(pid, w, "PowerShell", Attention::Exited, later));
        assert!(p.allow(pid, w, "PowerShell", Attention::Bell, later + Duration::from_secs(1)));
    }

    #[test]
    #[ignore = "explicit opt-in: submits a real Phoenix IDE notification to interactive Explorer"]
    fn native_shell_accepts_balloon_and_owner_close_cleans_up_without_activation() {
        unsafe {
            let owner = CreateWindowExW(
                Default::default(), w!("STATIC"), None, WS_POPUP, 0, 0, 0, 0,
                None, None, None, None,
            ).unwrap();
            let child = balloon(owner, "Teste", Attention::Finished);
            let activated = foreground_pid() == process::id();
            DestroyWindow(owner).unwrap();
            assert!(!activated);
            assert!(!IsWindow(Some(child.expect("native delivery failed"))).as_bool());
        }
    }
}
