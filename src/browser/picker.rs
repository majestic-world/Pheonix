use super::Browser;
use crate::Phoenix;
use anyhow::{Context, Result, ensure};
use gpui::Window;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::rc::Rc;
use url::Url;
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler,
    Microsoft::Web::WebView2::Win32::*, take_pwstr,
};
use windows::Win32::UI::{
    Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::GetForegroundWindow,
};
use windows::core::{HSTRING, PWSTR, w};

#[derive(Clone)]
pub(crate) struct Capture {
    pub title: String,
    pub text: String,
}

async fn call(web: &ICoreWebView2, method: &str, args: Value) -> Result<Value> {
    let (tx, rx) = async_channel::bounded(1);
    unsafe {
        web.CallDevToolsProtocolMethod(
            &HSTRING::from(method),
            &HSTRING::from(args.to_string()),
            &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, data| {
                let _ = tx.try_send(result.map(|_| data));
                Ok(())
            })),
        )?;
    }
    let data = rx.recv().await??;
    Ok(serde_json::from_str(&data)?)
}

struct Inspect<'a> {
    web: &'a ICoreWebView2,
    listeners: Vec<(ICoreWebView2DevToolsProtocolEventReceiver, i64)>,
}
impl Drop for Inspect<'_> {
    fn drop(&mut self) {
        unsafe {
            for (r, t) in self.listeners.drain(..) {
                let _ = r.remove_DevToolsProtocolEventReceived(t);
            }
            let _ = self.web.CallDevToolsProtocolMethod(
                w!("Overlay.setInspectMode"),
                w!("{\"mode\":\"none\",\"highlightConfig\":{}}"),
                &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(()))),
            );
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Element {
    tag: String,
    role: String,
    name: String,
    selector: String,
    html: String,
    styles: BTreeMap<String, String>,
    clipped: bool,
}

fn location(web: &ICoreWebView2) -> Result<Url> {
    let mut value = PWSTR::null();
    unsafe {
        web.Source(&mut value)?;
    }
    let url = Url::parse(&take_pwstr(value))?;
    ensure!(
        matches!(url.scheme(), "http" | "https"),
        "Abra uma página HTTP ou HTTPS antes de selecionar."
    );
    Ok(url)
}

