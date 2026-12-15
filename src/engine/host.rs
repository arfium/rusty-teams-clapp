//! What the helper holds: the Teams page in one engine. The system engines (WebKit, WebView2)
//! share the sign-in wait below; an installed browser keeps upstream's own.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use session::{App, BoxFuture, Transport};

use super::Kind;
use super::signin::{OtherWait, PAGE_EXPRESSION, page_tokens};
use crate::home::Home;
use crate::out::{Failure, SIGNED_OUT};

const POLL: Duration = Duration::from_secs(1);
/// A sign-in that stays on the Teams page this long without a token shows the window anyway:
/// Teams itself may be asking something.
const SHOW_ANYWAY: Duration = Duration::from_secs(15);
const PROBE: Duration = Duration::from_secs(10);

pub trait Host: Send + Sync {
    fn kind(&self) -> Kind;
    /// `webkit`, `webview2` or the browser's name, for answers.
    fn label(&self) -> String;
    fn transport(&self) -> Arc<dyn Transport>;
    /// Loads the page headless. Fails with exit 3 while a sign-in is needed or pending.
    fn start(&self) -> BoxFuture<'_, Result<(), Failure>>;
    /// Shows the sign-in when Microsoft asks for one and waits until Teams is signed in.
    fn login(&self, timeout: Duration) -> BoxFuture<'_, Result<(), Failure>>;
    /// Stops the engine; the sign-in stays.
    fn stop(&self) -> BoxFuture<'_, ()>;
    /// Stops the engine and erases what it keeps outside the data folder's files.
    fn forget(&self) -> BoxFuture<'_, Result<(), Failure>>;
}

/// Logout with no engine running: erases what `kind` keeps outside the data folder's files
/// without starting it (a WebView2 host would load Teams first). WebView2 keeps everything in
/// the data folder, which the command removes itself.
pub async fn forget_idle(kind: Kind, home: &Home) -> Result<(), Failure> {
    match kind {
        Kind::Browser => match BrowserHost::new(home) {
            Ok(browser) => browser.forget().await,
            // No browser on this machine: nothing runs.
            Err(_) => Ok(()),
        },
        #[cfg(target_os = "macos")]
        Kind::System => super::webkit::WebKitHost::new(home)?.forget().await,
        #[cfg(not(target_os = "macos"))]
        Kind::System => Ok(()),
    }
}

/// The offline check of the system engine itself, on a page of its own: no Teams, no network,
/// nothing installed.
pub async fn selftest(home: &Home) -> Result<Value, Failure> {
    #[cfg(target_os = "macos")]
    {
        let _ = home;
        super::webkit::selftest().await
    }
    #[cfg(windows)]
    {
        super::webview2::selftest(home).await
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = home;
        Err(Failure::browser(
            "no system web engine on this platform".into(),
        ))
    }
}

pub fn create(kind: Kind, home: &Home) -> Result<Box<dyn Host>, Failure> {
    match kind {
        Kind::Browser => Ok(Box::new(BrowserHost::new(home)?)),
        Kind::System => system(home),
    }
}

#[cfg(target_os = "macos")]
fn system(home: &Home) -> Result<Box<dyn Host>, Failure> {
    Ok(Box::new(super::webkit::WebKitHost::new(home)?))
}

