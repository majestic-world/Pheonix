mod navigation;
mod picker;
use gpui::{prelude::*, *};
use gpui_kit::component::input::{Input, InputEvent, InputState};
pub(crate) use picker::Capture;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::{Cell, OnceCell, RefCell},
    path::PathBuf,
    rc::Rc,
};
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    Microsoft::Web::WebView2::Win32::*,
};
use windows::{
    Win32::Foundation::{E_POINTER, HWND, RECT},
    core::{Error, HSTRING, PCWSTR, w},
};

pub(crate) struct Browser {
    hwnd: HWND,
    controller: OnceCell<ICoreWebView2Controller>,
    geometry: Cell<Option<RECT>>,
    visible: Cell<bool>,
    address: Entity<InputState>,
    error: RefCell<Option<&'static str>>,
    _enter: Subscription,
    selection: RefCell<Option<(u64, Task<()>)>>,
    preparing: Cell<bool>,
    document: Rc<Cell<u64>>,
}

impl Browser {
    pub(crate) fn open(
        window: &mut Window,
        cx: &mut Context<crate::Phoenix>,
    ) -> anyhow::Result<Rc<Self>> {
        let handle = HasWindowHandle::window_handle(window).map_err(|e| anyhow::anyhow!("{e}"))?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            anyhow::bail!("Janela Windows necessária")
        };
        let hwnd = HWND(handle.hwnd.get() as _);
        let root = std::env::var_os("LOCALAPPDATA")
            .ok_or_else(|| anyhow::anyhow!("LOCALAPPDATA indisponível"))?;
        let directory = HSTRING::from(
            PathBuf::from(root)
                .join("Phoenix IDE")
                .join("WebView2")
                .as_os_str(),
        );
        let address =
            cx.new(|cx| InputState::new(window, cx).placeholder("https:// ou http://localhost:…"));
        let enter = cx.subscribe_in(&address, window, |v, field, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. })
                && let Some(b) = &v.browser
                && field == &b.address
            {
                b.navigate(cx);
            }
        });
        let document = Rc::new(Cell::new(0));
        let browser = Rc::new(Self {
            hwnd,
            controller: OnceCell::new(),
            geometry: Cell::new(None),
            visible: Cell::new(false),
            address,
            error: RefCell::default(),
            _enter: enter,
            selection: RefCell::default(),
            preparing: Cell::new(false),
            document: document.clone(),
        });
        let (events, changes) = async_channel::unbounded();
        let session = Rc::downgrade(&browser);
        cx.spawn_in(window, async move |owner, cx| {
            while let Ok(change) = changes.recv().await {
                let Some(browser) = session.upgrade() else {
                    break;
                };
                let _ = owner.update_in(cx, |_, w, cx| {
                    match change {
                        navigation::Change::Navigating => {
                            browser.selection.take();
                        }
                        navigation::Change::Address(url) => {
                            browser.error.replace(None);
                            browser.address.update(cx, |s, cx| {
                                s.set_value(
                                    if url == "about:blank" {
                                        String::new()
                                    } else {
                                        url
                                    },
                                    w,
                                    cx,
                                )
                            });
                        }
                        navigation::Change::Loaded => {
                            browser.error.replace(None);
                        }
                        navigation::Change::Failed => {
                            browser.error.replace(Some(
                                "Servidor indisponível ou falha ao carregar. Tente recarregar.",
                            ));
                        }
                        navigation::Change::Blocked => {
                            browser
                                .error
                                .replace(Some("Navegação bloqueada: use HTTP ou HTTPS."));
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        let weak = Rc::downgrade(&browser);
        let (tx, rx) = async_channel::bounded(1);
        // COM completes on the window's STA. Never pump Windows messages inside a GPUI update.
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &directory,
                None,
                &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                    move |status, env| {
                        let ready = tx.clone();
                        let result = status.and_then(|_| env.ok_or(Error::from(E_POINTER))).and_then(|env| env.CreateCoreWebView2Controller(hwnd, &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |status, controller| {
                let result = status.and_then(|_| controller.ok_or(Error::from(E_POINTER))).and_then(|controller| {
                    controller.SetIsVisible(false)?;
                    let web = controller.CoreWebView2()?;
                    navigation::secure(&web, events, document)?;
                    web.NavigateToString(w!("<!doctype html><html lang='pt-BR'><meta charset='utf-8'><meta name='color-scheme' content='light dark'><title>Preview do projeto</title><h1>Preview do projeto</h1><details><summary>Sobre o preview</summary>Página inicial do navegador do Phoenix.</details></html>"))?;
                    Ok(controller)
                });
                if let Err(e) = ready.try_send(result) && let Ok(controller) = e.into_inner() { controller.Close()?; }
                Ok(())
            }))));
                        if let Err(error) = result {
                            let _ = tx.try_send(Err(error));
                        }
                        Ok(())
                    },
                )),
            )?;
        }
        cx.spawn(async move |owner, cx| {
            let Ok(result) = rx.recv().await else { return };
            let Some(browser) = weak.upgrade() else {
                if let Ok(c) = result {
                    let _ = unsafe { c.Close() };
                }
                return;
            };
            let _ = owner.update(cx, |v, cx| {
                let active = v.browser.as_ref().is_some_and(|b| Rc::ptr_eq(b, &browser));
                match result {
                    Ok(controller) => {
                        let _ = browser.controller.set(controller);
                    }
                    Err(error) if active => {
                        v.browser_failure =
                            Some(format!("Não foi possível iniciar o WebView2: {error}"));
                        v.browser = None;
                    }
                    Err(_) => v.parked_browsers.retain(|_, b| !Rc::ptr_eq(b, &browser)),
                }
                cx.notify();
            });
        })
        .detach();
        Ok(browser)
    }
    pub(crate) fn hide(&self) {
        self.selection.take();
        if let Some(c) = self.controller.get() {
            let _ = unsafe { c.SetIsVisible(false) };
        }
        self.visible.set(false);
    }

    fn web(&self) -> Option<ICoreWebView2> {
        unsafe { self.controller.get()?.CoreWebView2().ok() }
    }

    fn navigate(&self, cx: &mut Context<crate::Phoenix>) {
        let raw = self.address.read(cx).value();
        let value = raw.trim();
        self.error.replace(if !navigation::allowed(value) {
            Some("Endereço inválido. Use HTTP ou HTTPS.")
        } else if self
            .web()
            .is_none_or(|w| unsafe { w.Navigate(&HSTRING::from(value)) }.is_err())
        {
            Some("Não foi possível navegar.")
        } else {
            None
        });
        cx.notify();
    }

    pub(crate) fn toolbar(&self, cx: &mut Context<crate::Phoenix>) -> Div {
        let mut bar = div().flex().items_center().gap_1().p_1();
        for (id, label, glyph) in [
            ("back", "Voltar", "‹"),
            ("forward", "Avançar", "›"),
            ("reload", "Recarregar", "↻"),
        ] {
            bar = bar.child(crate::chrome::tool_frame(id, label).child(glyph).on_click(
                cx.listener(move |v, _, _, _| {
                    if let Some(web) = v.browser.as_ref().and_then(|b| b.web()) {
                        unsafe {
                            match id {
                                "back" => {
                                    let _ = web.GoBack();
                                }
                                "forward" => {
                                    let _ = web.GoForward();
                                }
                                _ => {
                                    let _ = web.Reload();
                                }
                            }
                        }
                    }
                }),
            ));
        }
        bar = bar
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.address).aria_label("Endereço do navegador")),
            )
            .child(
                crate::chrome::tool_frame("go", "Abrir endereço")
                    .child("→")
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(b) = v.browser.clone() {
                            b.navigate(cx);
                        }
                    })),
            );
        let armed = self.selection.borrow().is_some();
        let label = if !armed {
            "Selecionar elemento"
        } else if self.preparing.get() {
            "Preparando seleção"
        } else {
            "Cancelar seleção"
        };
        bar = bar.child(
            crate::chrome::tool_frame("pick-element", label)
                .child(svg().path("icons/mouse-pointer-2.svg").size(px(16.)))
                .on_click(cx.listener(|v, _, w, cx| {
                    if let Some(browser) = v.browser.clone() {
                        browser.toggle_selection(v, w, cx);
                    }
                })),
        );
        div()
            .flex()
            .flex_col()
            .child(bar)
            .children(self.error.borrow().map(|s| {
                div()
                    .id("browser-alert")
                    .role(Role::Status)
                    .aria_label(s)
                    .child(s)
            }))
    }

    pub(crate) fn surface(self: &Rc<Self>, obscured: bool) -> impl IntoElement {
        let browser = self.clone();
        canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                let Some(controller) = browser.controller.get() else {
                    return;
                };
                let b = bounds.scale(w.scale_factor());
                let rect = RECT {
                    left: b.origin.x.0.round() as i32,
                    top: b.origin.y.0.round() as i32,
                    right: (b.origin.x.0 + b.size.width.0).round() as i32,
                    bottom: (b.origin.y.0 + b.size.height.0).round() as i32,
                };
                let preparing = browser.preparing.get() && browser.selection.borrow().is_some();
                let visible = !obscured
                    && !preparing
                    && rect.right > rect.left
                    && rect.bottom > rect.top
                    && !w.context_stack().iter().any(|c| c.contains("PopupMenu"));
                unsafe {
                    if visible
                        && browser.geometry.get() != Some(rect)
                        && controller.SetBounds(rect).is_ok()
                    {
                        browser.geometry.set(Some(rect));
                    }
                    if browser.visible.get() != visible && controller.SetIsVisible(visible).is_ok()
                    {
                        browser.visible.set(visible);
                    }
                }
            },
        )
        .size_full()
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Some(controller) = self.controller.take() {
            let _ = unsafe { controller.Close() };
        }
    }
}
