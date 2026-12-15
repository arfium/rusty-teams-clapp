//! A command's side of the helper: start it when it is not running, talk to it, and offer its
//! page to `session` as a [`session::Transport`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use session::{
    App, BoxFuture, Diagnosis, OpenedTab, Result, TabChannel, TabCommand, TabEvent, Transport,
};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use super::wire;
use crate::home::Home;
use crate::out::Failure;

const START_WAIT: Duration = Duration::from_secs(20);
const RETRY: Duration = Duration::from_millis(100);

type Reply = std::result::Result<Value, Value>;

pub struct Client {
    writer: mpsc::UnboundedSender<String>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Reply>>>,
    sinks: Mutex<HashMap<u64, mpsc::UnboundedSender<TabEvent>>>,
    next: AtomicU64,
}

fn stopped() -> Value {
    json!({"kind": "no_browser", "endpoint": "the engine helper", "reason": "the engine helper stopped"})
}

impl Client {
    fn start<S>(stream: S) -> Arc<Client>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (read, mut write) = tokio::io::split(stream);
        let (writer, mut lines) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(mut line) = lines.recv().await {
                line.push('\n');
                if write.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        let client = Arc::new(Client {
            writer,
            pending: Mutex::new(HashMap::new()),
            sinks: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
        });
        let reader = client.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                reader.dispatch(message);
            }
            for (_, reply) in reader.pending.lock().expect("pending").drain() {
                let _ = reply.send(Err(stopped()));
            }
            reader.sinks.lock().expect("sinks").clear();
        });
        client
    }

    fn dispatch(&self, message: Value) {
        if let Some(tab) = message["tab"].as_u64() {
            let event = TabEvent {
                method: message["event"]["method"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                params: message["event"]["params"].clone(),
            };
            if let Some(sink) = self.sinks.lock().expect("sinks").get(&tab) {
                let _ = sink.send(event);
            }
            return;
        }
        let Some(id) = message["id"].as_u64() else {
            return;
        };
        let Some(reply) = self.pending.lock().expect("pending").remove(&id) else {
            return;
        };
        let _ = reply.send(match message.get("err") {
            Some(error) => Err(error.clone()),
            None => Ok(message["ok"].clone()),
        });
    }

    /// Sends `request` (an object with `op`) and waits for its answer.
    pub async fn request(&self, mut request: Value) -> Reply {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        request["id"] = json!(id);
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().expect("pending").insert(id, sender);
        if self.writer.send(request.to_string()).is_err() {
            self.pending.lock().expect("pending").remove(&id);
            return Err(stopped());
        }
        receiver.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// Sends `request` without waiting for an answer.
    fn notify(&self, mut request: Value) {
        request["id"] = json!(0);
        let _ = self.writer.send(request.to_string());
    }
}

#[cfg(unix)]
async fn dial(home: &Home) -> Option<tokio::net::UnixStream> {
    tokio::net::UnixStream::connect(super::address(home))
        .await
        .ok()
}

#[cfg(windows)]
async fn dial(home: &Home) -> Option<tokio::net::windows::named_pipe::NamedPipeClient> {
    tokio::net::windows::named_pipe::ClientOptions::new()
        .open(super::address(home))
        .ok()
}

/// Starts the helper, detached: no inherited output (a launcher that reads the command's
/// output would wait for it), its own session or process group (a launcher that ends the
/// command's group would end it), the data folder as its working folder.
pub fn spawn(home: &Home) -> std::result::Result<(), Failure> {
    let executable = std::env::current_exe()
        .map_err(|error| Failure::failed(format!("cannot find this program: {error}")))?;
    home.ensure().map_err(Failure::failed)?;
    let log = std::fs::File::create(home.engine_log())
        .map_err(|error| Failure::failed(format!("engine log: {error}")))?;
    let mut command = std::process::Command::new(executable);
    command
        .arg(super::HELPER_ARG)
        .env("TEAMS_CLAPP_HOME", &home.root)
        .current_dir(&home.root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and touches nothing of the parent.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        disinherit_stdio();
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        command.creation_flags(
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB,
        );
        if let Ok(child) = command.spawn() {
            return reap(child);
        }
        // A job that forbids breaking away refuses the flag: start inside it instead.
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let child = command
        .spawn()
        .map_err(|error| Failure::failed(format!("the engine helper did not start: {error}")))?;
    reap(child)
}

/// Windows passes every inheritable handle to a new process, and this command's own output
/// pipe is one: the helper would hold it open, and whoever reads this command's output (a
/// launcher's `wait_with_output`) would wait for the helper's whole life. Clatch met it as a
/// three-hour CI hang (clatch-core `process::disinherit_stdio`, the same fix). Clearing the
/// flag on our std handles keeps them working here. Best effort.
#[cfg(windows)]
fn disinherit_stdio() {
    const HANDLE_FLAG_INHERIT: u32 = 1;
    // STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE.
    const STD_HANDLES: [u32; 3] = [-10i32 as u32, -11i32 as u32, -12i32 as u32];
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
        fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    for which in STD_HANDLES {
        // SAFETY: plain values in and out; an invalid handle only makes the call fail.
        unsafe {
            let handle = GetStdHandle(which);
            if !handle.is_null() && handle as isize != -1 {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

fn reap(mut child: std::process::Child) -> std::result::Result<(), Failure> {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// The helper of this data folder, started when `start` and it is not running; `None` when it
/// is not running and `start` is false. A helper of another build is stopped and replaced.
pub async fn connect(
    home: &Home,
    start: bool,
) -> std::result::Result<Option<Arc<Client>>, Failure> {
    let mut replaced = false;
    loop {
        let stream = match dial(home).await {
            Some(stream) => stream,
            None if !start => return Ok(None),
            None => {
                spawn(home)?;
                wait_for_helper(home).await?
            }
        };
        let client = Client::start(stream);
        let token = std::fs::read_to_string(home.engine_token()).unwrap_or_default();
        let hello = client
            .request(json!({"op": "hello", "token": token.trim()}))
            .await
            .map_err(|error| wire::failure(&error))?;
        if hello["build"].as_str() == Some(super::build_id().as_str()) || replaced {
            return Ok(Some(client));
        }
        // Another build of this program left its helper running: stop it, start ours.
        let _ = client.request(json!({"op": "stop"})).await;
        drop(client);
        wait_for_exit(home).await;
        replaced = true;
        if !start {
            return Ok(None);
        }
    }
}

#[cfg(unix)]
type Stream = tokio::net::UnixStream;
#[cfg(windows)]
type Stream = tokio::net::windows::named_pipe::NamedPipeClient;

async fn wait_for_helper(home: &Home) -> std::result::Result<Stream, Failure> {
    let started = Instant::now();
    loop {
        if let Some(stream) = dial(home).await {
            return Ok(stream);
        }
        if started.elapsed() > START_WAIT {
            let log = std::fs::read_to_string(home.engine_log()).unwrap_or_default();
            let last = log.lines().last().unwrap_or("no word from it").to_owned();
            return Err(Failure::failed(format!(
                "the engine helper did not answer within {} s: {last}",
                START_WAIT.as_secs()
            )));
        }
        tokio::time::sleep(RETRY).await;
    }
}

/// Waits until no helper answers, at most `START_WAIT`.
pub async fn wait_for_exit(home: &Home) {
    let started = Instant::now();
    while dial(home).await.is_some() && started.elapsed() < START_WAIT {
        tokio::time::sleep(RETRY).await;
    }
    // The lock outlives the socket by a moment while the helper writes its last files.
    while helper_holds_lock(home) && started.elapsed() < START_WAIT {
        tokio::time::sleep(RETRY).await;
    }
}

fn helper_holds_lock(home: &Home) -> bool {
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(home.engine_lock())
    else {
        return false;
    };
    let held = file.try_lock().is_err();
    held
}

/// The helper's page, as `session` reaches a tab: every tab command and event crosses the
/// socket, so `session`, the sync engine and the realtime worker run unchanged.
pub struct RemoteTransport {
    client: Arc<Client>,
    cdp: bool,
    cookies: bool,
}

impl RemoteTransport {
    pub fn new(client: Arc<Client>, started: &Value) -> RemoteTransport {
        RemoteTransport {
            client,
            cdp: started["cdp"].as_bool().unwrap_or(false),
            cookies: started["cookies"].as_bool().unwrap_or(false),
        }
    }

    /// A tab of the page the helper names `app`: an app's wire name, or `selftest` for the
    /// self test's own page.
    pub async fn open_named(&self, app: &str, with_events: bool) -> Result<Option<OpenedTab>> {
        let opened = self
            .ask(json!({"op": "open", "app": app, "events": with_events}))
            .await?;
        let Some(tab) = opened["tab"].as_u64() else {
            return Ok(None);
        };
        let channel = TabChannel::new(with_events);
        if let Some(sink) = &channel.event_sink {
            self.client
                .sinks
                .lock()
                .expect("sinks")
                .insert(tab, sink.clone());
        }
        tokio::spawn(serve(
            self.client.clone(),
            tab,
            channel.commands,
            channel.event_sink,
        ));
        Ok(Some((channel.control, channel.events)))
    }

    async fn ask(&self, request: Value) -> Result<Value> {
        self.client
            .request(request)
            .await
            .map_err(|error| wire::session_error(&error))
    }
}

impl Transport for RemoteTransport {
    fn check(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move { self.ask(json!({"op": "check"})).await.map(drop) })
    }

    fn open(&self, app: App, with_events: bool) -> BoxFuture<'_, Result<Option<OpenedTab>>> {
        Box::pin(self.open_named(wire::app_name(app), with_events))
    }

    fn wake(&self, app: App) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            self.ask(json!({"op": "wake", "app": wire::app_name(app)}))
                .await
                .map(drop)
        })
    }

    fn diagnose(&self) -> BoxFuture<'_, Result<Diagnosis>> {
        Box::pin(async move {
            let answer = self.ask(json!({"op": "diagnose"})).await?;
            Ok(Diagnosis {
                login_pending: answer["login_pending"].as_bool().unwrap_or(false),
                app_tab_open: answer["app_tab_open"].as_bool().unwrap_or(false),
            })
        })
    }

    fn supports_cdp(&self) -> bool {
        self.cdp
    }

    fn supports_cookie_storage(&self) -> bool {
        self.cookies
    }

    fn hold(&self, app: App, held: bool) {
        self.client
            .notify(json!({"op": "hold", "app": wire::app_name(app), "held": held}));
    }
}

/// One remote tab: commands go out as `call`, the tab closes when `session` drops it.
async fn serve(
    client: Arc<Client>,
    tab: u64,
    mut commands: mpsc::UnboundedReceiver<TabCommand>,
    sink: Option<mpsc::UnboundedSender<TabEvent>>,
) {
    let mut open = true;
    loop {
        tokio::select! {
            command = commands.recv(), if open => match command {
                Some(command) => {
                    let client = client.clone();
                    tokio::spawn(async move {
                        let request = json!({
                            "op": "call",
                            "tab": tab,
                            "method": command.method,
                            "params": command.params,
                        });
                        let outcome = client
                            .request(request)
                            .await
                            .map_err(|error| wire::session_error(&error));
                        command.respond(outcome);
                    });
                }
                None if sink.is_none() => break,
                None => open = false,
            },
            _ = closed(&sink) => break,
        }
    }
    client.sinks.lock().expect("sinks").remove(&tab);
    client.notify(json!({"op": "close", "tab": tab}));
}

async fn closed(sink: &Option<mpsc::UnboundedSender<TabEvent>>) {
    match sink {
        Some(sink) => sink.closed().await,
        None => std::future::pending().await,
    }
}

/// The self test's remote half: a tab of the helper's probe page opened over the socket, as a
/// command opens the Teams page, through `RemoteTransport` (calls, a binding's event, close).
#[cfg(target_os = "macos")]
pub async fn remote_selftest(client: &Arc<Client>) -> std::result::Result<Value, Failure> {
    let step = |name: &str, error: session::Error| {
        Failure::failed(format!("remote self test: {name}: {error}"))
    };
    client
        .request(json!({"op": "probe"}))
        .await
        .map_err(|error| wire::failure(&error))?;
    let transport = RemoteTransport::new(client.clone(), &json!({"cdp": false, "cookies": true}));
    let (control, events) = transport
        .open_named("selftest", true)
        .await
        .map_err(|e| step("open", e))?
        .ok_or_else(|| Failure::failed("remote self test: the probe page has no tab"))?;
    let mut events = events.ok_or_else(|| Failure::failed("remote self test: no events"))?;
    let product = control
        .evaluate("6 * 7")
        .await
        .map_err(|e| step("evaluate", e))?;
    if product != json!(42) {
        return Err(Failure::failed(format!(
            "remote self test: 6 * 7 gave {product}"
        )));
    }
    control
        .add_binding("teamsRemote")
        .await
        .map_err(|e| step("binding", e))?;
    control
        .evaluate("teamsRemote('over the socket')")
        .await
        .map_err(|e| step("binding call", e))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let event = tokio::time::timeout(left, events.recv())
            .await
            .map_err(|_| Failure::failed("remote self test: no binding event came back"))?
            .ok_or_else(|| Failure::failed("remote self test: the event channel closed"))?;
        if event.binding_payload("teamsRemote") == Some("over the socket") {
            break;
        }
    }
    drop(control);
    drop(events);
    let ended = client
        .request(json!({"op": "probe_end"}))
        .await
        .map_err(|error| wire::failure(&error))?;
    Ok(json!({"evaluate": true, "binding_event": true, "store": ended["store"]}))
}
