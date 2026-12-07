use gpui::{prelude::*, *};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{cell::{Cell, OnceCell}, path::PathBuf, rc::Rc};
use webview2_com::{CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler, Microsoft::Web::WebView2::Win32::*};
use windows::{Win32::Foundation::{E_POINTER, HWND, RECT}, core::{Error, HSTRING, PCWSTR, w}};

pub(crate) struct Browser {
    controller: OnceCell<ICoreWebView2Controller>,
    geometry: Cell<Option<RECT>>,
    visible: Cell<bool>,
}

impl Browser {
    pub(crate) fn open(window: &Window, cx: &mut Context<crate::Phoenix>) -> anyhow::Result<Rc<Self>> {
        let handle = HasWindowHandle::window_handle(window).map_err(|e| anyhow::anyhow!("{e}"))?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else { anyhow::bail!("Janela Windows necessária") };
        let hwnd = HWND(handle.hwnd.get() as _);
        let root = std::env::var_os("LOCALAPPDATA").ok_or_else(|| anyhow::anyhow!("LOCALAPPDATA indisponível"))?;
        let directory = HSTRING::from(PathBuf::from(root).join("Phoenix IDE").join("WebView2").as_os_str());
        let browser = Rc::new(Self { controller: OnceCell::new(), geometry: Cell::new(None), visible: Cell::new(false) });
        let weak = Rc::downgrade(&browser);
        let (tx, rx) = async_channel::bounded(1);
        // COM completes on the window's STA. Never pump Windows messages inside a GPUI update.
        unsafe { CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &directory, None, &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
            let ready = tx.clone();
            let result = status.and_then(|_| env.ok_or(Error::from(E_POINTER))).and_then(|env| env.CreateCoreWebView2Controller(hwnd, &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |status, controller| {
                let result = status.and_then(|_| controller.ok_or(Error::from(E_POINTER))).and_then(|controller| {
                    controller.SetIsVisible(false)?;
                    let web = controller.CoreWebView2()?;
                    web.Settings()?.SetIsWebMessageEnabled(false)?;
                    web.NavigateToString(w!("<!doctype html><html lang='pt-BR'><meta charset='utf-8'><meta name='color-scheme' content='light dark'><title>Preview do projeto</title><h1>Preview do projeto</h1><details><summary>Sobre o preview</summary>Página inicial do navegador do Phoenix.</details></html>"))?;
                    Ok(controller)
                });
                if let Err(e) = ready.try_send(result) && let Ok(controller) = e.into_inner() { controller.Close()?; }
                Ok(())
            }))));
            if let Err(error) = result { let _ = tx.try_send(Err(error)); }
            Ok(())
        })))?; }
        cx.spawn(async move |owner, cx| {
            let Ok(result) = rx.recv().await else { return };
            let Some(browser) = weak.upgrade() else {
                if let Ok(c) = result { let _ = unsafe { c.Close() }; }
                return;
            };
            let _ = owner.update(cx, |v, cx| {
                if !v.browser.as_ref().is_some_and(|active| Rc::ptr_eq(active, &browser)) {
                    if let Ok(controller) = result { let _ = unsafe { controller.Close() }; }
                    return;
                }
                match result {
                    Ok(controller) => { let _ = browser.controller.set(controller); }
                    Err(error) => { v.notice = format!("Não foi possível iniciar o WebView2: {error}"); v.browser = None; }
                }
                cx.notify();
            });
        }).detach();
        Ok(browser)
    }

    pub(crate) fn surface(self: &Rc<Self>, obscured: bool) -> impl IntoElement {
        let browser = self.clone();
        canvas(|_, _, _| (), move |bounds, _, w, _| {
            let Some(controller) = browser.controller.get() else { return };
            let b = bounds.scale(w.scale_factor());
            let rect = RECT { left: b.origin.x.0.round() as i32, top: b.origin.y.0.round() as i32, right: (b.origin.x.0 + b.size.width.0).round() as i32, bottom: (b.origin.y.0 + b.size.height.0).round() as i32 };
            let visible = !obscured && rect.right > rect.left && rect.bottom > rect.top && !w.context_stack().iter().any(|c| c.contains("PopupMenu"));
            unsafe {
                if visible && browser.geometry.get() != Some(rect) && controller.SetBounds(rect).is_ok() { browser.geometry.set(Some(rect)); }
                if browser.visible.get() != visible && controller.SetIsVisible(visible).is_ok() { browser.visible.set(visible); }
            }
        }).size_full()
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Some(controller) = self.controller.take() { let _ = unsafe { controller.Close() }; }
    }
}
