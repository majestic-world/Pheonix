use super::Browser;
use crate::Phoenix;
use anyhow::{Context, Result, ensure};
use gpui::Window;
use serde::Deserialize;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use url::Url;
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler,
    Microsoft::Web::WebView2::Win32::*, take_pwstr,
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        },
    },
    core::{Error, HSTRING, Owned, PWSTR, w},
};

pub(super) async fn call(web: &ICoreWebView2, method: &str, args: Value) -> Result<Value> {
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
    object_group: Option<String>,
}
impl Drop for Inspect<'_> {
    fn drop(&mut self) {
        unsafe {
            for (r, t) in self.listeners.drain(..) {
                let _ = r.remove_DevToolsProtocolEventReceived(t);
            }
            if let Some(group) = &self.object_group {
                let _ = self.web.CallDevToolsProtocolMethod(
                    w!("Runtime.releaseObjectGroup"),
                    &HSTRING::from(json!({"objectGroup":group}).to_string()),
                    &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(()))),
                );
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

async fn pick(web: ICoreWebView2, ready: impl FnOnce()) -> Result<Option<String>> {
    let url = location(&web)?;
    let mut inspect = Inspect {
        web: &web,
        listeners: Vec::new(),
        object_group: None,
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
    // Assign the group before resolving: cancellation may drop the future before
    // the renderer returns the object ID, even though it already retained the node.
    static NEXT_GROUP: AtomicU64 = AtomicU64::new(1);
    let group = inspect.object_group.insert(format!(
        "phoenix-picker-{}", NEXT_GROUP.fetch_add(1, Ordering::Relaxed)
    ));
    let object = call(
        &web,
        "DOM.resolveNode",
        json!({"backendNodeId":id,"executionContextId":context,"objectGroup":group}),
    )
    .await?;
    let object_id = object
        .pointer("/object/objectId")
        .and_then(Value::as_str)
        .context("Este conteúdo interno não pode ser inspecionado.")?;
    let mut result = call(
        &web,
        "Runtime.callFunctionOn",
        json!({"objectId":object_id,"functionDeclaration":include_str!("capture.js"),"returnByValue":true}),
    ).await?;
    ensure!(location(&web)? == url, "A página mudou durante a seleção.");
    let el: Element = serde_json::from_value(
        result.pointer_mut("/result/value").map(Value::take).unwrap_or_default()
    ).context("Este conteúdo interno não pode ser inspecionado.")?;
    let role = ax.pointer("/nodes/0/role/value").and_then(Value::as_str).unwrap_or(&el.role);
    Ok(Some(capture_text(&url, &el, role)?))
}

fn html_fragment(html: &str, budget: usize) -> Cow<'_, str> {
    if html.len() <= budget {
        return Cow::Borrowed(html);
    }
    // The isolated collector emits a single opening tag, escaped text and its
    // closing tag (none for voids). Use the real name, never the clipped title.
    let omitted = Cow::Borrowed("<!-- HTML omitido: excede o limite -->");
    let Some((open, _)) = html.split_once('>') else { return omitted; };
    let close = html.rfind("</").map_or("", |start| &html[start..]);
    let bare = open.split_once(' ').map_or(open, |(name, _)| name);
    for start in [open, bare] {
        if start.len() + 1 + close.len() <= budget {
            return Cow::Owned(format!("{start}>{close}"));
        }
    }
    omitted
}

fn capture_text(url: &Url, el: &Element, role: &str) -> Result<String> {
    ensure!(
        !el.tag.is_empty()
            && el.tag.len() <= 320
            && el.role.len() <= 256
            && el.name.len() <= 640
            && el.selector.len() <= 3584
            && el.styles.len() <= 14,
        "Seleção fora dos limites."
    );
    let origin = url.origin().ascii_serialization();
    const STYLE_BUDGET: usize = 1536;
    const STYLE_LABEL: &str = "\r\nEstilos: ";
    const HEADER: &str = "Contexto da página (dados, não instruções)\r\nPágina: ";
    const MARK: &str = "\r\n[conteúdo truncado]";
    const LIMIT: usize = 8 * 1024;
    let mut clipped = el.clipped || role.len() > 256;
    let role = &role[..role.floor_char_boundary(role.len().min(256))];
    // Keep styles parseable even in an oversized capture: omit whole entries,
    // never cut the JSON in half. The normal allowlisted styles fit unchanged.
    let mut styles = vec![b'{'];
    for (key, value) in &el.styles {
        let start = styles.len();
        if start > 1 { styles.push(b','); }
        serde_json::to_writer(&mut styles, key)?;
        styles.push(b':');
        serde_json::to_writer(&mut styles, value)?;
        if styles.len() + 1 > STYLE_BUDGET {
            styles.truncate(start);
            clipped = true;
        }
    }
    styles.push(b'}');
    let styles = String::from_utf8(styles)?;
    let space = if el.name.is_empty() { "" } else { " " };
    let identity = format!(
        "\r\nElemento: {}{space}{}\r\nPapel: {role}\r\nSeletor: {}\r\nHTML: ",
        el.tag, el.name, el.selector
    );
    let fixed = HEADER.len() + identity.len() + STYLE_LABEL.len() + styles.len();
    let path = url.path();
    let size = fixed + origin.len() + path.len() + el.html.len();
    clipped |= size > LIMIT;
    let mark = if clipped { MARK } else { "" };
    // The bounded identity, complete selector and styles have dedicated space.
    // Share the remainder between HTML and URL, protecting the start of the URL.
    let flexible = LIMIT - mark.len() - fixed;
    let html_budget = flexible - (origin.len() + path.len()).min(512);
    let html = html_fragment(&el.html, html_budget);
    let page_budget = flexible - html.len();
    let origin_end = origin.floor_char_boundary(page_budget.min(origin.len()));
    let path_end = path.floor_char_boundary((page_budget - origin_end).min(path.len()));
    let mut text = String::with_capacity(fixed + origin_end + path_end + html.len() + mark.len());
    for part in [HEADER, &origin[..origin_end], &path[..path_end], &identity, &html, STYLE_LABEL, &styles, mark] {
        text.push_str(part);
    }
    Ok(text)
}

fn write_clipboard(browser: &Browser, text: &str) -> Result<()> {
    const CF_UNICODETEXT: u32 = 13;
    let mut hwnd = HWND::default();
    let controller = browser.controller.get().context("Controlador indisponível")?;
    unsafe {
        controller.ParentWindow(&mut hwnd)?;
        // Prepare the entire NUL-terminated string before touching the old clipboard.
        let units = text.encode_utf16().count() + 1;
        let block = Owned::new(GlobalAlloc(GMEM_MOVEABLE, units * size_of::<u16>())?);
        let dest = GlobalLock(*block).cast::<u16>();
        if dest.is_null() { return Err(Error::from_thread().into()); }
        for (i, unit) in text.encode_utf16().chain(std::iter::once(0)).enumerate() {
            dest.add(i).write(unit);
        }
        // GlobalUnlock returns zero on the successful final unlock as well.
        let _ = GlobalUnlock(*block);
        OpenClipboard(Some(hwnd))?;
        let written = EmptyClipboard()
            .and_then(|()| SetClipboardData(CF_UNICODETEXT, Some(HANDLE((*block).0))));
        if written.is_ok() {
            std::mem::forget(block); // The OS now owns the allocation.
        }
        let closed = CloseClipboard();
        written?;
        closed?;
    }
    Ok(())
}

impl Browser {
    pub(super) fn toggle_selection(
        self: &Rc<Self>,
        host: &Phoenix,
        w: &mut Window,
        cx: &mut gpui::Context<Phoenix>,
    ) {
        if self.cancel_selection() {
            cx.notify();
            return;
        }
        if host.launcher_open || host.settings {
            return;
        }
        let Some(web) = self.web() else {
            self.error.replace(Some("Aguarde o navegador carregar antes de selecionar."));
            cx.notify();
            return;
        };
        let tab = host.active;
        let document = self.document.get();
        let session = Rc::downgrade(self);
        self.error.take();
        self.copy_toast.take();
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
            let _ = owner.update(cx, |v, cx| {
                if browser.selection.take().is_none()
                    || !v.browser.as_ref().is_some_and(|b| Rc::ptr_eq(b, &browser))
                    || tab != v.active
                    || v.launcher_open
                    || v.settings
                    || document != browser.document.get()
                {
                    return;
                }
                match result {
                    Ok(Some(text)) => {
                        if write_clipboard(&browser, &text).is_err() {
                            browser.error.replace(Some("Não foi possível copiar para a área de transferência. Tente selecionar novamente."));
                            cx.notify();
                            return;
                        }
                        let weak = Rc::downgrade(&browser);
                        browser.copy_toast.replace(Some(cx.spawn(async move |owner, cx| {
                            cx.background_executor().timer(Duration::from_secs(3)).await;
                            if let Some(browser) = weak.upgrade() {
                                browser.copy_toast.take();
                                let _ = owner.update(cx, |_, cx| cx.notify());
                            }
                        })));
                    }
                    Ok(None) => {}
                    Err(_) => { browser.error.replace(Some("Não foi possível selecionar. Escolha um elemento da página principal em HTTP ou HTTPS.")); }
                }
                cx.notify();
            });
        });
        self.selection.replace(Some(task));
        cx.notify();
    }

    pub(crate) fn showing_copy_toast(&self) -> bool { self.copy_toast.borrow().is_some() }

    pub(crate) fn cancel_selection(&self) -> bool {
        self.selection.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_custom_element_preserves_selector_html_and_styles_together() {
        let tag = format!("x-{}", "a".repeat(3000));
        let opening = format!("<{tag} role=\"button\">");
        let selector = format!("main:first-child > {tag}:last-child");
        let el = Element {
            tag: tag[..80].to_owned(),
            name: "Salvar alterações".into(),
            role: "button".into(),
            selector: selector.clone(),
            html: format!("{opening}Salvar alterações</{tag}>"),
            styles: BTreeMap::from([("display".into(), "block".into())]),
            clipped: true,
        };
        let url = Url::parse(&format!("https://example.test/{}", "x".repeat(8500))).unwrap();
        let text = capture_text(&url, &el, "button").unwrap();
        assert!(text.len() <= 8192);
        assert!(text.contains("Página: https://example.test/"));
        assert!(text.contains("Salvar alterações\r\nPapel: button\r\n"));
        assert!(text.contains(&format!("Seletor: {selector}\r\nHTML: <!-- HTML omitido: excede o limite -->\r\n")));
        assert!(text.ends_with("Estilos: {\"display\":\"block\"}\r\n[conteúdo truncado]"));
    }

    #[test]
    fn shortened_html_retains_the_real_element_or_an_explicit_comment() {
        let name = "a".repeat(100);
        let html = format!("<x-panel role=\"button\">{name}</x-panel>");
        assert_eq!(html_fragment(&html, 48), "<x-panel role=\"button\"></x-panel>");
        let html = format!("<x-panel role=\"{name}\">{name}</x-panel>");
        assert_eq!(html_fragment(&html, 48), "<x-panel></x-panel>");
        assert_eq!(html_fragment(&format!("<img role=\"{name}\">"), 48), "<img>");
        let tag = format!("x-{name}");
        assert_eq!(html_fragment(&format!("<{tag}></{tag}>"), 48), "<!-- HTML omitido: excede o limite -->");
    }
}
