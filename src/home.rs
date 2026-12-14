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
            .or_else(|| {
                directories::BaseDirs::new().map(|dirs| dirs.data_local_dir().join(APP_ID))
            })
            .ok_or("no data folder: set TEAMS_CLAPP_HOME")?;
        Ok(Home { root })
    }

    /// The sign-in browser's own profile: the Microsoft session lives here and nowhere else.
    pub fn profile(&self) -> PathBuf {
        self.root.join("browser-profile")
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

    pub fn signed_in(&self) -> bool {
        self.profile().exists()
    }

    pub fn ensure(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.root)
            .map_err(|error| format!("cannot create {}: {error}", self.root.display()))
    }
}
