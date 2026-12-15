//! Where this clapp keeps what it owns: one folder, so uninstall and `auth logout` can take
//! the whole footprint. Clatch names it in `CLATCH_DATA_DIR`; run by hand, it is the platform's
//! local data folder. `TEAMS_CLAPP_HOME` overrides both (tests run with their own).

use std::path::PathBuf;

const APP_ID: &str = "com.arfium.teams";

pub struct Home {
    pub root: PathBuf,
}

impl Home {
    pub fn resolve() -> Result<Home, String> {
        let root = std::env::var_os("TEAMS_CLAPP_HOME")
            .or_else(|| std::env::var_os("CLATCH_DATA_DIR"))
            .map(PathBuf::from)
            .or_else(|| directories::BaseDirs::new().map(|dirs| dirs.data_local_dir().join(APP_ID)))
            .ok_or("no data folder: set TEAMS_CLAPP_HOME")?;
        Ok(Home { root })
    }

    /// The sign-in browser's own profile: the Microsoft session lives here and nowhere else.
    pub fn profile(&self) -> PathBuf {
        self.root.join("browser-profile")
    }

    /// A Firefox browser's own profile, apart from the Chromium one.
    pub fn firefox_profile(&self) -> PathBuf {
        self.root.join("firefox-profile")
    }

    /// Upstream's mode marker (headless or visible) for that profile.
    pub fn mode_file(&self) -> PathBuf {
        self.root.join("browser-profile.mode")
    }

    /// The local cache rusty-teams keeps: chats, channels, messages, full-text index.
    pub fn database(&self) -> PathBuf {
        self.root.join("cache.sqlite")
    }

    pub fn images(&self) -> PathBuf {
        self.root.join("images")
    }

    /// The engine the sign-in was made in (`system` or `browser`), written by `auth login`.
    pub fn engine_file(&self) -> PathBuf {
        self.root.join("engine")
    }

    /// The engine helper's own files: its single-instance lock, the token a command shows it,
    /// and what it says while it runs.
    pub fn engine_lock(&self) -> PathBuf {
        self.root.join("engine.lock")
    }

    pub fn engine_token(&self) -> PathBuf {
        self.root.join("engine.token")
    }

    pub fn engine_log(&self) -> PathBuf {
        self.root.join("engine.log")
    }

    /// macOS: the identifier of the WebKit data store that holds the Microsoft session.
    pub fn webkit_store(&self) -> PathBuf {
        self.root.join("webkit-store")
    }

    /// Windows: the WebView2 user data folder that holds the Microsoft session.
    pub fn webview2(&self) -> PathBuf {
        self.root.join("webview2")
    }

    /// The engine of the sign-in. A data folder from 0.1.0 has a browser profile and no
    /// engine file: it was signed in with a browser.
    pub fn engine(&self) -> Option<crate::engine::Kind> {
        match std::fs::read_to_string(self.engine_file()) {
            Ok(text) => crate::engine::Kind::parse(&text),
            Err(_) if self.profile().exists() => Some(crate::engine::Kind::Browser),
            Err(_) => None,
        }
    }

    pub fn signed_in(&self) -> bool {
        self.engine().is_some()
    }

    pub fn ensure(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.root)
            .map_err(|error| format!("cannot create {}: {error}", self.root.display()))
    }
}
