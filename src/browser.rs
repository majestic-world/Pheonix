mod host;
mod devices;
mod navigation;
mod picker;
use gpui::{prelude::*, *};
use gpui_kit::component::{
    input::{Input, InputEvent, InputState},
    tooltip::Tooltip,
};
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
    Win32::UI::{Input::KeyboardAndMouse::{GetFocus, SetFocus}, WindowsAndMessaging::GetForegroundWindow},
    core::{Error, HSTRING, PCWSTR},
};

enum BrowserCommand {
    Open(url::Url),
    Back,
    Forward,
    Reload,
}

pub(crate) struct Browser {
    controller: OnceCell<ICoreWebView2Controller>,
    closed: Cell<bool>,
    title: RefCell<SharedString>,
    geometry: Cell<Option<RECT>>,
    preview: devices::Preview,
    visible: Cell<bool>,
    address: Entity<InputState>,
    // The field can contain an unsubmitted draft while the document changes URL.
    address_baseline: RefCell<SharedString>,
    current_url: RefCell<Option<SharedString>>,
    pending: RefCell<Option<BrowserCommand>>,
    input_error: Cell<Option<&'static str>>,
    error: RefCell<Option<&'static str>>,
    copy_toast: RefCell<Option<Task<()>>>,
    _enter: Subscription,
    selection: RefCell<Option<Task<()>>>,
    preparing: Cell<bool>,
    document: Rc<Cell<u64>>,
}

