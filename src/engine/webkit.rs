//! macOS: the Teams page in WKWebView, the web engine every Mac has. The page keeps its
//! Microsoft session in a WebKit data store of its own (macOS 14), named by an identifier in the
//! data folder, so the user's Safari is never touched. A window shows only when Microsoft asks
//! for a sign-in; it holds Microsoft's page and nothing of ours.
//!
//! `session` speaks a small part of the Chrome DevTools protocol to a tab. Upstream's Firefox
//! transport answers it over WebDriver BiDi; this one answers the same part with WebKit:
//!
//! | CDP | WebKit |
//! |---|---|
//! | `Runtime.evaluate` | `callAsyncJavaScript` in the page world |
//! | `Runtime.addBinding` / `removeBinding` | a user script that posts to a script message handler |
//! | `Page.addScriptToEvaluateOnNewDocument` / remove | `WKUserScript` at document start, every frame |
//! | `Page.navigate` / `Page.reload` | `loadRequest` / `reload` |
//! | `Storage.getCookies` / `setCookies` | the data store's `WKHTTPCookieStore` |
//! | `Page.frameNavigated`, `Runtime.bindingCalled` | the navigation delegate, the message handler |
//!
//! WebKit objects live on the main thread, which runs the application loop; the helper's async
//! side reaches them through the main dispatch queue.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSBundle, NSDate, NSDictionary, NSError, NSHTTPCookie, NSHTTPCookieDomain,
    NSHTTPCookieExpires, NSHTTPCookieName, NSHTTPCookiePath, NSHTTPCookieSameSiteLax,
    NSHTTPCookieSameSitePolicy, NSHTTPCookieSameSiteStrict, NSHTTPCookieSecure, NSHTTPCookieValue,
    NSNumber, NSProcessInfo, NSString, NSURL, NSURLRequest, NSUUID,
};
use objc2_web_kit::{
    WKContentWorld, WKNavigation, WKNavigationAction, WKNavigationDelegate, WKScriptMessage,
    WKScriptMessageHandler, WKUIDelegate, WKUserContentController, WKUserScript,
    WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
    WKWindowFeatures,
};
use serde_json::{Value, json};
use session::{
    App, BoxFuture, Diagnosis, Error, OpenedTab, Result, TabChannel, TabCommand, TabEvent,
    Transport, is_login_url,
};
use tokio::sync::{mpsc, oneshot};

use super::Kind;
use super::host::{self, Host, Page};
use crate::home::Home;
use crate::out::Failure;

const ENDPOINT_NAME: &str = "WebKit";
const HANDLER: &str = "teamsBinding";
const TEAMS_PAGE: u32 = 1;
const LOAD_WAIT: Duration = Duration::from_secs(30);
const STORE_REMOVE_TRIES: u32 = 10;

/// Runs the main thread's application loop: an accessory app, no Dock icon, no menu.
pub fn run_main_loop() {
    let mtm = MainThreadMarker::new().expect("the helper's main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.run();
}

/// A one-time answer from main-thread code, which may come from a completion block later.
struct Responder<T>(Arc<Mutex<Option<oneshot::Sender<T>>>>);

impl<T> Clone for Responder<T> {
    fn clone(&self) -> Self {
        Responder(self.0.clone())
    }
}

impl<T> Responder<T> {
    fn send(&self, value: T) {
        if let Some(sender) = self.0.lock().expect("responder").take() {
            let _ = sender.send(value);
        }
    }
}

/// Runs `work` on the main thread and waits for what it (or a block it starts) answers.
async fn on_main<T: Send + 'static>(
    work: impl FnOnce(MainThreadMarker, Responder<T>) + Send + 'static,
) -> Option<T> {
    let (sender, receiver) = oneshot::channel();
    let responder = Responder(Arc::new(Mutex::new(Some(sender))));
    DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
        work(mtm, responder);
    });
    receiver.await.ok()
}

/// What the async side knows of a page without the main thread.
#[derive(Debug, Clone, Default)]
struct Seen {
    url: String,
    /// A navigation finished or failed since the page was created.
    settled: bool,
    failure: Option<String>,
}

static SEEN: Mutex<Option<HashMap<u32, Seen>>> = Mutex::new(None);

fn seen(page: u32) -> Seen {
    SEEN.lock()
        .expect("seen")
        .as_ref()
        .and_then(|pages| pages.get(&page).cloned())
        .unwrap_or_default()
}

fn note(page: u32, change: impl FnOnce(&mut Seen)) {
    let mut pages = SEEN.lock().expect("seen");
    change(
        pages
            .get_or_insert_with(HashMap::new)
            .entry(page)
            .or_default(),
    );
}

fn forget_seen(page: u32) {
    if let Some(pages) = SEEN.lock().expect("seen").as_mut() {
        pages.remove(&page);
    }
}

struct PageState {
    webview: Retained<WKWebView>,
    window: Retained<NSWindow>,
    content: Retained<WKUserContentController>,
    store: Retained<WKWebsiteDataStore>,
    /// Injected scripts in the order they were added: (identifier, source).
    scripts: Vec<(String, String)>,
    /// Binding name to the number of tab channels that added it.
    bindings: HashMap<String, usize>,
    subscribers: Vec<mpsc::UnboundedSender<TabEvent>>,
    /// Windows the page opened (a Microsoft sign-in popup), each with its own web view.
    popups: Vec<Popup>,
    ui: Retained<UiDelegate>,
    _handler: Retained<BindingHandler>,
    _delegate: Retained<NavigationDelegate>,
}

struct Popup {
    webview: Retained<WKWebView>,
    window: Retained<NSWindow>,
    _watch: Retained<PopupWatch>,
}

/// What the page's popups did, for the self test and the sign-in wait.
#[derive(Debug, Clone, Copy, Default)]
struct PopupLog {
    opened: usize,
    loaded: usize,
    closed: usize,
}

static POPUPS: Mutex<Option<HashMap<u32, PopupLog>>> = Mutex::new(None);

fn popup_log(page: u32) -> PopupLog {
    POPUPS
        .lock()
        .expect("popups")
        .as_ref()
        .and_then(|pages| pages.get(&page).copied())
        .unwrap_or_default()
}

fn note_popup(page: u32, change: impl FnOnce(&mut PopupLog)) {
    let mut pages = POPUPS.lock().expect("popups");
    change(
        pages
            .get_or_insert_with(HashMap::new)
            .entry(page)
            .or_default(),
    );
}

/// A sign-in is running: the Teams page's popups show even before its own window does.
static SIGNING_IN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

