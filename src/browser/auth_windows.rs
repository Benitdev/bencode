//! A site's HTTP sign-in on Windows (Basic, Digest, NTLM), asked in the
//! app's own form as on macOS (`auth.rs`). WebView2 raises
//! `BasicAuthenticationRequested`; the request is held by a deferral while
//! the app asks the user, then gets the answer, or is cancelled (the
//! server's own 401 page). The answer stays with WebView2 for the session,
//! never written anywhere.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2_10, ICoreWebView2BasicAuthenticationRequestedEventArgs,
    ICoreWebView2Deferral,
};
use webview2_com::{BasicAuthenticationRequestedEventHandler, CoTaskMemPWSTR};
use windows::core::{HSTRING, Interface as _, PWSTR};
use wry::WebViewExtWindows as _;

use super::page::SignIn as Challenge;

/// A request WebView2 waits on.
struct Waiting {
    args: ICoreWebView2BasicAuthenticationRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    host: String,
}

struct Watched {
    ask: Box<dyn Fn(Challenge)>,
    waiting: Vec<Waiting>,
    /// Sites answered this session: asking again means the answer failed.
    answered: HashSet<String>,
    token: i64,
}

thread_local! {
    /// By the page's `ICoreWebView2`; WebView2 calls back on the UI thread,
    /// where pages are built.
    static VIEWS: RefCell<HashMap<usize, Watched>> = RefCell::new(HashMap::new());
}

fn key(view: &wry::WebView) -> (usize, ICoreWebView2) {
    let webview = view.webview();
    (webview.as_raw() as usize, webview)
}

/// Sends the page's sign-in requests to `ask`, until `forget`.
pub fn watch(view: &wry::WebView, ask: impl Fn(Challenge) + 'static) {
    let (key, webview) = key(view);
    let Ok(webview) = webview.cast::<ICoreWebView2_10>() else {
        return log::warn!("browser: this WebView2 cannot ask for sign-ins; its own prompt shows");
    };
    let handler = BasicAuthenticationRequestedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            requested(key, args);
        }
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: a live WebView2 and a handler it keeps a reference to.
    if let Err(err) = unsafe { webview.add_BasicAuthenticationRequested(&handler, &mut token) } {
        return log::warn!("browser: could not take sign-in requests: {err}");
    }
    VIEWS.with_borrow_mut(|views| {
        views.insert(
            key,
            Watched {
                ask: Box::new(ask),
                waiting: Vec::new(),
                answered: HashSet::new(),
                token,
            },
        )
    });
}

/// Answers what the page still waits on with nothing (the tab is going).
pub fn forget(view: &wry::WebView) {
    let (key, webview) = key(view);
    let Some(watched) = VIEWS.with_borrow_mut(|views| views.remove(&key)) else {
        return;
    };
    if let Ok(webview) = webview.cast::<ICoreWebView2_10>() {
        // SAFETY: the token `watch` registered on this WebView2.
        if let Err(err) = unsafe { webview.remove_BasicAuthenticationRequested(watched.token) } {
            log::debug!("browser: sign-in handler: {err}");
        }
    }
    for waiting in watched.waiting {
        finish(waiting, None);
    }
}

/// Answers the request the user was asked about, and every other one for
/// the same site; `None` goes on without (the server's own 401 page). A
/// request for another site is asked next.
pub fn answer(view: &wry::WebView, credential: Option<(&str, &str)>) {
    let (key, _) = key(view);
    let (answered, next) = VIEWS.with_borrow_mut(|views| {
        let Some(watched) = views.get_mut(&key) else {
            return (Vec::new(), None);
        };
        let Some(host) = watched.waiting.first().map(|w| w.host.clone()) else {
            return (Vec::new(), None);
        };
        let (answered, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut watched.waiting)
            .into_iter()
            .partition(|w| w.host == host);
        watched.waiting = rest;
        if credential.is_some() {
            watched.answered.insert(host);
        }
        let next = watched
            .waiting
            .first()
            .map(|w| describe(&w.args, &watched.answered));
        (answered, next)
    });
    for waiting in answered {
        finish(waiting, credential);
    }
    if let Some(Some(next)) = next {
        VIEWS.with_borrow(|views| {
            if let Some(watched) = views.get(&key) {
                (watched.ask)(next);
            }
        });
    }
}

