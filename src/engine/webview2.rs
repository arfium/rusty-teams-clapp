//! Windows: the Teams page in WebView2, the web engine Windows 10 and 11 carry (even where Edge
//! itself was removed), through upstream's own host (`crates/webview`, copied). Its user data
//! folder lives in the data folder. The host's window shows only for the sign-in.
//!
//! WebView2 answers CDP itself, so the session's commands go to the page unchanged. What a
//! command's tab injects stays in the page after the command ends (one host, many commands),
//! so this wrapper takes it away when the tab closes, as Chrome's per-connection scripts and
//! upstream's BiDi transport do on their own.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use session::{
    App, BoxFuture, Diagnosis, OpenedTab, Result, TabChannel, TabCommand, TabControl, Transport,
};
use tokio::sync::mpsc;
use webview::{HostConfig, WebViewTransport};

use super::Kind;
use super::host::{self, Host, Page};
use crate::home::Home;
use crate::out::Failure;

fn log(line: &str) {
    eprintln!("webview2: {line}");
}

pub struct WebView2Host {
    inner: Arc<WebViewTransport>,
    transport: Arc<Tracked>,
}

impl WebView2Host {
    pub fn new(home: &Home) -> std::result::Result<WebView2Host, Failure> {
        let inner = webview::start(HostConfig {
            user_data_folder: home.webview2(),
            os_sso: true,
            window_title: "Teams sign-in".into(),
            log,
            apps: &App::ALL,
            prompt: false,
        });
        Ok(WebView2Host {
            transport: Arc::new(Tracked {
                inner: inner.clone(),
                bindings: Arc::default(),
            }),
            inner,
        })
    }
}

impl Page for WebView2Host {
    fn transport(&self) -> Arc<dyn Transport> {
        self.transport.clone()
    }

    fn url(&self) -> String {
        self.inner.url(App::Teams)
    }

    fn show(&self, visible: bool) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.inner.set_visible(App::Teams, visible);
            tokio::time::sleep(Duration::from_millis(100)).await;
        })
    }

    fn shown(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move { self.inner.shown() })
    }
}

impl Host for WebView2Host {
    fn kind(&self) -> Kind {
        Kind::System
    }

    fn label(&self) -> String {
        "webview2".into()
    }

    fn transport(&self) -> Arc<dyn Transport> {
        self.transport.clone()
    }

    fn start(&self) -> BoxFuture<'_, std::result::Result<(), Failure>> {
        Box::pin(async move {
            self.transport.check().await.map_err(Failure::from_engine)?;
            if session::is_login_url(&self.inner.url(App::Teams)) {
                return Err(Failure::signed_out());
            }
            Ok(())
        })
    }

    fn login(&self, timeout: Duration) -> BoxFuture<'_, std::result::Result<(), Failure>> {
        Box::pin(async move { host::system_login(self, timeout).await })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.transport.check().await.is_ok() {
                host::persist_msal_key(&Host::transport(self)).await;
            }
            self.inner.quit();
            tokio::time::sleep(Duration::from_millis(500)).await;
        })
    }

    fn forget(&self) -> BoxFuture<'_, std::result::Result<(), Failure>> {
        Box::pin(async move {
            self.inner.quit();
            tokio::time::sleep(Duration::from_millis(500)).await;
            Ok(())
        })
    }
}

/// Upstream's transport, with each tab's injected scripts and bindings removed when it closes.
/// Bindings are counted per name: two commands may bind the same one.
struct Tracked {
    inner: Arc<WebViewTransport>,
    bindings: Arc<Mutex<HashMap<String, usize>>>,
}

impl Transport for Tracked {
    fn check(&self) -> BoxFuture<'_, Result<()>> {
        self.inner.check()
    }

    fn open(&self, app: App, with_events: bool) -> BoxFuture<'_, Result<Option<OpenedTab>>> {
        Box::pin(async move {
            let Some((control, events)) = self.inner.open(app, with_events).await? else {
                return Ok(None);
            };
            let channel = TabChannel::new(false);
            tokio::spawn(track(control, channel.commands, self.bindings.clone()));
            Ok(Some((channel.control, events)))
        })
    }

    fn wake(&self, app: App) -> BoxFuture<'_, Result<()>> {
        self.inner.wake(app)
    }

    fn diagnose(&self) -> BoxFuture<'_, Result<Diagnosis>> {
        self.inner.diagnose()
    }

    fn supports_cdp(&self) -> bool {
        self.inner.supports_cdp()
    }

    fn supports_cookie_storage(&self) -> bool {
        self.inner.supports_cookie_storage()
    }

    fn hold(&self, app: App, held: bool) {
        self.inner.hold(app, held);
    }
}

async fn track(
    control: TabControl,
    mut commands: mpsc::UnboundedReceiver<TabCommand>,
    bindings: Arc<Mutex<HashMap<String, usize>>>,
) {
    let added: Arc<Mutex<(Vec<String>, Vec<String>)>> = Arc::default();
    while let Some(command) = commands.recv().await {
        let (control, added, bindings) = (control.clone(), added.clone(), bindings.clone());
        tokio::spawn(async move {
            let TabCommand { method, params, .. } = &command;
            let (method, params) = (method.clone(), params.clone());
            let outcome = control.call(&method, params.clone()).await;
            if let Ok(answer) = &outcome {
                let mut added = added.lock().expect("added");
                match method.as_str() {
                    "Page.addScriptToEvaluateOnNewDocument" => {
                        if let Some(id) = answer["identifier"].as_str() {
                            added.0.push(id.to_owned());
                        }
                    }
                    "Runtime.addBinding" => {
                        let name = params["name"].as_str().unwrap_or_default().to_owned();
                        *bindings
                            .lock()
                            .expect("bindings")
                            .entry(name.clone())
                            .or_default() += 1;
                        added.1.push(name);
                    }
                    _ => {}
                }
            }
            command.respond(outcome);
        });
    }
    let (scripts, names) = std::mem::take(&mut *added.lock().expect("added"));
    for identifier in scripts {
        let _ = control
            .call(
                "Page.removeScriptToEvaluateOnNewDocument",
                json!({"identifier": identifier}),
            )
            .await;
    }
    for name in names {
        let last = {
            let mut bindings = bindings.lock().expect("bindings");
            match bindings.get_mut(&name) {
                Some(count) if *count > 1 => {
                    *count -= 1;
                    false
                }
                _ => {
                    bindings.remove(&name);
                    true
                }
            }
        };
        if last {
            let _ = control
                .call("Runtime.removeBinding", json!({"name": name}))
                .await;
        }
    }
}

/// The offline check `scripts/verify.sh` and the Windows smoke run: WebView2 creates an
/// environment in a folder of its own and names its version. No page, no network.
pub async fn selftest(home: &Home) -> std::result::Result<Value, Failure> {
    let folder = home.root.join("webview2-selftest");
    let probe = folder.clone();
    let version = tokio::task::spawn_blocking(move || webview::selftest(probe))
        .await
        .map_err(|error| Failure::failed(format!("engine self test: {error}")))?
        .map_err(|error| Failure::browser(format!("engine self test: {error}")))?;
    for _ in 0..20 {
        if !folder.exists() || std::fs::remove_dir_all(&folder).is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(json!({"engine": "webview2", "version": version}))
}