thread_local! {
    static PAGES: RefCell<HashMap<u32, PageState>> = RefCell::new(HashMap::new());
}

fn with_page<T>(page: u32, work: impl FnOnce(&mut PageState) -> T) -> Option<T> {
    PAGES.with(|pages| pages.borrow_mut().get_mut(&page).map(work))
}

fn publish(page: u32, event: TabEvent) {
    with_page(page, |state| {
        state
            .subscribers
            .retain(|subscriber| subscriber.send(event.clone()).is_ok());
    });
}

fn webview_url(webview: &WKWebView) -> String {
    unsafe { webview.URL() }
        .and_then(|url| url.absoluteString())
        .map(|url| url.to_string())
        .unwrap_or_default()
}

struct PageIvars {
    page: u32,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PageIvars]
    struct BindingHandler;

    unsafe impl NSObjectProtocol for BindingHandler {}

    unsafe impl WKScriptMessageHandler for BindingHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            let body = unsafe { message.body() };
            let Some(text) = body.downcast_ref::<NSString>() else {
                return;
            };
            let Ok(call) = serde_json::from_str::<Value>(&text.to_string()) else {
                return;
            };
            publish(
                self.ivars().page,
                TabEvent {
                    method: "Runtime.bindingCalled".into(),
                    params: json!({"name": call["name"], "payload": call["payload"]}),
                },
            );
        }
    }
);

impl BindingHandler {
    fn new(mtm: MainThreadMarker, page: u32) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(PageIvars { page });
        unsafe { msg_send![super(this), init] }
    }
}

/// `NSURLErrorCancelled`: a navigation replaced by the next one, as redirects to sign-in do.
const CANCELLED: isize = -999;
/// `WebKitErrorFrameLoadInterruptedByPolicyChange`.
const INTERRUPTED: isize = 102;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PageIvars]
    struct NavigationDelegate;

    unsafe impl NSObjectProtocol for NavigationDelegate {}

    unsafe impl WKNavigationDelegate for NavigationDelegate {
        #[unsafe(method(webView:didReceiveServerRedirectForProvisionalNavigation:))]
        fn did_redirect(&self, webview: &WKWebView, _navigation: Option<&WKNavigation>) {
            let url = webview_url(webview);
            note(self.ivars().page, |seen| seen.url = url);
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn did_commit(&self, webview: &WKWebView, _navigation: Option<&WKNavigation>) {
            let url = webview_url(webview);
            note(self.ivars().page, |seen| seen.url = url);
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, webview: &WKWebView, _navigation: Option<&WKNavigation>) {
            let page = self.ivars().page;
            let url = webview_url(webview);
            note(page, |seen| {
                seen.url = url.clone();
                seen.settled = true;
                seen.failure = None;
            });
            publish(
                page,
                TabEvent {
                    method: "Page.frameNavigated".into(),
                    params: json!({"frame": {"id": "main", "url": url}}),
                },
            );
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_fail_provisional(
            &self,
            webview: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            failed(self.ivars().page, webview, error);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn did_fail(
            &self,
            webview: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            failed(self.ivars().page, webview, error);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn content_process_ended(&self, webview: &WKWebView) {
            unsafe { webview.reload() };
        }
    }
);

define_class!(
    /// Opens what the page opens with `window.open` (Microsoft's sign-in can be a popup) as a
    /// window of its own, in the page's configuration so the opener link and the session hold,
    /// and closes it when the page or the popup calls `window.close()`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PageIvars]
    struct UiDelegate;

    unsafe impl NSObjectProtocol for UiDelegate {}

    unsafe impl WKUIDelegate for UiDelegate {
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_web_view(
            &self,
            _webview: &WKWebView,
            configuration: &WKWebViewConfiguration,
            _action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            open_popup(
                MainThreadMarker::from(self),
                self.ivars().page,
                configuration,
            )
        }

        #[unsafe(method(webViewDidClose:))]
        fn did_close(&self, webview: &WKWebView) {
            close_popup(self.ivars().page, webview);
        }
    }
);

impl UiDelegate {
    fn new(mtm: MainThreadMarker, page: u32) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(PageIvars { page });
        unsafe { msg_send![super(this), init] }
    }
}

define_class!(
    /// A popup's loads, counted for its page.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PageIvars]
    struct PopupWatch;

    unsafe impl NSObjectProtocol for PopupWatch {}

    unsafe impl WKNavigationDelegate for PopupWatch {
        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, _webview: &WKWebView, _navigation: Option<&WKNavigation>) {
            note_popup(self.ivars().page, |log| log.loaded += 1);
        }
    }
);

impl PopupWatch {
    fn new(mtm: MainThreadMarker, page: u32) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(PageIvars { page });
        unsafe { msg_send![super(this), init] }
    }
}

fn popup_window(mtm: MainThreadMarker, title: &str, size: CGSize) -> Retained<NSWindow> {
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), size),
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str(title));
    window.center();
    window
}

/// The web view WebKit asked for: it must use `configuration`, which carries the opener.
/// Its window shows when its page's window shows, or while the Teams sign-in runs.
fn open_popup(
    mtm: MainThreadMarker,
    page: u32,
    configuration: &WKWebViewConfiguration,
) -> Option<Retained<WKWebView>> {
    let (ui, parent_shown) = with_page(page, |state| (state.ui.clone(), state.window.isVisible()))?;
    let size = CGSize::new(520.0, 680.0);
    let webview = unsafe {
        WKWebView::initWithFrame_configuration(
            WKWebView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), size),
            configuration,
        )
    };
    unsafe {
        webview.setCustomUserAgent(Some(&NSString::from_str(&user_agent())));
        webview.setUIDelegate(Some(ProtocolObject::from_ref(&*ui)));
    }
    let watch = PopupWatch::new(mtm, page);
    unsafe { webview.setNavigationDelegate(Some(ProtocolObject::from_ref(&*watch))) };
    let window = popup_window(mtm, "Sign-in", size);
    window.setContentView(Some(&webview));
    if parent_shown || (page == TEAMS_PAGE && SIGNING_IN.load(Ordering::SeqCst)) {
        window.makeKeyAndOrderFront(None);
        NSApplication::sharedApplication(mtm).activate();
    }
    with_page(page, |state| {
        state.popups.push(Popup {
            webview: webview.clone(),
            window,
            _watch: watch,
        })
    });
    note_popup(page, |log| log.opened += 1);
    Some(webview)
}

