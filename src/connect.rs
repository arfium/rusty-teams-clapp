//! The way in: upstream's sign-in browser, its session and its sync engine, put together the
//! way rusty-teams' own backend does (app-state/src/backend.rs), minus the window.
//!
//! The browser is upstream's `browser` crate: a Chromium profile of this clapp's own, headless
//! unless Teams asks for a sign-in. It keeps running between calls, so the next call reuses the
//! signed-in page instead of starting a browser; `teams auth stop` ends it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use browser::{
    ArgumentSpec, Browser, BrowserError, Config, Engine as BrowserEngine, LaunchRequest, Launcher,
    LoginState, Owner, Platform, SystemLauncher, Timeouts,
};
use graph::Graph;
use session::{Session, SessionConfig};
use store::Store;
use teams_core::{ChatsvcFolderSource, SyncEngine};

use crate::home::Home;
use crate::out::Failure;

pub type Engine = SyncEngine<Graph>;

/// This clapp's own debugging ports, apart from rusty-teams' 9222 so the two never meet.
const PORTS: [u16; 4] = [40691, 40692, 40693, 40694];
const IMAGE_CACHE_BYTES: u64 = 200 * 1024 * 1024;

/// Upstream's launcher, except that on Windows it also starts Microsoft Edge: upstream signs in
/// there with WebView2, which is window code, so its browser search on Windows names Chrome only.
struct ClappLauncher {
    config: Config,
    system: SystemLauncher,
}

impl ClappLauncher {
    fn edge(&self) -> Option<PathBuf> {
        if self.config.platform != Platform::Windows {
            return None;
        }
        ["PROGRAMFILES(X86)", "PROGRAMFILES", "LOCALAPPDATA"]
            .iter()
            .filter_map(|name| std::env::var_os(name))
            .map(|root| PathBuf::from(root).join(r"Microsoft\Edge\Application\msedge.exe"))
            .find(|path| path.is_file())
    }
}

/// The Chromium major version from the version folders beside a Windows browser executable.
fn windows_major(executable: &Path) -> u32 {
    executable
        .parent()
        .and_then(|parent| std::fs::read_dir(parent).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let (major, rest) = name.split_once('.')?;
            rest.contains('.').then_some(())?;
            major.parse::<u32>().ok()
        })
        .max()
        .unwrap_or(140)
}

impl Launcher for ClappLauncher {
    fn spawn(&self, request: &LaunchRequest) -> Result<(), BrowserError> {
        if self.config.executable().is_ok() {
            return self.system.spawn(request);
        }
        let Some(edge) = self.edge() else {
            return self.system.spawn(request);
        };
        let agent = browser::user_agent(self.config.platform, windows_major(&edge));
        let arguments = browser::chrome_arguments(&ArgumentSpec {
            port: self.config.port,
            profile: &self.config.profile,
            headless: request.headless,
            user_agent: &agent,
            start_urls: &request.start_urls,
        });
        let mut command = std::process::Command::new(edge);
        command
            .args(arguments)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        }
        let mut child = command.spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    fn kill_listener(&self, port: u16) -> Result<(), BrowserError> {
        self.system.kill_listener(port)
    }

    fn terminate_listener(&self, port: u16) -> Result<(), BrowserError> {
        self.system.terminate_listener(port)
    }

    fn browser_pid(&self, port: u16) -> Option<String> {
        self.system.browser_pid(port)
    }

    fn stop_pid(
        &self,
        pid: &str,
        term_at: std::time::Instant,
        give_up: std::time::Instant,
    ) -> Result<(), BrowserError> {
        self.system.stop_pid(pid, term_at, give_up)
    }

    fn runs_own_profile(&self, port: u16) -> Option<Owner> {
        self.system.runs_own_profile(port)
    }

    fn alive(&self, pid: u32) -> bool {
        self.system.alive(pid)
    }
}