#[cfg(windows)]
fn system(home: &Home) -> Result<Box<dyn Host>, Failure> {
    Ok(Box::new(super::webview2::WebView2Host::new(home)?))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn system(_home: &Home) -> Result<Box<dyn Host>, Failure> {
    Err(Failure::browser(
        "this system has no web engine Teams can use here: sign in with `teams auth login --browser`".into(),
    ))
}

/// A system engine's page and its sign-in window.
pub trait Page: Send + Sync {
    fn transport(&self) -> Arc<dyn Transport>;
    /// Where the Teams page is now.
    fn url(&self) -> String;
    fn show(&self, visible: bool) -> BoxFuture<'_, ()>;
    /// Whether the sign-in window is on screen.
    fn shown(&self) -> BoxFuture<'_, bool>;
}

async fn page_tokens_now(transport: &Arc<dyn Transport>) -> Option<super::signin::PageTokens> {
    let (control, _) = transport.open(App::Teams, false).await.ok()??;
    let report = control
        .evaluate_within(PAGE_EXPRESSION.as_str(), PROBE)
        .await
        .ok()?;
    Some(page_tokens(&report))
}

/// The sign-in in a system engine: the window shows when the page leaves Teams for a Microsoft
/// sign-in page (or stays unsigned on Teams for `SHOW_ANYWAY`), and hides once the page holds
/// Teams' token. Closing the window ends the wait.
pub async fn system_login(page: &dyn Page, timeout: Duration) -> Result<(), Failure> {
    let transport = page.transport();
    transport.check().await.map_err(Failure::from_engine)?;
    let started = Instant::now();
    let mut wait = OtherWait::default();
    let mut shown = false;
    loop {
        let url = page.url();
        let on_teams = App::Teams.is_app_url(&url);
        if on_teams
            && let Some(tokens) = page_tokens_now(&transport).await
            && wait.ready(tokens, Instant::now())
        {
            break;
        }
        if !shown && (!on_teams && !url.is_empty() || started.elapsed() > SHOW_ANYWAY) {
            page.show(true).await;
            shown = true;
            eprintln!(
                "teams: a window shows the Microsoft sign-in; sign in there (waiting up to {} s)",
                timeout.as_secs()
            );
        } else if shown && !page.shown().await {
            return Err(Failure::failed(
                "the sign-in window was closed before Teams was signed in",
            ));
        }
        if started.elapsed() > timeout {
            return Err(Failure {
                code: SIGNED_OUT,
                message: format!(
                    "not signed in after {} s; the window stays open, finish there and run `teams auth status`",
                    timeout.as_secs()
                ),
            });
        }
        tokio::time::sleep(POLL).await;
    }
    page.show(false).await;
    persist_msal_key(&transport).await;
    Ok(())
}

/// Gives MSAL's session cookie an expiry, so the next start of the engine can still read the
/// token cache (upstream's `msal_key_loop`). Best effort.
pub async fn persist_msal_key(transport: &Arc<dyn Transport>) -> bool {
    if !transport.supports_cookie_storage() {
        return false;
    }
    let work = async {
        let (control, _) = transport.open(App::Teams, false).await.ok()??;
        let cookies = control.call("Storage.getCookies", json!({})).await.ok()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let params = session::msal_key::persisted_key_cookies(&cookies, now)?;
        control.call("Storage.setCookies", params).await.ok()
    };
    matches!(tokio::time::timeout(PROBE, work).await, Ok(Some(_)))
}

/// An installed browser through upstream's `browser` crate, with the sign-in it already has:
/// a visible window for the login, headless after.
pub struct BrowserHost {
    browser: browser::Browser,
    transport: Arc<dyn Transport>,
}

impl BrowserHost {
    fn new(home: &Home) -> Result<BrowserHost, Failure> {
        let browser = crate::connect::sign_in_browser(home)?;
        let transport = browser::session_transport(&browser, &crate::connect::endpoint(&browser));
        Ok(BrowserHost { browser, transport })
    }
}

impl Host for BrowserHost {
    fn kind(&self) -> Kind {
        Kind::Browser
    }

    fn label(&self) -> String {
        self.browser
            .config()
            .executable()
            .ok()
            .and_then(|path| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "browser".into())
    }

    fn transport(&self) -> Arc<dyn Transport> {
        self.transport.clone()
    }

    fn start(&self) -> BoxFuture<'_, Result<(), Failure>> {
        Box::pin(async move {
            if self.browser.is_visible_managed() && self.browser.is_running().await {
                return Err(Failure::signed_out_pending());
            }
            self.browser
                .ensure_running()
                .await
                .map_err(|error| Failure::browser(error.to_string()))?;
            if let Ok(status) = self.browser.status().await
                && status.login_state == browser::LoginState::Required
            {
                return Err(Failure::signed_out());
            }
            Ok(())
        })
    }

    fn login(&self, timeout: Duration) -> BoxFuture<'_, Result<(), Failure>> {
        Box::pin(async move {
            self.browser.login_window().await.map_err(|error| {
                Failure::browser(format!("the sign-in window did not open: {error}"))
            })?;
            eprintln!(
                "teams: a browser window shows the Teams sign-in; sign in there (waiting up to {} s)",
                timeout.as_secs()
            );
            let started = Instant::now();
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if self.browser.teams_sign_in_ready().await {
                    break;
                }
                if !self.browser.is_running().await {
                    return Err(Failure::failed(
                        "the sign-in window was closed before Teams was signed in",
                    ));
                }
                if started.elapsed() > timeout {
                    return Err(Failure {
                        code: SIGNED_OUT,
                        message: format!(
                            "not signed in after {} s; the window stays open, finish there and run `teams auth status`",
                            timeout.as_secs()
                        ),
                    });
                }
            }
            self.browser.headless().await.map_err(|error| {
                Failure::browser(format!(
                    "signed in, but the browser did not go headless: {error}"
                ))
            })
        })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.browser.is_running().await {
                let _ = self.browser.stop_or_kill().await;
            }
        })
    }

    fn forget(&self) -> BoxFuture<'_, Result<(), Failure>> {
        Box::pin(async move {
            self.stop().await;
            Ok(())
        })
    }
}