fn close_popup(page: u32, webview: &WKWebView) {
    let popup = with_page(page, |state| {
        let index = state
            .popups
            .iter()
            .position(|popup| std::ptr::eq(&*popup.webview, webview))?;
        Some(state.popups.remove(index))
    })
    .flatten();
    if let Some(popup) = popup {
        popup.window.orderOut(None);
        popup.window.setContentView(None);
        popup.window.close();
        note_popup(page, |log| log.closed += 1);
    }
}

/// Whether one of the Teams page's popups is on screen.
fn popup_shown(page: u32) -> bool {
    with_page(page, |state| {
        state.popups.iter().any(|popup| popup.window.isVisible())
    })
    .unwrap_or(false)
}

impl NavigationDelegate {
    fn new(mtm: MainThreadMarker, page: u32) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(PageIvars { page });
        unsafe { msg_send![super(this), init] }
    }
}

fn failed(page: u32, webview: &WKWebView, error: &NSError) {
    if error.code() == CANCELLED || error.code() == INTERRUPTED {
        return;
    }
    let reason = error.localizedDescription().to_string();
    let url = webview_url(webview);
    note(page, |seen| {
        if !url.is_empty() {
            seen.url = url;
        }
        seen.settled = true;
        seen.failure = Some(reason);
    });
}

/// Safari's user agent for this macOS: WKWebView's own lacks the Safari part, and Teams
/// accepts the browsers it supports (upstream gives headless Chrome a desktop Chrome agent for
/// the same reason).
fn user_agent() -> String {
    // Safari ships inside macOS (its system cryptex): its version is the one Safari sends.
    let installed = NSBundle::bundleWithPath(&NSString::from_str("/Applications/Safari.app"))
        .and_then(|bundle| {
            bundle.objectForInfoDictionaryKey(&NSString::from_str("CFBundleShortVersionString"))
        })
        .and_then(|version| {
            version
                .downcast_ref::<NSString>()
                .map(|text| text.to_string())
        })
        .filter(|version| version.split('.').all(|part| part.parse::<u32>().is_ok()));
    let major = NSProcessInfo::processInfo()
        .operatingSystemVersion()
        .majorVersion;
    let safari = installed.unwrap_or_else(|| match major {
        ..=13 => "17.0".to_owned(),
        14 => "17.6".to_owned(),
        15 => "18.6".to_owned(),
        major => format!("{major}.0"),
    });
    format!(
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{safari} Safari/605.1.15"
    )
}

enum Load {
    Url(String),
    Html { html: String, base: String },
}

fn load(webview: &WKWebView, what: &Load) -> std::result::Result<(), String> {
    match what {
        Load::Url(url) => {
            let url = NSURL::URLWithString(&NSString::from_str(url))
                .ok_or_else(|| format!("not a URL: {url}"))?;
            let request = NSURLRequest::requestWithURL(&url);
            unsafe { webview.loadRequest(&request) };
        }
        Load::Html { html, base } => {
            let base = NSURL::URLWithString(&NSString::from_str(base));
            unsafe { webview.loadHTMLString_baseURL(&NSString::from_str(html), base.as_deref()) };
        }
    }
    Ok(())
}

fn uuid(text: &str) -> std::result::Result<Retained<NSUUID>, String> {
    NSUUID::initWithUUIDString(NSUUID::alloc(), &NSString::from_str(text))
        .ok_or_else(|| format!("not a data store identifier: {text}"))
}

/// Creates page `page` in the data store `store`, inside a window that stays hidden.
fn create_page(
    mtm: MainThreadMarker,
    page: u32,
    store: &str,
    first: &Load,
) -> std::result::Result<(), String> {
    if with_page(page, |_| ()).is_some() {
        return Ok(());
    }
    let identifier = uuid(store)?;
    let store = unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&identifier, mtm) };
    let configuration = unsafe { WKWebViewConfiguration::new(mtm) };
    unsafe {
        configuration.setWebsiteDataStore(&store);
        configuration
            .preferences()
            .setJavaScriptCanOpenWindowsAutomatically(true);
    }
    let content = unsafe { WKUserContentController::new(mtm) };
    let handler = BindingHandler::new(mtm, page);
    unsafe {
        content.addScriptMessageHandler_name(
            ProtocolObject::from_ref(&*handler),
            &NSString::from_str(HANDLER),
        );
        configuration.setUserContentController(&content);
    }
    let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1000.0, 760.0));
    let webview = unsafe {
        WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), frame, &configuration)
    };
    unsafe { webview.setCustomUserAgent(Some(&NSString::from_str(&user_agent()))) };
    let delegate = NavigationDelegate::new(mtm, page);
    let ui = UiDelegate::new(mtm, page);
    unsafe {
        webview.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        webview.setUIDelegate(Some(ProtocolObject::from_ref(&*ui)));
    }
    let window = popup_window(mtm, "Teams sign-in", frame.size);
    window.setContentView(Some(&webview));
    forget_seen(page);
    if let Some(pages) = POPUPS.lock().expect("popups").as_mut() {
        pages.remove(&page);
    }
    load(&webview, first)?;
    PAGES.with(|pages| {
        pages.borrow_mut().insert(
            page,
            PageState {
                webview,
                window,
                content,
                store,
                scripts: Vec::new(),
                bindings: HashMap::new(),
                subscribers: Vec::new(),
                popups: Vec::new(),
                ui,
                _handler: handler,
                _delegate: delegate,
            },
        )
    });
    Ok(())
}

fn close_page(page: u32) {
    let state = PAGES.with(|pages| pages.borrow_mut().remove(&page));
    if let Some(state) = state {
        unsafe {
            state.webview.stopLoading();
            state.content.removeAllUserScripts();
            state.content.removeAllScriptMessageHandlers();
        }
        for popup in &state.popups {
            popup.window.orderOut(None);
            popup.window.setContentView(None);
            popup.window.close();
        }
        state.window.orderOut(None);
        state.window.setContentView(None);
        state.window.close();
    }
    forget_seen(page);
}

fn binding_source(name: &str) -> String {
    let name = Value::from(name);
    let handler = Value::from(HANDLER);
    format!(
        "(() => {{ const name = {name}; const f = (payload) => window.webkit.messageHandlers[{handler}].postMessage(JSON.stringify({{name, payload: String(payload)}})); globalThis[name] = f; }})();"
    )
}

fn binding_id(name: &str) -> String {
    format!("binding:{name}")
}

/// Puts the page's user scripts back from `scripts`: WebKit removes them only all at once.
fn reinstall_scripts(mtm: MainThreadMarker, page: u32) {
    let Some((content, scripts)) =
        with_page(page, |state| (state.content.clone(), state.scripts.clone()))
    else {
        return;
    };
    unsafe { content.removeAllUserScripts() };
    for (_, source) in scripts {
        let script = unsafe {
            WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                WKUserScript::alloc(mtm),
                &NSString::from_str(&source),
                WKUserScriptInjectionTime::AtDocumentStart,
                false,
            )
        };
        unsafe { content.addUserScript(&script) };
    }
}