/// `BasicAuthenticationRequested`: held, and the user asked when it is the
/// first one waiting.
fn requested(key: usize, args: ICoreWebView2BasicAuthenticationRequestedEventArgs) {
    // SAFETY: event args WebView2 handed this handler.
    let deferral = match unsafe { args.GetDeferral() } {
        Ok(deferral) => deferral,
        Err(err) => return log::warn!("browser: a sign-in could not wait: {err}"),
    };
    let asked = VIEWS.with_borrow_mut(|views| {
        let watched = views.get_mut(&key)?;
        let asked = describe(&args, &watched.answered)?;
        let first = watched.waiting.is_empty();
        watched.waiting.push(Waiting {
            args,
            deferral,
            host: asked.host.clone(),
        });
        first.then_some(asked)
    });
    if let Some(asked) = asked {
        log::info!("browser: {} asks for a sign-in", asked.host);
        VIEWS.with_borrow(|views| {
            if let Some(watched) = views.get(&key) {
                (watched.ask)(asked);
            }
        });
    }
}

/// The request as the user is asked it.
fn describe(
    args: &ICoreWebView2BasicAuthenticationRequestedEventArgs,
    answered: &HashSet<String>,
) -> Option<Challenge> {
    let mut uri = PWSTR::null();
    // SAFETY: WebView2 writes a CoTaskMem string, freed by the guard.
    unsafe { args.Uri(&mut uri) }.ok()?;
    let uri = CoTaskMemPWSTR::from(uri).to_string();
    let (host, insecure) = site_of(&uri)?;
    Some(Challenge {
        retry: answered.contains(&host),
        insecure,
        host,
    })
}

/// `host`, or `host:port` when the port is not the scheme's, and whether
/// the scheme is plain `http`.
fn site_of(uri: &str) -> Option<(String, bool)> {
    let (scheme, rest) = uri.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if authority.is_empty() {
        return None;
    }
    let scheme = scheme.to_ascii_lowercase();
    let usual = match scheme.as_str() {
        "http" => ":80",
        "https" => ":443",
        _ => "",
    };
    let host = match authority.strip_suffix(usual) {
        Some(host) if !usual.is_empty() => host,
        _ => authority,
    };
    Some((host.to_ascii_lowercase(), scheme == "http"))
}

/// Hands WebView2 its answer and lets the request go.
fn finish(waiting: Waiting, credential: Option<(&str, &str)>) {
    // SAFETY: the args and deferral of a request still waiting.
    let result = unsafe {
        match credential {
            Some((user, password)) => waiting.args.Response().and_then(|response| {
                response.SetUserName(&HSTRING::from(user))?;
                response.SetPassword(&HSTRING::from(password))
            }),
            None => waiting.args.SetCancel(true),
        }
        .and_then(|()| waiting.deferral.Complete())
    };
    if let Err(err) = result {
        log::warn!("browser: answering {}'s sign-in: {err}", waiting.host);
    }
}

#[cfg(test)]
mod tests {
    use super::site_of;

    #[test]
    fn a_site_is_its_host_and_an_unusual_port() {
        assert_eq!(site_of("https://a.dev/x?y"), Some(("a.dev".into(), false)));
        assert_eq!(site_of("http://a.dev:80/"), Some(("a.dev".into(), true)));
        assert_eq!(
            site_of("http://user:pw@Dev.Local:3000/x"),
            Some(("dev.local:3000".into(), true))
        );
        assert_eq!(site_of("about:blank"), None);
    }
}
