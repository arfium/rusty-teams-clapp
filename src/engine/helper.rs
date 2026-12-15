//! The helper process: one per data folder (a file lock says so), listening on a socket only
//! commands that show the token in the data folder may use. It holds one engine at a time and
//! hands its page to every command that connects.

use std::collections::HashMap;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use session::TabControl;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, mpsc};

use super::host::{self, Host};
use super::{Kind, wire};
use crate::home::Home;
use crate::out::Failure;

const STOP_BUDGET: Duration = Duration::from_secs(15);

struct State {
    home: Home,
    token: String,
    build: String,
    host: tokio::sync::Mutex<Option<Arc<dyn Host>>>,
    connections: AtomicUsize,
    last_active: Mutex<Instant>,
    next_tab: AtomicU64,
    shutdown: Notify,
    #[cfg(target_os = "macos")]
    probe: tokio::sync::Mutex<Option<super::webkit::Probe>>,
}

fn log(line: &str) {
    eprintln!("{} {line}", chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ"));
}

/// `teams __engine`. On macOS AppKit must own the main thread, so the helper runs on a worker
/// thread while the main thread runs the application loop the web view needs.
pub fn run(home: Home) -> ExitCode {
    #[cfg(target_os = "macos")]
    {
        std::thread::spawn(move || {
            let code = serve_blocking(home);
            std::process::exit(code);
        });
        super::webkit::run_main_loop();
        ExitCode::SUCCESS
    }
    #[cfg(not(target_os = "macos"))]
    {
        ExitCode::from(serve_blocking(home) as u8)
    }
}

fn serve_blocking(home: Home) -> i32 {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            log(&format!("no runtime: {error}"));
            return 1;
        }
    };
    let code = runtime.block_on(serve(home));
    runtime.shutdown_timeout(Duration::from_millis(500));
    code
}

async fn serve(home: Home) -> i32 {
    if let Err(error) = home.ensure() {
        log(&error);
        return 1;
    }
    let lock = match std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.engine_lock())
    {
        Ok(file) => file,
        Err(error) => {
            log(&format!("lock: {error}"));
            return 1;
        }
    };
    if lock.try_lock().is_err() {
        log("another helper holds this data folder");
        return 0;
    }
    let token = super::random_hex(16);
    if let Err(error) = write_private(&home.engine_token(), &token) {
        log(&format!("token: {error}"));
        return 1;
    }
    let state = Arc::new(State {
        home,
        token,
        build: super::build_id(),
        host: tokio::sync::Mutex::new(None),
        connections: AtomicUsize::new(0),
        last_active: Mutex::new(Instant::now()),
        next_tab: AtomicU64::new(1),
        shutdown: Notify::new(),
        #[cfg(target_os = "macos")]
        probe: tokio::sync::Mutex::new(None),
    });
    tokio::spawn(idle_watch(state.clone()));
    log(&format!("helper {} listening", state.build));
    let outcome = listen(state.clone()).await;
    if let Err(error) = &outcome {
        log(&format!("listen: {error}"));
    }
    if let Some(host) = state.host.lock().await.take() {
        let _ = tokio::time::timeout(STOP_BUDGET, host.stop()).await;
    }
    #[cfg(unix)]
    let _ = std::fs::remove_file(super::address(&state.home));
    let _ = std::fs::remove_file(state.home.engine_token());
    log("helper stopped");
    drop(lock);
    i32::from(outcome.is_err())
}

fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write;
    options.open(path)?.write_all(text.as_bytes())
}

async fn idle_watch(state: Arc<State>) {
    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let idle = state.last_active.lock().expect("last active").elapsed();
        if state.connections.load(Ordering::SeqCst) == 0 && idle > super::IDLE {
            log("idle: stopping");
            state.shutdown.notify_one();
            return;
        }
    }
}

#[cfg(unix)]
async fn listen(state: Arc<State>) -> std::io::Result<()> {
    let address = super::address(&state.home);
    let _ = std::fs::remove_file(&address);
    let listener = tokio::net::UnixListener::bind(&address)?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&address, std::fs::Permissions::from_mode(0o600))?;
    }
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                tokio::spawn(connection(state.clone(), stream));
            }
            _ = state.shutdown.notified() => return Ok(()),
        }
    }
}