impl Browser {
    pub(crate) fn open(
        tab: u64,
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
            cx.new(|cx| InputState::new(window, cx).placeholder("Pesquise ou digite uma URL"));
        let enter = cx.subscribe_in(&address, window, |v, field, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. })
                && let Some(b) = &v.browser
                && field == &b.address
            {
                b.navigate(cx);
            }
        });
        let browser = Rc::new(Self {
            controller: OnceCell::new(),
            closed: Cell::new(false),
            title: RefCell::new("Navegador".into()),
            geometry: Cell::new(None),
            preview: devices::Preview::default(),
            visible: Cell::new(false),
            address,
            address_baseline: RefCell::default(),
            current_url: RefCell::default(),
            pending: RefCell::default(),
            input_error: Cell::default(),
            error: RefCell::default(),
            copy_toast: RefCell::default(),
            _enter: enter,
            selection: RefCell::default(),
            preparing: Cell::new(false),
            document: Rc::new(Cell::new(0)),
        });
        let (events, changes) = async_channel::unbounded();
        let session = Rc::downgrade(&browser);
        cx.spawn_in(window, async move |owner, cx| {
            while let Ok(change) = changes.recv().await {
                let Some(browser) = session.upgrade().filter(|b| !b.closed.get()) else {
                    break;
                };
                let _ = owner.update_in(cx, |v, w, cx| {
                    let show = v.active == tab || (matches!(&change, navigation::Change::Title(_))
                        && v.tabs.iter().any(|t| t.id == tab));
                    match change {
                        navigation::Change::Host(event) => {
                            browser.handle_host(event, tab, v, w, cx);
                            return;
                        }
                        navigation::Change::Navigating => {
                            browser.selection.take();
                        }
                        navigation::Change::Address(url) => {
                            browser.error.replace(None);
                            let url = navigation::allowed(&url).then(|| SharedString::from(url));
                            let value = url.clone().unwrap_or_default();
                            *browser.current_url.borrow_mut() = url;
                            if browser.address.read(cx).value() == *browser.address_baseline.borrow() {
                                browser.address.update(cx, |s, cx| s.set_value(value.clone(), w, cx));
                                browser.address_baseline.replace(value);
                            }
                        }
                        navigation::Change::Title(title) => {
                            let title = title.trim();
                            browser.title.replace(if title.is_empty() {
                                "Navegador".into()
                            } else {
                                title[..title.floor_char_boundary(256)].to_owned().into()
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
                    if show { cx.notify(); }
                });
            }
        })
        .detach();
        let weak = Rc::downgrade(&browser);
        let creating = weak.clone();
        let attaching = weak.clone();
        let (tx, rx) = async_channel::bounded(1);
        // COM completes on the window's STA. Never pump Windows messages inside a GPUI update.
        unsafe {
            let ready = tx.clone();
            let on_controller = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |status, controller| {
                let result = status
                    .and_then(|_| controller.ok_or_else(|| Error::from(E_POINTER)))
                    .and_then(|controller| match attaching.upgrade().filter(|b| !b.closed.get()) {
                        Some(browser) => browser.attach_controller(controller, events),
                        None => controller.Close(),
                    });
                let _ = ready.try_send(result);
                Ok(())
            }));
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &directory,
                None,
                &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                    move |status, env| {
                        // An environment request cannot be aborted once issued; a closed tab
                        // must never turn a late environment into a new browser controller.
                        if creating.upgrade().is_none_or(|b| b.closed.get()) { return Ok(()); }
                        let result = status
                            .and_then(|_| env.ok_or_else(|| Error::from(E_POINTER)))
                            .and_then(|env| env.CreateCoreWebView2Controller(hwnd, &on_controller));
                        if let Err(error) = result {
                            let _ = tx.try_send(Err(error));
                        }
                        Ok(())
                    },
                )),
            )?;
        }
        cx.spawn_in(window, async move |owner, cx| {
            let Ok(result) = rx.recv().await else { return };
            let Some(browser) = weak.upgrade().filter(|b| !b.closed.get()) else { return };
            let _ = owner.update_in(cx, |v, w, cx| {
                if let Err(error) = result {
                    if browser.address.focus_handle(cx).is_focused(w) {
                        w.focus(&v.workspace_focus, cx);
                    }
                    v.browser_start_failed(tab, &browser, format!("Não foi possível iniciar o WebView2: {error}"));
                }
                cx.notify();
            });
        })
        .detach();
        Ok(browser)
    }

    fn attach_controller(
        &self,
        controller: ICoreWebView2Controller,
        events: async_channel::Sender<navigation::Change>,
    ) -> windows::core::Result<()> {
        let configured = unsafe {
            (|| {
                controller.SetIsVisible(false)?;
                let web = controller.CoreWebView2()?;
                Self::install_host(&controller, &web, events.clone())?;
                navigation::secure(&web, events, self.document.clone())?;
                if !self.preview.profile_pending()
                    && let Some(BrowserCommand::Open(url)) = self.pending.take()
                {
                    web.Navigate(&HSTRING::from(url.as_str()))
                } else {
                    web.NavigateToString(&HSTRING::from(include_str!("browser/start.html")))
                }
            })()
        };
        if let Err(error) = configured {
            let _ = unsafe { controller.Close() };
            return Err(error);
        }
        let _ = self.controller.set(controller);
        Ok(())
    }

    pub(crate) fn title(&self) -> SharedString { self.title.borrow().clone() }

    pub(crate) fn ready(&self) -> bool { self.controller.get().is_some() }

    // GPUI tracks logical focus separately from WebView2's native child HWND.
    // Return keyboard input to our window on chrome clicks, never activate a background app.
    pub(crate) fn focus_host(w: &Window) {
        let Ok(handle) = HasWindowHandle::window_handle(w) else { return };
        let RawWindowHandle::Win32(raw) = handle.as_raw() else { return };
        let hwnd = HWND(raw.hwnd.get() as _);
        unsafe {
            if GetForegroundWindow() == hwnd && GetFocus() != hwnd {
                let _ = SetFocus(Some(hwnd));
            }
        }
    }

    pub(crate) fn focus_address(&self, w: &mut Window, cx: &mut App) {
        Self::focus_host(w);
        self.address.update(cx, |field, cx| field.focus(w, cx));
    }

    pub(crate) fn close(&self) {
        if self.closed.replace(true) { return; }
        self.hide();
        if let Some(controller) = self.controller.get() {
            let _ = unsafe { controller.Close() };
        }
    }

    pub(crate) fn hide(&self) {
        self.selection.take();
        if self.visible.get() && let Some(c) = self.controller.get()
            && unsafe { c.SetIsVisible(false) }.is_ok()
        {
            self.visible.set(false);
        }
    }

    fn web(&self) -> Option<ICoreWebView2> {
        unsafe { self.controller.get()?.CoreWebView2().ok() }
    }

    pub(crate) fn process_id(&self) -> Option<u32> {
        let mut pid = 0;
        unsafe { self.web()?.BrowserProcessId(&mut pid).ok()?; }
        (pid != 0).then_some(pid)
    }

    pub(crate) fn last_url(&self) -> Option<String> { self.current_url.borrow().as_ref().map(ToString::to_string) }

    pub(crate) fn restore_url(&self, url: String) {
        if let Ok(target) = url::Url::parse(&url) {
            self.current_url.replace(Some(url.into()));
            self.pending.replace(Some(BrowserCommand::Open(target)));
        }
    }

    fn flush_navigation(&self) {
        if self.preview.profile_pending() { return; }
        let Some(web) = self.web() else { return };
        let Some(command) = self.pending.take() else { return };
        let result = unsafe {
            match command {
                BrowserCommand::Open(url) => web.Navigate(&HSTRING::from(url.as_str())),
                BrowserCommand::Back => web.GoBack(),
                BrowserCommand::Forward => web.GoForward(),
                BrowserCommand::Reload => web.Reload(),
            }
        };
        if result.is_err() { self.error.replace(Some("Não foi possível navegar.")); }
    }

    fn navigate(&self, cx: &mut Context<crate::Phoenix>) {
        let raw = self.address.read(cx).value();
        if let Some(url) = navigation::typed_url(&raw) {
            self.address_baseline.replace(raw);
            self.input_error.set(None);
            self.error.take();
            self.pending.replace(Some(BrowserCommand::Open(url)));
            self.flush_navigation();
        } else {
            self.input_error.set(Some("Endereço inválido. Use HTTP ou HTTPS."));
        }
        cx.notify();
    }

    pub(crate) fn toolbar(self: &Rc<Self>, cx: &mut Context<crate::Phoenix>) -> Div {
        let mut bar = div().flex().items_center().gap_1().p_1();
        for (id, label, glyph) in [
            ("back", "Voltar", "‹"),
            ("forward", "Avançar", "›"),
            ("reload", "Recarregar", "↻"),
        ] {
            bar = bar.child(crate::chrome::tool_frame(id, label).child(glyph).on_click(
                cx.listener(move |v, _, _, cx| {
                    if let Some(browser) = &v.browser {
                        if !browser.ready() { return; }
                        browser.pending.replace(Some(match id {
                            "back" => BrowserCommand::Back,
                            "forward" => BrowserCommand::Forward,
                            _ => BrowserCommand::Reload,
                        }));
                        browser.input_error.set(None);
                        browser.flush_navigation();
                        cx.notify();
                    }
                }),
            ));
        }
        bar = bar
            .child(self.device_selector())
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
        let tip = if armed {
            "Cancelar seleção (Esc)"
        } else {
            "Selecionar um elemento para copiar seu contexto"
        };
        let color = rgb(if armed { crate::theme::palette().accent } else { crate::theme::palette().text });
        bar = bar.child(
            crate::chrome::tool_frame("pick-element", label)
                .aria_description(tip)
                .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
                .child(svg().path("icons/square-mouse-pointer.svg").size(px(16.)).flex_none().text_color(color))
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
            .children([self.input_error.get(), *self.error.borrow(), self.preview.error()]
                .into_iter().enumerate().filter_map(|(i, error)| error.map(|s| (i, s))).map(|(i, s)| {
                div()
                    .id(("browser-alert", i))
                    .role(Role::Status)
                    .aria_label(s)
                    .child(s)
            }))
    }

    pub(crate) fn surface(self: &Rc<Self>, obscured: bool) -> impl IntoElement {
        let browser = self.clone();
        canvas(
            |_, _, _| (),
            move |bounds, _, w, cx| {
                let Some(controller) = browser.controller.get() else {
                    return;
                };
                let inspecting = browser.selection.borrow().is_some();
                let (viewport, layout) = browser.preview.fit(bounds, inspecting);
                let b = viewport.scale(w.scale_factor());
                let rect = RECT {
                    left: b.origin.x.0.round() as i32,
                    top: b.origin.y.0.round() as i32,
                    right: (b.origin.x.0 + b.size.width.0).round() as i32,
                    bottom: (b.origin.y.0 + b.size.height.0).round() as i32,
                };
                let preparing = browser.preparing.get() && inspecting;
                let visible = !obscured
                    && !browser.preview.menu_open.get()
                    && !preparing
                    && rect.right > rect.left
                    && rect.bottom > rect.top
                    && !w.context_stack().iter().any(|c| c.contains("PopupMenu"));
                if visible {
                    browser.sync_device(layout, w, cx);
                }
                let visible = visible && !browser.preview.profile_pending();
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
                        if visible { browser.parent_moved(); }
                    }
                }
            },
        )
        .size_full()
    }
}
