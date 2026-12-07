use async_channel::Sender;
use std::cell::Cell;
use std::rc::Rc;
use url::Url;
use webview2_com::{
    DocumentTitleChangedEventHandler, DownloadStartingEventHandler, LaunchingExternalUriSchemeEventHandler,
    Microsoft::Web::WebView2::Win32::*, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, SourceChangedEventHandler, take_pwstr,
};
use windows::core::{BOOL, Interface, PWSTR, Result};

pub(super) enum Change {
    Host(super::host::Event),
    Navigating,
    Address(String),
    Title(String),
    Loaded,
    Failed,
    Blocked,
}

pub(super) fn allowed(s: &str) -> bool {
    Url::parse(s).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
}

// Interpret only submitted address-bar text; page-initiated navigations never become searches.
pub(super) fn typed_url(input: &str) -> Option<Url> {
    let input = input.trim();
    let authority = input.split(['/', '?', '#']).next()?;
    if input.is_empty() || input.starts_with(['/', '\\']) { return None; }
    if matches!(input.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic()) {
        return None;
    }
    if authority.eq_ignore_ascii_case("http:") || authority.eq_ignore_ascii_case("https:") {
        return Url::parse(input).ok().filter(Url::has_host);
    }
    // Backslashes and explicit relative-path prefixes are never useful in a search fallback.
    if input.contains('\\') || input.starts_with("./") || input.starts_with("../") { return None; }
    if !authority.contains(char::is_whitespace) {
        if authority.ends_with(':') || authority.contains('@') { return None; }
        if authority.eq_ignore_ascii_case("localhost") || authority.contains(['.', ':', '['])
            || (!input.contains(char::is_whitespace) && input[authority.len()..].starts_with('/'))
        {
            return Url::parse(&format!("http://{input}")).ok().filter(Url::has_host);
        }
    }
    let mut search = Url::parse("https://www.google.com/search").expect("valid Google search URL");
    search.query_pairs_mut().append_pair("q", input);
    Some(search)
}

#[cfg(test)]
mod tests {
    use super::typed_url;

    #[test]
    fn address_bar_defaults_to_http_and_preserves_explicit_schemes() {
        for (input, expected) in [
            (" google.com ", "http://google.com/"),
            ("localhost:5173/app?q=1#top", "http://localhost:5173/app?q=1#top"),
            ("[::1]:8000", "http://[::1]:8000/"),
            ("http://dev.local", "http://dev.local/"),
            ("HTTPS://example.org/path", "https://example.org/path"),
        ] {
            assert_eq!(typed_url(input).unwrap().as_str(), expected);
        }
        for input in ["", "file:///C:/Windows", "javascript:alert(1)", "about:blank", "/path",
                      r"C:\Meu Projeto\README.md", "D:/Outra Pasta/arquivo", r"\\servidor\pasta",
                      r".\Meu Projeto\README.md", "../Meu Projeto/README.md", r"Meu Projeto\README.md"] {
            assert!(typed_url(input).is_none(), "{input}");
        }
    }

    #[test]
    fn text_is_a_single_google_query_parameter() {
        for query in ["ferrugem", "programação em Rust", "C# & C++", "como abrir google.com?", "CI/CD para iniciantes"] {
            let url = typed_url(query).unwrap();
            assert_eq!(url.origin().ascii_serialization(), "https://www.google.com");
            assert_eq!(url.path(), "/search");
            assert_eq!(url.query_pairs().collect::<Vec<_>>(), vec![("q".into(), query.into())]);
        }
    }
}

pub(super) fn secure(
    web: &ICoreWebView2,
    tx: Sender<Change>,
    document: Rc<Cell<u64>>,
) -> Result<()> {
    let mut token = 0;
    unsafe {
        let settings = web.Settings()?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        let initial = Cell::new(true);
        let events = tx.clone();
        let address_document = document.clone();
        web.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    document.set(document.get().wrapping_add(1));
                    let _ = events.try_send(Change::Navigating);
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    let uri = take_pwstr(uri);
                    // NavigateToString sends the trusted start page as the first data URI.
                    let welcome = initial.replace(false)
                        && (uri == "about:blank" || uri.starts_with("data:text/html"));
                    if !(allowed(&uri) || welcome) {
                        args.SetCancel(true)?;
                        let _ = events.try_send(Change::Blocked);
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.add_FrameNavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    if !allowed(&take_pwstr(uri)) {
                        args.SetCancel(true)?;
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, a| {
                if let Some(a) = a {
                    a.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, a| {
                if let Some(a) = a {
                    a.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(|_, a| {
                if let Some(a) = a {
                    a.SetCancel(true)?;
                    a.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.cast::<ICoreWebView2_18>()?
            .add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, a| {
                    if let Some(a) = a {
                        a.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        let events = tx.clone();
        web.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |web, _| {
                if let Some(web) = web {
                    address_document.set(address_document.get().wrapping_add(1));
                    let _ = events.try_send(Change::Navigating);
                    let mut uri = PWSTR::null();
                    web.Source(&mut uri)?;
                    let _ = events.try_send(Change::Address(take_pwstr(uri)));
                }
                Ok(())
            })),
            &mut token,
        )?;
        let events = tx.clone();
        web.add_DocumentTitleChanged(
            &DocumentTitleChangedEventHandler::create(Box::new(move |web, _| {
                if let Some(web) = web {
                    let mut title = PWSTR::null();
                    web.DocumentTitle(&mut title)?;
                    let _ = events.try_send(Change::Title(take_pwstr(title)));
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut ok = BOOL(0);
                    args.IsSuccess(&mut ok)?;
                    if ok.as_bool() {
                        let _ = tx.try_send(Change::Loaded);
                    } else {
                        let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                        args.WebErrorStatus(&mut status)?;
                        if status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                            let _ = tx.try_send(Change::Failed);
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}