#[cfg(windows)]
async fn listen(state: Arc<State>) -> std::io::Result<()> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let address = super::address(&state.home);
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&address)?;
    loop {
        tokio::select! {
            connected = server.connect() => {
                connected?;
                let client = server;
                server = ServerOptions::new().reject_remote_clients(true).create(&address)?;
                tokio::spawn(connection(state.clone(), client));
            }
            _ = state.shutdown.notified() => return Ok(()),
        }
    }
}

/// The tabs one command opened, closed when it disconnects.
type Tabs = Arc<Mutex<HashMap<u64, (TabControl, Option<tokio::task::JoinHandle<()>>)>>>;

async fn connection<S>(state: Arc<State>, stream: S)
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (read, mut write) = tokio::io::split(stream);
    let (writer, mut outgoing) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        while let Some(line) = outgoing.recv().await {
            let mut text = line.to_string();
            text.push('\n');
            if write.write_all(text.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    let mut lines = BufReader::new(read).lines();
    let Ok(Some(first)) = lines.next_line().await else {
        return;
    };
    let hello: Value = serde_json::from_str(&first).unwrap_or_default();
    let id = hello["id"].clone();
    if hello["op"] != "hello" || hello["token"].as_str() != Some(state.token.as_str()) {
        let failure = Failure::failed("the engine helper refused a command without its token");
        let _ = writer.send(json!({"id": id, "err": wire::failure_json(&failure)}));
        return;
    }
    let _ = writer.send(json!({"id": id, "ok": {"build": state.build, "pid": std::process::id()}}));
    state.connections.fetch_add(1, Ordering::SeqCst);
    let tabs: Tabs = Arc::default();
    while let Ok(Some(line)) = lines.next_line().await {
        *state.last_active.lock().expect("last active") = Instant::now();
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let (state, tabs, writer) = (state.clone(), tabs.clone(), writer.clone());
        tokio::spawn(async move {
            let id = request["id"].clone();
            let answer = match handle(&state, &tabs, &writer, &request).await {
                Ok(value) => json!({"id": id, "ok": value}),
                Err(error) => json!({"id": id, "err": error}),
            };
            let _ = writer.send(answer);
            if request["op"] == "stop" || request["op"] == "forget" {
                // The answer goes out first, then the helper stops.
                tokio::time::sleep(Duration::from_millis(100)).await;
                state.shutdown.notify_one();
            }
        });
    }
    for (_, (_, forward)) in tabs.lock().expect("tabs").drain() {
        if let Some(forward) = forward {
            forward.abort();
        }
    }
    *state.last_active.lock().expect("last active") = Instant::now();
    state.connections.fetch_sub(1, Ordering::SeqCst);
}

fn kind_of(request: &Value, home: &Home) -> Kind {
    request["engine"]
        .as_str()
        .and_then(Kind::parse)
        .or_else(|| home.engine())
        .unwrap_or(Kind::System)
}

/// The engine of `kind`, created (and any other one stopped) when needed.
async fn host(state: &State, kind: Kind) -> Result<Arc<dyn Host>, Value> {
    let mut slot = state.host.lock().await;
    if let Some(host) = slot.as_ref()
        && host.kind() == kind
    {
        return Ok(host.clone());
    }
    if let Some(old) = slot.take() {
        old.stop().await;
    }
    let created: Arc<dyn Host> = host::create(kind, &state.home)
        .map_err(|failure| wire::failure_json(&failure))?
        .into();
    log(&format!("engine: {}", created.label()));
    *slot = Some(created.clone());
    Ok(created)
}

/// The self test's own page, which `open` with the app `selftest` reaches.
async fn probe_transport(state: &State) -> Result<Arc<dyn session::Transport>, Value> {
    #[cfg(target_os = "macos")]
    if let Some(probe) = state.probe.lock().await.as_ref() {
        return Ok(probe.transport.clone());
    }
    let _ = state;
    Err(failure(Failure::usage(
        "no self test page: send probe first",
    )))
}

async fn current(state: &State) -> Result<Arc<dyn Host>, Value> {
    let kind = state.home.engine().unwrap_or(Kind::System);
    host(state, kind).await
}

fn session_error(error: session::Error) -> Value {
    wire::session_error_json(&error)
}

fn failure(failure: Failure) -> Value {
    wire::failure_json(&failure)
}

async fn handle(
    state: &State,
    tabs: &Tabs,
    writer: &mpsc::UnboundedSender<Value>,
    request: &Value,
) -> Result<Value, Value> {
    let app = || {
        wire::app_of(request["app"].as_str().unwrap_or("teams"))
            .ok_or_else(|| failure(Failure::usage("unknown app")))
    };
    match request["op"].as_str().unwrap_or_default() {
        "start" => {
            let host = host(state, kind_of(request, &state.home)).await?;
            host.start().await.map_err(failure)?;
            let transport = host.transport();
            Ok(json!({
                "engine": host.label(),
                "cdp": transport.supports_cdp(),
                "cookies": transport.supports_cookie_storage(),
            }))
        }
        "login" => {
            let host = host(state, kind_of(request, &state.home)).await?;
            let timeout = Duration::from_secs(request["timeout"].as_u64().unwrap_or(300));
            log(&format!("login in {}", host.label()));
            host.login(timeout).await.map_err(failure)?;
            log("signed in");
            Ok(json!({"engine": host.label()}))
        }
        "check" => {
            let host = current(state).await?;
            host.transport().check().await.map_err(session_error)?;
            Ok(json!({}))
        }
        "diagnose" => {
            let host = current(state).await?;
            let diagnosis = host.transport().diagnose().await.map_err(session_error)?;
            Ok(json!({
                "login_pending": diagnosis.login_pending,
                "app_tab_open": diagnosis.app_tab_open,
            }))
        }
        "wake" => {
            let host = current(state).await?;
            host.transport().wake(app()?).await.map_err(session_error)?;
            Ok(json!({}))
        }
        "hold" => {
            let host = current(state).await?;
            host.transport()
                .hold(app()?, request["held"].as_bool().unwrap_or(false));
            Ok(json!({}))
        }
        "open" => {
            let events = request["events"].as_bool().unwrap_or(false);
            let transport = match request["app"].as_str() {
                Some("selftest") => probe_transport(state).await?,
                _ => current(state).await?.transport(),
            };
            let app = if request["app"] == "selftest" {
                session::App::Teams
            } else {
                app()?
            };
            let Some((control, tab_events)) =
                transport.open(app, events).await.map_err(session_error)?
            else {
                return Ok(json!({"tab": null}));
            };
            let tab = state.next_tab.fetch_add(1, Ordering::Relaxed);
            let forward = tab_events.map(|mut tab_events| {
                let writer = writer.clone();
                tokio::spawn(async move {
                    while let Some(event) = tab_events.recv().await {
                        let line = json!({"tab": tab, "event": {"method": event.method, "params": event.params}});
                        if writer.send(line).is_err() {
                            break;
                        }
                    }
                })
            });
            tabs.lock().expect("tabs").insert(tab, (control, forward));
            Ok(json!({"tab": tab}))
        }
        "call" => {
            let tab = request["tab"].as_u64().unwrap_or_default();
            let control = tabs
                .lock()
                .expect("tabs")
                .get(&tab)
                .map(|(control, _)| control.clone())
                .ok_or_else(|| {
                    session_error(session::Error::Cdp("tab connection closed".into()))
                })?;
            let method = request["method"].as_str().unwrap_or_default();
            control
                .call(method, request["params"].clone())
                .await
                .map_err(session_error)
        }
        "close" => {
            let tab = request["tab"].as_u64().unwrap_or_default();
            if let Some((_, Some(forward))) = tabs.lock().expect("tabs").remove(&tab) {
                forward.abort();
            }
            Ok(json!({}))
        }
        "stop" => Ok(json!({"stopped": true})),
        "ping" => Ok(json!({"pid": std::process::id(), "build": state.build})),
        "forget" => {
            let kind = kind_of(request, &state.home);
            let running = state.host.lock().await.take();
            match running {
                Some(host) if host.kind() == kind => host.forget().await.map_err(failure)?,
                other => {
                    if let Some(other) = other {
                        other.stop().await;
                    }
                    host::forget_idle(kind, &state.home)
                        .await
                        .map_err(failure)?;
                }
            }
            Ok(json!({"forgotten": kind.as_str()}))
        }
        "selftest" => host::selftest(&state.home).await.map_err(failure),
        #[cfg(target_os = "macos")]
        "probe" => {
            let mut probe = state.probe.lock().await;
            if probe.is_none() {
                *probe = Some(super::webkit::Probe::open().await.map_err(failure)?);
            }
            Ok(json!({}))
        }
        #[cfg(target_os = "macos")]
        "probe_end" => {
            let Some(probe) = state.probe.lock().await.take() else {
                return Ok(json!({}));
            };
            let store = probe.store();
            probe.close().await.map_err(failure)?;
            Ok(json!({"store": store}))
        }
        other => Err(failure(Failure::usage(format!(
            "unknown helper op {other}"
        )))),
    }
}