fn add_script(mtm: MainThreadMarker, page: u32, identifier: String, source: String) {
    with_page(page, |state| {
        state.scripts.retain(|(id, _)| *id != identifier);
        state.scripts.push((identifier, source));
    });
    reinstall_scripts(mtm, page);
}

fn remove_script(mtm: MainThreadMarker, page: u32, identifier: &str) {
    let removed = with_page(page, |state| {
        let before = state.scripts.len();
        state.scripts.retain(|(id, _)| id != identifier);
        before != state.scripts.len()
    });
    if removed == Some(true) {
        reinstall_scripts(mtm, page);
    }
}

fn exception_text(error: &NSError) -> String {
    let info = error.userInfo();
    info.objectForKey(&NSString::from_str("WKJavaScriptExceptionMessage"))
        .and_then(|message| {
            message
                .downcast_ref::<NSString>()
                .map(|text| text.to_string())
        })
        .unwrap_or_else(|| error.localizedDescription().to_string())
}

/// `WKErrorJavaScriptResultTypeIsUnsupported`: the script ran, its value has no plain form.
const UNSUPPORTED_RESULT: isize = 5;

fn plain_value(result: Option<&AnyObject>) -> Value {
    let Some(result) = result else {
        return Value::Null;
    };
    if let Some(text) = result.downcast_ref::<NSString>() {
        return Value::String(text.to_string());
    }
    if let Some(number) = result.downcast_ref::<NSNumber>() {
        return json!(number.as_f64());
    }
    Value::Null
}

static EVALUATIONS: AtomicU64 = AtomicU64::new(1);

/// `Runtime.evaluate`: the expression runs as an awaited function body that hands its value
/// back as JSON. A source that is statements, not an expression, fails to parse before anything
/// runs (the marker says so); it then runs as a plain script, as CDP would run it.
fn evaluate(webview: Retained<WKWebView>, expression: String, reply: Responder<Result<Value>>) {
    let mtm = MainThreadMarker::from(&*webview);
    let run = EVALUATIONS.fetch_add(1, Ordering::Relaxed);
    let body = format!(
        "globalThis.__teamsRan = {run};\nreturn JSON.stringify({{ v: await (\n{expression}\n) }});"
    );
    let world = unsafe { WKContentWorld::pageWorld(mtm) };
    let again = webview.clone();
    let block = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
        let reply = reply.clone();
        match unsafe { error.as_ref() } {
            None => {
                let text = plain_value(unsafe { result.as_ref() });
                let value = text
                    .as_str()
                    .and_then(|text| serde_json::from_str::<Value>(text).ok())
                    .map(|wrapped| wrapped.get("v").cloned().unwrap_or(Value::Null))
                    .unwrap_or(Value::Null);
                reply.send(Ok(json!({"result": {"value": value}})));
            }
            Some(error) if error.code() == UNSUPPORTED_RESULT => {
                reply.send(Ok(json!({"result": {}})));
            }
            Some(error) => {
                let text = exception_text(error);
                if !text.contains("SyntaxError") {
                    reply.send(Ok(json!({"exceptionDetails": {"text": text}})));
                    return;
                }
                let script = again.clone();
                let source = expression.clone();
                let check = RcBlock::new(move |ran: *mut AnyObject, _: *mut NSError| {
                    let ran = plain_value(unsafe { ran.as_ref() }) == json!("yes");
                    if ran {
                        reply.send(Ok(json!({"exceptionDetails": {"text": text.clone()}})));
                    } else {
                        run_script(&script, &source, reply.clone());
                    }
                });
                unsafe {
                    again.evaluateJavaScript_completionHandler(
                        &NSString::from_str(&format!(
                            "globalThis.__teamsRan === {run} ? 'yes' : 'no'"
                        )),
                        Some(&check),
                    )
                };
            }
        }
    });
    unsafe {
        webview.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(&body),
            None,
            None,
            &world,
            Some(&block),
        )
    };
}

fn run_script(webview: &WKWebView, source: &str, reply: Responder<Result<Value>>) {
    let block = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
        let answer = match unsafe { error.as_ref() } {
            None => json!({"result": {"value": plain_value(unsafe { result.as_ref() })}}),
            Some(error) if error.code() == UNSUPPORTED_RESULT => json!({"result": {}}),
            Some(error) => json!({"exceptionDetails": {"text": exception_text(error)}}),
        };
        reply.send(Ok(answer));
    });
    unsafe {
        webview.evaluateJavaScript_completionHandler(&NSString::from_str(source), Some(&block))
    };
}

fn cookie_json(cookie: &NSHTTPCookie) -> Value {
    let mut out = json!({
        "name": cookie.name().to_string(),
        "value": cookie.value().to_string(),
        "domain": cookie.domain().to_string(),
        "path": cookie.path().to_string(),
        "secure": cookie.isSecure(),
        "httpOnly": cookie.isHTTPOnly(),
    });
    match cookie.expiresDate() {
        Some(date) => {
            out["expires"] = json!(date.timeIntervalSince1970());
            out["session"] = json!(false);
        }
        None => {
            out["expires"] = json!(-1);
            out["session"] = json!(true);
        }
    }
    if let Some(policy) = cookie.sameSitePolicy() {
        let policy = policy.to_string();
        out["sameSite"] = json!(match policy.as_str() {
            "lax" => "Lax",
            "strict" => "Strict",
            other => other,
        });
    }
    out
}

