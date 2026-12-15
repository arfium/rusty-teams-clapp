//! The engine helper: one background `teams` process per data folder that holds the signed-in
//! Teams web page, so each command reuses it instead of starting a page of its own.
//!
//! The page lives in the operating system's own web engine: WKWebView on macOS, WebView2 on
//! Windows. Nothing has to be installed for it. An installed browser is the fallback, chosen
//! with `teams auth login --browser` or taken when the system engine cannot start; Firefox
//! works there too, because the helper holds its one BiDi session.
//!
//! The helper starts detached (no inherited output, its own session), so a launcher that waits
//! for a command's output or ends its process group does not wait for or end the helper. It
//! stops after `IDLE` without a command, or on `teams auth stop`.

mod client;
mod helper;
mod host;
mod signin;
mod wire;

#[cfg(target_os = "macos")]
mod webkit;
#[cfg(windows)]
mod webview2;

use std::path::PathBuf;
use std::time::Duration;

#[cfg(target_os = "macos")]
pub use client::remote_selftest;
pub use client::{RemoteTransport, connect, wait_for_exit as client_wait_for_exit};
pub use helper::run as run_helper;
pub use wire::failure as wire_failure;

use crate::home::Home;

/// The hidden first argument that makes `teams` the helper.
pub const HELPER_ARG: &str = "__engine";
/// The hidden first argument of the offline engine check `scripts/verify.sh` runs.
pub const SELFTEST_ARG: &str = "__selftest";

/// How long the helper waits for the next command before it stops.
pub const IDLE: Duration = Duration::from_secs(20 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The operating system's web engine.
    System,
    /// An installed browser, through upstream's `browser` crate.
    Browser,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::System => "system",
            Kind::Browser => "browser",
        }
    }

    pub fn parse(text: &str) -> Option<Kind> {
        match text.trim() {
            "system" => Some(Kind::System),
            "browser" => Some(Kind::Browser),
            _ => None,
        }
    }
}

/// A stable 64-bit FNV-1a hash, for names derived from the data folder.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Where the helper listens: a socket in the data folder (or, when that path is too long for a
/// socket, in the temporary folder), a named pipe on Windows.
pub fn address(home: &Home) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(format!(
            r"\\.\pipe\com.arfium.teams-{:016x}",
            fnv(&home.root.to_string_lossy())
        ))
    }
    #[cfg(not(windows))]
    {
        let path = home.root.join("engine.sock");
        // sun_path holds 104 bytes on macOS, 108 on Linux.
        if path.as_os_str().len() < 100 {
            path
        } else {
            std::env::temp_dir().join(format!(
                "teams-{:016x}.sock",
                fnv(&home.root.to_string_lossy())
            ))
        }
    }
}

/// A random token, from the operating system's per-process hash keys.
pub fn random_hex(bytes: usize) -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    while out.len() < bytes * 2 {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_usize(out.len());
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out.truncate(bytes * 2);
    out
}

/// What the running binary is: a helper of another build is stopped and started again.
pub fn build_id() -> String {
    let stamp = std::env::current_exe()
        .and_then(std::fs::metadata)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_secs());
    format!("{}-{stamp}", env!("CARGO_PKG_VERSION"))
}

/// The folder WebKit keeps this program's identified stores in:
/// `~/Library/WebKit/<program>/`, under the account's home from the user database (WebKit does
/// not read `$HOME`).
fn webkit_folder() -> Option<PathBuf> {
    #[cfg(not(target_os = "macos"))]
    let home: Option<PathBuf> = None;
    #[cfg(target_os = "macos")]
    let home = unsafe {
        let entry = libc::getpwuid(libc::getuid());
        (!entry.is_null() && !(*entry).pw_dir.is_null()).then(|| {
            PathBuf::from(
                std::ffi::CStr::from_ptr((*entry).pw_dir)
                    .to_string_lossy()
                    .into_owned(),
            )
        })
    };
    let program = std::env::current_exe().ok()?.file_name()?.to_owned();
    Some(home?.join("Library/WebKit").join(program))
}

/// After the helper has ended: removes the folders of the stores in `stores`, then WebKit's
/// folders when nothing else is in them. WebKit's network process can write a removed store's
/// folder back while it shuts down after the helper (a store left behind once in verify), so
/// this runs for a while after the helper is gone. Only these identifiers are touched.
pub async fn clear_webkit_stores(stores: &[String]) {
    let Some(base) = webkit_folder() else {
        return;
    };
    let folder = base.join("WebsiteDataStore");
    for _ in 0..12 {
        for store in stores.iter().filter(|store| !store.is_empty()) {
            for name in [store.to_lowercase(), store.to_uppercase()] {
                let _ = std::fs::remove_dir_all(folder.join(name));
            }
        }
        let _ = std::fs::remove_dir(&folder);
        let _ = std::fs::remove_dir(&base);
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_round_trip() {
        for kind in [Kind::System, Kind::Browser] {
            assert_eq!(Kind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(Kind::parse("browser\n"), Some(Kind::Browser));
        assert_eq!(Kind::parse("chrome"), None);
    }

    #[test]
    fn the_address_is_stable_and_short() {
        let home = Home {
            root: PathBuf::from("/tmp/teams-home"),
        };
        assert_eq!(address(&home), address(&home));
        let deep = Home {
            root: PathBuf::from(format!("/tmp/{}", "d".repeat(120))),
        };
        assert!(address(&deep).as_os_str().len() < 100);
        assert_ne!(address(&deep), address(&home));
    }

    #[test]
    fn tokens_are_hex_of_the_asked_length() {
        let token = random_hex(16);
        assert_eq!(token.len(), 32);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(random_hex(16), token);
    }
}