/// The sign-in browser of this clapp's profile. It is not started here.
pub fn sign_in_browser(home: &Home) -> Result<Browser, Failure> {
    let mut config = Config::detect().map_err(|error| Failure::browser(error.to_string()))?;
    if config.engine == BrowserEngine::Firefox {
        return Err(Failure::browser(
            "only a Firefox-based browser was found. Teams signs in through a Chromium browser \
             here: install Google Chrome, Microsoft Edge, Brave or Chromium"
                .to_owned(),
        ));
    }
    config.profile = home.profile().to_string_lossy().into_owned();
    config.mode_file = home.mode_file();
    let probe = ClappLauncher {
        system: SystemLauncher::new(config.clone()),
        config: config.clone(),
    };
    if config.executable().is_err() && probe.edge().is_none() {
        return Err(Failure::browser(
            "no Chromium browser found: install Google Chrome, Microsoft Edge, Brave or Chromium"
                .to_owned(),
        ));
    }
    let port = browser::own_port(&probe, &PORTS).ok_or_else(|| {
        Failure::browser(format!(
            "ports {}-{} are all held by other programs",
            PORTS[0],
            PORTS[PORTS.len() - 1]
        ))
    })?;
    let config = config.with_port(port);
    let launcher = Arc::new(ClappLauncher {
        system: SystemLauncher::new(config.clone()),
        config: config.clone(),
    });
    Ok(Browser::with_launcher(config, launcher, Timeouts::default()))
}

pub fn endpoint(browser: &Browser) -> String {
    format!("http://127.0.0.1:{}", browser.config().port)
}

/// One open cache per process: `teams mcp` answers tool calls side by side, and two opens of
/// one database race on its migrations ("database is locked"), as two app windows would.
static STORE: std::sync::Mutex<Option<(PathBuf, Arc<Store>)>> = std::sync::Mutex::new(None);

pub fn open_store(home: &Home) -> Result<Arc<Store>, Failure> {
    home.ensure().map_err(Failure::failed)?;
    let path = home.database();
    let mut slot = STORE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((open, store)) = slot.as_ref()
        && *open == path
        && path.exists()
    {
        return Ok(store.clone());
    }
    let store = Store::open(&path)
        .map(Arc::new)
        .map_err(|error| Failure::failed(format!("cache: {error}")))?;
    *slot = Some((path, store.clone()));
    Ok(store)
}

/// `auth logout` erases the database; the next call opens a new one.
pub fn close_store() {
    *STORE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// A signed-in session on the headless browser, or `Failure::signed_out`.
pub async fn session(home: &Home) -> Result<(Browser, Session), Failure> {
    session::ensure_crypto_provider();
    if !home.signed_in() {
        return Err(Failure::signed_out());
    }
    let browser = sign_in_browser(home)?;
    if browser.is_visible_managed() && browser.is_running().await {
        return Err(Failure::signed_out_pending());
    }
    browser
        .ensure_running()
        .await
        .map_err(|error| Failure::browser(error.to_string()))?;
    if let Ok(status) = browser.status().await
        && status.login_state == LoginState::Required
    {
        return Err(Failure::signed_out());
    }
    let transport = browser::session_transport(&browser, &endpoint(&browser));
    let session = Session::with_transport(transport, SessionConfig::for_app())
        .await
        .map_err(Failure::from_session)?;
    Ok((browser, session))
}

/// The sync engine over that session and the local cache, set up as rusty-teams sets up its own.
pub async fn engine(home: &Home) -> Result<Arc<Engine>, Failure> {
    let (_browser, session) = session(home).await?;
    let store = open_store(home)?;
    let build = || {
        SyncEngine::new(Graph::new(session.clone()), store.clone())
            .with_folder_source(Arc::new(ChatsvcFolderSource::new(&session)))
    };
    let engine = build()
        .with_image_dir(&home.images(), IMAGE_CACHE_BYTES)
        .unwrap_or_else(|_| build());
    Ok(Arc::new(engine))
}

/// Gives the MSAL cache key cookie an expiry, so a restarted browser can still read the token
/// cache (backend.rs `msal_key_loop`). Best effort.
pub async fn persist_msal_key(session: &Session) -> bool {
    if !session.can_persist_msal_key() {
        return false;
    }
    matches!(
        tokio::time::timeout(Duration::from_secs(10), session.persist_msal_key()).await,
        Ok(Ok(true))
    )
}