/// A CDP `Storage.setCookies` entry as an `NSHTTPCookie`.
fn cookie_of(cookie: &Value) -> Option<Retained<NSHTTPCookie>> {
    let text = |key: &str| cookie[key].as_str().map(NSString::from_str);
    let domain = text("domain").or_else(|| {
        cookie["url"]
            .as_str()
            .and_then(|url| url.split("://").nth(1))
            .and_then(|rest| rest.split(['/', ':']).next())
            .map(NSString::from_str)
    })?;
    let mut keys: Vec<&NSString> = Vec::new();
    let mut values: Vec<Retained<AnyObject>> = Vec::new();
    let name = text("name")?;
    let value = text("value").unwrap_or_else(|| NSString::from_str(""));
    let path = text("path").unwrap_or_else(|| NSString::from_str("/"));
    unsafe {
        keys.extend([
            NSHTTPCookieName,
            NSHTTPCookieValue,
            NSHTTPCookieDomain,
            NSHTTPCookiePath,
        ]);
        values.extend([
            Retained::into_super(Retained::into_super(name)),
            Retained::into_super(Retained::into_super(value)),
            Retained::into_super(Retained::into_super(domain)),
            Retained::into_super(Retained::into_super(path)),
        ]);
        if cookie["secure"].as_bool() == Some(true) {
            keys.push(NSHTTPCookieSecure);
            values.push(Retained::into_super(Retained::into_super(
                NSString::from_str("TRUE"),
            )));
        }
        if let Some(expires) = cookie["expires"].as_f64().filter(|expires| *expires > 0.0) {
            keys.push(NSHTTPCookieExpires);
            values.push(Retained::into_super(Retained::into_super(
                NSDate::dateWithTimeIntervalSince1970(expires),
            )));
        }
        match cookie["sameSite"].as_str() {
            Some("Lax") => {
                keys.push(NSHTTPCookieSameSitePolicy);
                values.push(Retained::into_super(Retained::into_super(
                    NSString::from_str(&NSHTTPCookieSameSiteLax.to_string()),
                )));
            }
            Some("Strict") => {
                keys.push(NSHTTPCookieSameSitePolicy);
                values.push(Retained::into_super(Retained::into_super(
                    NSString::from_str(&NSHTTPCookieSameSiteStrict.to_string()),
                )));
            }
            _ => {}
        }
    }
    let objects: Vec<&AnyObject> = values.iter().map(|value| &**value).collect();
    let properties = NSDictionary::from_slices(&keys, &objects);
    unsafe { NSHTTPCookie::cookieWithProperties(&properties) }
}

/// One CDP command for page `page`, answered through `reply`.
fn translate(
    mtm: MainThreadMarker,
    page: u32,
    method: String,
    params: Value,
    reply: Responder<Result<Value>>,
) {
    let Some((webview, store)) =
        with_page(page, |state| (state.webview.clone(), state.store.clone()))
    else {
        reply.send(Err(no_engine("the page is closed")));
        return;
    };
    let text = |key: &str| params[key].as_str().unwrap_or_default().to_owned();
    match method.as_str() {
        "Runtime.enable" | "Runtime.disable" | "Page.enable" | "Page.disable" => {
            reply.send(Ok(json!({})))
        }
        "Runtime.evaluate" => evaluate(webview, text("expression"), reply),
        "Runtime.addBinding" => {
            let name = text("name");
            with_page(page, |state| {
                *state.bindings.entry(name.clone()).or_default() += 1
            });
            let source = binding_source(&name);
            add_script(mtm, page, binding_id(&name), source.clone());
            run_script(&webview, &source, Responder(Arc::new(Mutex::new(None))));
            reply.send(Ok(json!({})));
        }
        "Runtime.removeBinding" => {
            let name = text("name");
            let last = with_page(page, |state| match state.bindings.get_mut(&name) {
                Some(count) if *count > 1 => {
                    *count -= 1;
                    false
                }
                _ => {
                    state.bindings.remove(&name);
                    true
                }
            });
            if last == Some(true) {
                remove_script(mtm, page, &binding_id(&name));
            }
            reply.send(Ok(json!({})));
        }
        "Page.addScriptToEvaluateOnNewDocument" => {
            static NEXT: AtomicU32 = AtomicU32::new(1);
            let identifier = format!("script:{}", NEXT.fetch_add(1, Ordering::Relaxed));
            add_script(mtm, page, identifier.clone(), text("source"));
            reply.send(Ok(json!({"identifier": identifier})));
        }
        "Page.removeScriptToEvaluateOnNewDocument" => {
            remove_script(mtm, page, &text("identifier"));
            reply.send(Ok(json!({})));
        }
        "Page.navigate" => reply.send(
            load(&webview, &Load::Url(text("url")))
                .map(|()| json!({}))
                .map_err(Error::Cdp),
        ),
        "Page.reload" => {
            unsafe { webview.reload() };
            reply.send(Ok(json!({})));
        }
        "Storage.getCookies" => {
            let block = RcBlock::new(move |cookies: NonNull<NSArray<NSHTTPCookie>>| {
                let cookies = unsafe { cookies.as_ref() };
                let list: Vec<Value> = cookies.iter().map(|cookie| cookie_json(&cookie)).collect();
                reply.send(Ok(json!({"cookies": list})));
            });
            unsafe { store.httpCookieStore().getAllCookies(&block) };
        }
        "Storage.setCookies" => {
            let cookies: Vec<Retained<NSHTTPCookie>> = params["cookies"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(cookie_of)
                .collect();
            let left = Arc::new(Mutex::new(cookies.len()));
            if cookies.is_empty() {
                reply.send(Ok(json!({})));
            }
            let cookie_store = unsafe { store.httpCookieStore() };
            for cookie in cookies {
                let (left, reply) = (left.clone(), reply.clone());
                let block = RcBlock::new(move || {
                    let mut left = left.lock().expect("cookies left");
                    *left -= 1;
                    if *left == 0 {
                        reply.send(Ok(json!({})));
                    }
                });
                unsafe { cookie_store.setCookie_completionHandler(&cookie, Some(&block)) };
            }
        }
        other => reply.send(Err(Error::Cdp(format!(
            "{other} is not available in WebKit"
        )))),
    }
}

fn no_engine(reason: &str) -> Error {
    Error::NoBrowser {
        endpoint: ENDPOINT_NAME.into(),
        reason: reason.into(),
    }
}

/// Page `page` as `session` reaches a tab.
pub struct PageTransport {
    page: u32,
    /// Only the Teams page counts as the app's tab; the self test's page is opened as it is.
    teams: bool,
}

impl PageTransport {
    async fn exists(&self) -> bool {
        let page = self.page;
        on_main(move |_, reply| reply.send(with_page(page, |_| ()).is_some()))
            .await
            .unwrap_or(false)
    }

    fn open_now(&self, with_events: bool) -> OpenedTab {
        let channel = TabChannel::new(with_events);
        let page = self.page;
        if let Some(sink) = channel.event_sink.clone() {
            DispatchQueue::main().exec_async(move || {
                with_page(page, |state| state.subscribers.push(sink));
            });
        }
        tokio::spawn(serve(page, channel.commands, channel.event_sink));
        (channel.control, channel.events)
    }
}

impl Transport for PageTransport {
    fn check(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            match self.exists().await {
                true => Ok(()),
                false => Err(no_engine("the Teams page is not loaded")),
            }
        })
    }

    fn open(&self, app: App, with_events: bool) -> BoxFuture<'_, Result<Option<OpenedTab>>> {
        Box::pin(async move {
            if !self.exists().await {
                return Ok(None);
            }
            if self.teams && (app != App::Teams || !app.is_app_url(&seen(self.page).url)) {
                return Ok(None);
            }
            Ok(Some(self.open_now(with_events)))
        })
    }

    fn wake(&self, app: App) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let page = self.page;
            let url = seen(page).url;
            let target = app
                .is_park_url(&url)
                .then(|| app.start_url_like(&url).to_owned());
            on_main(move |_, reply: Responder<()>| {
                if let Some(webview) = with_page(page, |state| state.webview.clone()) {
                    match &target {
                        Some(url) => {
                            let _ = load(&webview, &Load::Url(url.clone()));
                        }
                        None => {
                            unsafe { webview.reload() };
                        }
                    }
                }
                reply.send(());
            })
            .await;
            Ok(())
        })
    }

    fn diagnose(&self) -> BoxFuture<'_, Result<Diagnosis>> {
        Box::pin(async move {
            let url = seen(self.page).url;
            Ok(Diagnosis {
                login_pending: is_login_url(&url),
                app_tab_open: App::Teams.is_app_url(&url),
            })
        })
    }

    fn supports_cdp(&self) -> bool {
        false
    }

    fn supports_cookie_storage(&self) -> bool {
        true
    }
}