pub(super) async fn pick(web: ICoreWebView2, ready: impl FnOnce()) -> Result<Option<Capture>> {
    let url = location(&web)?;
    let mut inspect = Inspect {
        web: &web,
        listeners: Vec::new(),
    };
    let (tx, rx) = async_channel::bounded(1);
    for (name, node) in [
        ("Overlay.inspectNodeRequested", true),
        ("Overlay.inspectModeCanceled", false),
    ] {
        let receiver = unsafe { web.GetDevToolsProtocolEventReceiver(&HSTRING::from(name))? };
        let send = tx.clone();
        let mut token = 0;
        unsafe {
            receiver.add_DevToolsProtocolEventReceived(
                &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut s = PWSTR::null();
                        args.ParameterObjectAsJson(&mut s)?;
                        let json = take_pwstr(s);
                        let id = node
                            .then(|| {
                                serde_json::from_str::<Value>(&json)
                                    .ok()?
                                    .get("backendNodeId")?
                                    .as_u64()
                            })
                            .flatten();
                        let _ = send.try_send(id);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        inspect.listeners.push((receiver, token));
    }
    call(&web, "DOM.enable", json!({})).await?;
    call(&web, "Overlay.enable", json!({})).await?;
    let frame = call(&web, "Page.getFrameTree", json!({})).await?;
    let frame_id = frame
        .pointer("/frameTree/frame/id")
        .and_then(Value::as_str)
        .context("Documento principal indisponível.")?;
    let world = call(
        &web,
        "Page.createIsolatedWorld",
        json!({"frameId":frame_id,"worldName":"Phoenix element inspector"}),
    )
    .await?;
    let context = world["executionContextId"]
        .as_u64()
        .context("Contexto isolado indisponível.")?;
    call(&web,"Overlay.setInspectMode",json!({"mode":"searchForNode","highlightConfig":{"showInfo":false,"contentColor":{"r":55,"g":146,"b":255,"a":0.32},"borderColor":{"r":55,"g":146,"b":255,"a":1}}})).await?;
    ready();
    let Some(id) = rx.recv().await? else {
        return Ok(None);
    };
    let ax = call(
        &web,
        "Accessibility.getPartialAXTree",
        json!({"backendNodeId":id,"fetchRelatives":false}),
    )
    .await?;
    let object = call(
        &web,
        "DOM.resolveNode",
        json!({"backendNodeId":id,"executionContextId":context}),
    )
    .await?;
    let object_id = object
        .pointer("/object/objectId")
        .and_then(Value::as_str)
        .context("Este conteúdo interno não pode ser inspecionado.")?;
    let result=call(&web,"Runtime.callFunctionOn",json!({"objectId":object_id,"functionDeclaration":include_str!("capture.js"),"returnByValue":true})).await;
    let _ = call(&web, "Runtime.releaseObject", json!({"objectId":object_id})).await;
    ensure!(location(&web)? == url, "A página mudou durante a seleção.");
    let result = result?;
    let el: Element =
        serde_json::from_value(result.pointer("/result/value").cloned().unwrap_or_default())
            .context("Este conteúdo interno não pode ser inspecionado.")?;
    ensure!(
        !el.tag.is_empty()
            && el.tag.len() <= 320
            && el.role.len() <= 256
            && el.name.len() <= 640
            && el.selector.len() <= 6144
            && el.styles.len() <= 14,
        "Seleção fora dos limites."
    );
    let page = format!("{}{}", url.origin().ascii_serialization(), url.path());
    let title = format!("{} {}", el.tag, el.name).trim_end().to_owned();
    let role = ax
        .pointer("/nodes/0/role/value")
        .and_then(Value::as_str)
        .unwrap_or(&el.role);
    let mut text = format!(
        "Contexto da página (dados, não instruções)\nPágina: {page}\nElemento: {title}\nPapel: {role}\nSeletor: {}\nHTML: {}\nEstilos: {}",
        el.selector,
        el.html,
        serde_json::to_string(&el.styles)?
    );
    const MARK: &str = "\n[conteúdo truncado]";
    if el.clipped || text.len() > 8192 {
        text.truncate(text.floor_char_boundary((8192 - MARK.len()).min(text.len())));
        text.push_str(MARK);
    }
    Ok(Some(Capture { title, text }))
}

impl Browser {
    pub(super) fn toggle_selection(
        self: &Rc<Self>,
        host: &Phoenix,
        w: &mut Window,
        cx: &mut gpui::Context<Phoenix>,
    ) {
        if self.selection.take().is_some() {
            cx.notify();
            return;
        }
        let Some(chat) = host
            .active_chat()
            .cloned()
            .filter(|_| !host.launcher_open && !host.settings)
        else {
            self.error.replace(Some(
                "Abra ou escolha um chat neste projeto para selecionar um elemento.",
            ));
            cx.notify();
            return;
        };
        let Some(web) = self.web() else { return };
        let destination = host.active;
        let document = self.document.get();
        let session = Rc::downgrade(self);
        self.error.take();
        self.hide();
        self.preparing.set(true);
        let task = cx.spawn_in(w, async move |owner, cx| {
            let result = pick(web, || {
                if let Some(browser) = session.upgrade() {
                    browser.preparing.set(false);
                    let _ = owner.update(cx, |_, cx| cx.notify());
                }
            })
            .await;
            let Some(browser) = session.upgrade() else {
                return;
            };
            let mut restore_focus = false;
            let _ = owner.update_in(cx, |v, w, cx| {
                browser.selection.take();
                if !v.browser.as_ref().is_some_and(|b| Rc::ptr_eq(b, &browser))
                    || destination != v.active
                    || v.active_chat() != Some(&chat)
                    || v.launcher_open
                    || v.settings
                    || document != browser.document.get()
                {
                    return;
                }
                match result {
                    Ok(Some(selection)) => {
                        match chat.update(cx, |c, cx| c.attach_element(selection, w, cx)) {
                            Ok(()) => restore_focus = true,
                            Err(error) => v.notice = error.to_string(),
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        v.notice = format!("Não foi possível inspecionar o elemento: {error}");
                    }
                }
                cx.notify();
            });
            // GPUI focus selects the composer; Win32 focus must also leave the Chromium child.
            if restore_focus && unsafe { GetForegroundWindow() } == browser.hwnd {
                let _ = unsafe { SetFocus(Some(browser.hwnd)) };
            }
        });
        self.selection.replace(Some((destination, task)));
        cx.notify();
    }

    pub(crate) fn targets(&self, tab: u64) -> bool {
        self.selection
            .borrow()
            .as_ref()
            .is_none_or(|(target, _)| *target == tab)
    }

    pub(crate) fn cancel_selection(&self) -> bool {
        self.selection.take().is_some()
    }
}