/// One tab channel: each command runs on the main thread; what the channel injected or bound
/// is taken away when `session` drops it, since the page outlives every command.
async fn serve(
    page: u32,
    mut commands: mpsc::UnboundedReceiver<TabCommand>,
    sink: Option<mpsc::UnboundedSender<TabEvent>>,
) {
    let added: Arc<Mutex<(Vec<String>, Vec<String>)>> = Arc::default();
    let mut open = true;
    loop {
        tokio::select! {
            command = commands.recv(), if open => match command {
                Some(command) => {
                    let added = added.clone();
                    tokio::spawn(async move {
                        let TabCommand { method, params, .. } = &command;
                        let (method, params) = (method.clone(), params.clone());
                        let outcome = on_main({
                            let (method, params) = (method.clone(), params.clone());
                            move |mtm, reply| translate(mtm, page, method, params, reply)
                        })
                        .await
                        .unwrap_or_else(|| Err(no_engine("the main thread stopped")));
                        if let Ok(answer) = &outcome {
                            let mut added = added.lock().expect("added");
                            match method.as_str() {
                                "Page.addScriptToEvaluateOnNewDocument" => {
                                    if let Some(id) = answer["identifier"].as_str() {
                                        added.0.push(id.to_owned());
                                    }
                                }
                                "Runtime.addBinding" => {
                                    added.1.push(params["name"].as_str().unwrap_or_default().to_owned());
                                }
                                _ => {}
                            }
                        }
                        command.respond(outcome);
                    });
                }
                None if sink.is_none() => break,
                None => open = false,
            },
            _ = closed(&sink) => break,
        }
    }
    let (scripts, bindings) = std::mem::take(&mut *added.lock().expect("added"));
    DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("main queue");
        for script in scripts {
            remove_script(mtm, page, &script);
        }
        for name in bindings {
            translate(
                mtm,
                page,
                "Runtime.removeBinding".into(),
                json!({"name": name}),
                Responder(Arc::new(Mutex::new(None))),
            );
        }
        with_page(page, |state| {
            state
                .subscribers
                .retain(|subscriber| !subscriber.is_closed())
        });
    });
}

async fn closed(sink: &Option<mpsc::UnboundedSender<TabEvent>>) {
    match sink {
        Some(sink) => sink.closed().await,
        None => std::future::pending().await,
    }
}

/// A random data store identifier, in the UUID text form WebKit takes.
fn new_store_id() -> String {
    let hex = super::random_hex(16);
    format!(
        "{}-{}-4{}-a{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
    .to_uppercase()
}

/// Brings WebKit up in this process. Its data store calls dispatch to WebKit's own run loop,
/// which exists only once a web view has been made: removing a store first thing crashes in
/// `WTF::RunLoop::dispatch` (found by removing a store in a fresh helper at logout). The web
/// view has a store that writes nothing to disk.
fn wake_webkit(mtm: MainThreadMarker) {
    thread_local! {
        static AWAKE: RefCell<Option<Retained<WKWebView>>> = const { RefCell::new(None) };
    }
    AWAKE.with(|awake| {
        if awake.borrow().is_some() {
            return;
        }
        let configuration = unsafe { WKWebViewConfiguration::new(mtm) };
        unsafe {
            configuration.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm))
        };
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1.0, 1.0));
        let webview = unsafe {
            WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), frame, &configuration)
        };
        *awake.borrow_mut() = Some(webview);
    });
}

async fn remove_store(store: String) -> std::result::Result<(), String> {
    let mut last = String::new();
    for _ in 0..STORE_REMOVE_TRIES {
        let store = store.clone();
        let outcome = on_main(
            move |mtm, reply: Responder<std::result::Result<(), String>>| {
                let identifier = match uuid(&store) {
                    Ok(identifier) => identifier,
                    Err(error) => return reply.send(Err(error)),
                };
                wake_webkit(mtm);
                let block = RcBlock::new(move |error: *mut NSError| {
                    reply.send(match unsafe { error.as_ref() } {
                        None => Ok(()),
                        Some(error) => Err(error.localizedDescription().to_string()),
                    });
                });
                unsafe {
                    WKWebsiteDataStore::removeDataStoreForIdentifier_completionHandler(
                        &identifier,
                        &block,
                        mtm,
                    )
                };
            },
        )
        .await
        .unwrap_or_else(|| Err("the main thread stopped".into()));
        match outcome {
            Ok(()) => return Ok(()),
            // A web view just closed may hold the store for a moment.
            Err(error) => last = error,
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Err(last)
}

pub struct WebKitHost {
    store: String,
    transport: Arc<PageTransport>,
    started: tokio::sync::Mutex<bool>,
}

impl WebKitHost {
    pub fn new(home: &Home) -> std::result::Result<WebKitHost, Failure> {
        let file = home.webkit_store();
        let store = match std::fs::read_to_string(&file) {
            Ok(text) if uuid_shape(text.trim()) => text.trim().to_owned(),
            _ => {
                let store = new_store_id();
                std::fs::write(&file, &store)
                    .map_err(|error| Failure::failed(format!("{}: {error}", file.display())))?;
                store
            }
        };
        Ok(WebKitHost {
            store,
            transport: Arc::new(PageTransport {
                page: TEAMS_PAGE,
                teams: true,
            }),
            started: tokio::sync::Mutex::new(false),
        })
    }

    async fn ensure(&self) -> std::result::Result<(), Failure> {
        let mut started = self.started.lock().await;
        if *started && self.transport.exists().await {
            return Ok(());
        }
        let store = self.store.clone();
        let start = App::Teams.start_url(false).to_owned();
        on_main(move |mtm, reply| {
            reply.send(create_page(mtm, TEAMS_PAGE, &store, &Load::Url(start)))
        })
        .await
        .unwrap_or_else(|| Err("the main thread stopped".into()))
        .map_err(Failure::browser)?;
        *started = true;
        Ok(())
    }

    async fn close(&self) {
        on_main(|_, reply: Responder<()>| {
            close_page(TEAMS_PAGE);
            reply.send(());
        })
        .await;
        *self.started.lock().await = false;
    }
}

fn uuid_shape(text: &str) -> bool {
    text.len() == 36 && text.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

impl Page for WebKitHost {
    fn transport(&self) -> Arc<dyn Transport> {
        self.transport.clone()
    }

    fn url(&self) -> String {
        seen(TEAMS_PAGE).url
    }

    fn show(&self, visible: bool) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            on_main(move |mtm, reply: Responder<()>| {
                with_page(TEAMS_PAGE, |state| {
                    if visible {
                        state.window.makeKeyAndOrderFront(None);
                        NSApplication::sharedApplication(mtm).activate();
                    } else {
                        state.window.orderOut(None);
                    }
                });
                reply.send(());
            })
            .await;
        })
    }

    fn shown(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            on_main(|_, reply| {
                let main = with_page(TEAMS_PAGE, |state| state.window.isVisible()).unwrap_or(false);
                reply.send(main || popup_shown(TEAMS_PAGE))
            })
            .await
            .unwrap_or(false)
        })
    }
}

impl Host for WebKitHost {
    fn kind(&self) -> Kind {
        Kind::System
    }

    fn label(&self) -> String {
        "webkit".into()
    }

    fn transport(&self) -> Arc<dyn Transport> {
        self.transport.clone()
    }

    fn start(&self) -> BoxFuture<'_, std::result::Result<(), Failure>> {
        Box::pin(async move {
            self.ensure().await?;
            let started = Instant::now();
            loop {
                let seen = seen(TEAMS_PAGE);
                if is_login_url(&seen.url) {
                    return Err(Failure::signed_out());
                }
                if seen.settled {
                    if let Some(reason) = seen.failure {
                        return Err(Failure::failed(format!("Teams did not load: {reason}")));
                    }
                    return Ok(());
                }
                if started.elapsed() > LOAD_WAIT {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
    }

    fn login(&self, timeout: Duration) -> BoxFuture<'_, std::result::Result<(), Failure>> {
        Box::pin(async move {
            self.ensure().await?;
            SIGNING_IN.store(true, Ordering::SeqCst);
            let outcome = host::system_login(self, timeout).await;
            SIGNING_IN.store(false, Ordering::SeqCst);
            if outcome.is_ok() {
                // A popup the sign-in left open goes with it.
                on_main(|_, reply: Responder<()>| {
                    let open: Vec<Retained<WKWebView>> = with_page(TEAMS_PAGE, |state| {
                        state
                            .popups
                            .iter()
                            .map(|popup| popup.webview.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                    for webview in open {
                        close_popup(TEAMS_PAGE, &webview);
                    }
                    reply.send(());
                })
                .await;
            }
            outcome
        })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.transport.exists().await {
                host::persist_msal_key(&Host::transport(self)).await;
            }
            self.close().await;
        })
    }

    fn forget(&self) -> BoxFuture<'_, std::result::Result<(), Failure>> {
        Box::pin(async move {
            self.close().await;
            remove_store(self.store.clone()).await.map_err(|error| {
                Failure::failed(format!("the WebKit data store stays: {error}"))
            })?;
            Ok(())
        })
    }
}

static SELFTEST_PAGES: AtomicU32 = AtomicU32::new(1000);

/// A page of its own for the self test's remote half: the command opens it over the socket as
/// it opens the Teams page, so the tab path (open, call, events, close) runs end to end.
pub struct Probe {
    page: u32,
    store: String,
    pub transport: Arc<dyn Transport>,
}

impl Probe {
    pub async fn open() -> std::result::Result<Probe, Failure> {
        let page = SELFTEST_PAGES.fetch_add(1, Ordering::Relaxed);
        let store = new_store_id();
        let id = store.clone();
        on_main(move |mtm, reply| reply.send(create_page(mtm, page, &id, &selftest_html("probe"))))
            .await
            .unwrap_or_else(|| Err("the main thread stopped".into()))
            .map_err(Failure::failed)?;
        wait_settled(page).await.map_err(Failure::failed)?;
        Ok(Probe {
            page,
            store,
            transport: Arc::new(PageTransport { page, teams: false }),
        })
    }

    pub fn store(&self) -> String {
        self.store.clone()
    }

    pub async fn close(self) -> std::result::Result<(), Failure> {
        let page = self.page;
        on_main(move |_, reply: Responder<()>| {
            close_page(page);
            reply.send(());
        })
        .await;
        remove_store(self.store)
            .await
            .map_err(|error| Failure::failed(format!("probe store removal: {error}")))
    }
}

/// The offline check `scripts/verify.sh` runs: a page of its own in a data store of its own,
/// loaded from a string (no network), through the same translation `session` uses.
pub async fn selftest() -> std::result::Result<Value, Failure> {
    let page = SELFTEST_PAGES.fetch_add(1, Ordering::Relaxed);
    let store = new_store_id();
    let store_id = store.clone();
    let outcome = selftest_page(page, &store).await;
    on_main(move |_, reply: Responder<()>| {
        close_page(page);
        reply.send(());
    })
    .await;
    let removed = remove_store(store).await;
    let mut report =
        outcome.map_err(|step| Failure::failed(format!("engine self test: {step}")))?;
    removed
        .map_err(|error| Failure::failed(format!("engine self test: store removal: {error}")))?;
    report["store_removed"] = json!(true);
    report["store"] = json!(store_id);
    Ok(report)
}

const SELFTEST_BASE: &str = "https://selftest.invalid/";

fn selftest_html(mark: &str) -> Load {
    Load::Html {
        html: format!("<!doctype html><title>{mark}</title><p>{mark}</p>"),
        base: SELFTEST_BASE.into(),
    }
}

async fn wait_settled(page: u32) -> std::result::Result<(), String> {
    let started = Instant::now();
    while !seen(page).settled {
        if started.elapsed() > Duration::from_secs(15) {
            return Err("the page did not load".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    match seen(page).failure {
        Some(reason) => Err(format!("the page failed: {reason}")),
        None => Ok(()),
    }
}

async fn reload_html(page: u32, mark: &str) -> std::result::Result<(), String> {
    note(page, |seen| seen.settled = false);
    let what = selftest_html(mark);
    on_main(move |_, reply| {
        reply.send(match with_page(page, |state| state.webview.clone()) {
            Some(webview) => load(&webview, &what),
            None => Err("the page is closed".into()),
        })
    })
    .await
    .unwrap_or_else(|| Err("the main thread stopped".into()))?;
    wait_settled(page).await
}

async fn selftest_page(page: u32, store: &str) -> std::result::Result<Value, String> {
    let store_id = store.to_owned();
    on_main(move |mtm, reply| reply.send(create_page(mtm, page, &store_id, &selftest_html("one"))))
        .await
        .unwrap_or_else(|| Err("the main thread stopped".into()))?;
    wait_settled(page).await?;
    let transport = PageTransport { page, teams: false };
    let (control, events) = transport.open_now(true);
    let mut events = events.ok_or("no event channel")?;
    let step = |name: &str, error: Error| format!("{name}: {error}");

    let sum = control
        .evaluate("1 + 1")
        .await
        .map_err(|e| step("evaluate", e))?;
    if sum != json!(2.0) && sum != json!(2) {
        return Err(format!("evaluate: 1 + 1 gave {sum}"));
    }
    let awaited = control
        .evaluate("(async () => ({answer: 41 + 1, list: [true, null, 'x']}))()")
        .await
        .map_err(|e| step("await", e))?;
    if awaited != json!({"answer": 42, "list": [true, null, "x"]}) {
        return Err(format!("await: gave {awaited}"));
    }
    let statements = control
        .evaluate("var teamsSelftest = 3; teamsSelftest * 2")
        .await
        .map_err(|e| step("statements", e))?;
    if statements != json!(6.0) && statements != json!(6) {
        return Err(format!("statements: gave {statements}"));
    }
    if control
        .evaluate("throw new Error('expected')")
        .await
        .is_ok()
    {
        return Err("exception: a throwing script answered a value".into());
    }

    control
        .add_binding("teamsProbe")
        .await
        .map_err(|e| step("binding", e))?;
    control
        .evaluate("teamsProbe('pong')")
        .await
        .map_err(|e| step("binding call", e))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let event = tokio::time::timeout(left, events.recv())
            .await
            .map_err(|_| "binding: no call arrived".to_owned())?
            .ok_or("binding: the event channel closed")?;
        if event.binding_payload("teamsProbe") == Some("pong") {
            break;
        }
    }

    let script = control
        .call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": "globalThis.teamsInjected = 7;"}),
        )
        .await
        .map_err(|e| step("script", e))?;
    reload_html(page, "two").await?;
    let injected = control
        .evaluate("[globalThis.teamsInjected, typeof teamsProbe]")
        .await
        .map_err(|e| step("script after load", e))?;
    if injected != json!([7, "function"]) {
        return Err(format!("script: after a load the page had {injected}"));
    }
    let identifier = script["identifier"].as_str().unwrap_or_default().to_owned();
    control
        .remove_injected_script(&identifier)
        .await
        .map_err(|e| step("script removal", e))?;
    reload_html(page, "three").await?;
    let gone = control
        .evaluate("typeof globalThis.teamsInjected")
        .await
        .map_err(|e| step("script removal", e))?;
    if gone != json!("undefined") {
        return Err(format!("script removal: the script still ran ({gone})"));
    }

    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
        + 3600;
    control
        .call(
            "Storage.setCookies",
            json!({"cookies": [{
                "name": "teams-selftest", "value": "1", "domain": "selftest.invalid",
                "path": "/", "secure": true, "expires": expires, "sameSite": "Lax",
            }]}),
        )
        .await
        .map_err(|e| step("cookie set", e))?;
    let cookies = control
        .call("Storage.getCookies", json!({}))
        .await
        .map_err(|e| step("cookie get", e))?;
    let kept = cookies["cookies"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|cookie| {
            cookie["name"] == "teams-selftest"
                && cookie["value"] == "1"
                && cookie["session"] == false
        });
    if !kept {
        return Err(format!(
            "cookies: the cookie set was not read back ({cookies})"
        ));
    }

    // A page's window.open: a web view of its own in the page's configuration, which loads;
    // window.close() from the opener closes it. The test page is hidden, so is its popup.
    let opened = control
        .evaluate(
            "(() => { const w = window.open('about:blank', 'teamsPopup', 'width=480,height=600'); \
             if (!w) return 'blocked'; globalThis.teamsPopup = w; return 'opened'; })()",
        )
        .await
        .map_err(|e| step("popup", e))?;
    if opened != json!("opened") {
        return Err(format!("popup: window.open answered {opened}"));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while popup_log(page).loaded == 0 {
        if Instant::now() > deadline {
            return Err(format!(
                "popup: the new view did not load ({:?})",
                popup_log(page)
            ));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let written = control
        .evaluate(
            "(() => { const d = globalThis.teamsPopup.document; d.open(); \
             d.write('<title>popup</title>'); d.close(); return d.title; })()",
        )
        .await
        .map_err(|e| step("popup document", e))?;
    if written != json!("popup") {
        return Err(format!(
            "popup: the opener could not reach its document ({written})"
        ));
    }
    let visible = on_main(move |_, reply| reply.send(popup_shown(page)))
        .await
        .unwrap_or(true);
    if visible {
        return Err("popup: a hidden page's popup showed a window".into());
    }
    control
        .evaluate("globalThis.teamsPopup.close()")
        .await
        .map_err(|e| step("popup close", e))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let log = popup_log(page);
        let left = on_main(move |_, reply| {
            reply.send(with_page(page, |state| state.popups.len()).unwrap_or(0))
        })
        .await
        .unwrap_or(1);
        if log.closed == 1 && left == 0 {
            break;
        }
        if Instant::now() > deadline {
            return Err(format!(
                "popup: window.close() did not close it ({log:?}, {left} left)"
            ));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    Ok(json!({
        "engine": "webkit",
        "popup": true,
        "user_agent": user_agent(),
        "evaluate": true,
        "await": true,
        "statements": true,
        "exception": true,
        "binding": true,
        "script": true,
        "cookies": true,
    }))
}
