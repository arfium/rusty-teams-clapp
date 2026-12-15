//! `teams auth`: the sign-in and the engine helper's life. Login asks the helper to show the
//! Microsoft sign-in (the system's web engine, or an installed browser with `--browser`) and
//! waits until Teams holds its token; the page then stays hidden in the helper.

use std::time::Duration;

use graph::Graph;
use serde_json::json;

use crate::cli::Auth;
use crate::connect;
use crate::engine::{self, Kind};
use crate::home::Home;
use crate::out::{Failure, Outcome};

const STATUS_WAIT: Duration = Duration::from_secs(90);

pub async fn run(command: Auth, home: &Home) -> Outcome {
    match command {
        Auth::Login { timeout, browser } => {
            login(home, Duration::from_secs(timeout), browser).await
        }
        Auth::Status => status(home).await,
        Auth::Logout => logout(home).await,
        Auth::Stop => stop(home).await,
    }
}

async fn account(home: &Home) -> Outcome {
    let (engine, session) = connect::session(home).await?;
    let me = tokio::time::timeout(STATUS_WAIT, Graph::new(session.clone()).me())
        .await
        .map_err(|_| Failure::failed("Teams did not answer within 90 seconds"))??;
    connect::persist_msal_key(&session).await;
    let store = connect::open_store(home)?;
    if let Some(mail) = me.mail.as_deref().or(me.user_principal_name.as_deref()) {
        store.set_meta("me_email", mail)?;
    }
    store.set_meta("me_user_id", &me.id)?;
    Ok(json!({
        "signed_in": true,
        "user": {
            "id": me.id,
            "name": me.display_name,
            "email": me.mail.or(me.user_principal_name),
            "job_title": me.job_title,
        },
        "engine": engine,
    }))
}

fn remember(home: &Home, kind: Kind) -> Result<(), Failure> {
    std::fs::write(home.engine_file(), kind.as_str())
        .map_err(|error| Failure::failed(format!("{}: {error}", home.engine_file().display())))
}

async fn login_in(home: &Home, kind: Kind, timeout: Duration) -> Result<(), Failure> {
    let client = engine::connect(home, true)
        .await?
        .ok_or_else(|| Failure::failed("the engine helper did not start"))?;
    client
        .request(json!({"op": "login", "engine": kind.as_str(), "timeout": timeout.as_secs()}))
        .await
        .map_err(|error| engine::wire_failure(&error))?;
    remember(home, kind)
}

async fn login(home: &Home, timeout: Duration, browser: bool) -> Outcome {
    session::ensure_crypto_provider();
    home.ensure().map_err(Failure::failed)?;
    let wanted = if browser { Kind::Browser } else { Kind::System };
    let same_engine = home.engine() == Some(wanted) || !browser && home.engine().is_some();
    if same_engine && let Ok(answer) = account(home).await {
        return Ok(answer);
    }
    match login_in(home, wanted, timeout).await {
        // The system engine cannot start here (WebView2 missing, say): an installed browser can.
        Err(failure) if failure.code == 4 && wanted == Kind::System => {
            eprintln!(
                "teams: the system web engine is not available ({}); trying an installed browser",
                failure.message
            );
            login_in(home, Kind::Browser, timeout)
                .await
                .map_err(|browser| {
                    Failure::browser(format!(
                        "no web engine to sign in with: {}; {}",
                        failure.message, browser.message
                    ))
                })?;
        }
        outcome => outcome?,
    }
    account(home).await
}

async fn status(home: &Home) -> Outcome {
    if !home.signed_in() {
        return Err(Failure::signed_out());
    }
    account(home).await
}

async fn stop(home: &Home) -> Outcome {
    let Some(client) = engine::connect(home, false).await? else {
        return Ok(json!({"stopped": false}));
    };
    let _ = client.request(json!({"op": "stop"})).await;
    drop(client);
    engine::client_wait_for_exit(home).await;
    Ok(json!({"stopped": true}))
}

async fn logout(home: &Home) -> Outcome {
    // The helper erases what its engine keeps outside these files (the WebKit data store),
    // then stops.
    let engine = home.engine();
    let webkit_store = std::fs::read_to_string(home.webkit_store()).unwrap_or_default();
    let mut forgot = false;
    if engine.is_some() || home.webkit_store().exists() {
        let kind = engine.unwrap_or(Kind::System);
        match engine::connect(home, true).await {
            Ok(Some(client)) => {
                let answer = client
                    .request(json!({"op": "forget", "engine": kind.as_str()}))
                    .await;
                drop(client);
                engine::client_wait_for_exit(home).await;
                engine::clear_webkit_stores(&[webkit_store.trim().to_owned()]).await;
                forgot = answer.is_ok();
                if let Err(error) = answer {
                    let failure = engine::wire_failure(&error);
                    // No engine on this machine: nothing runs, only files to erase.
                    if failure.code != 4 {
                        return Err(failure);
                    }
                }
            }
            Ok(None) => {}
            Err(failure) if failure.code == 4 => {}
            Err(failure) => return Err(failure),
        }
    } else if let Some(client) = engine::connect(home, false).await? {
        let _ = client.request(json!({"op": "stop"})).await;
        drop(client);
        engine::client_wait_for_exit(home).await;
    }
    connect::close_store();
    let mut erased = Vec::new();
    for path in [
        home.profile(),
        home.firefox_profile(),
        home.images(),
        home.webview2(),
    ] {
        if path.exists() {
            remove_dir(&path).await?;
            erased.push(path.display().to_string());
        }
    }
    let database = home.database();
    for path in [
        home.engine_file(),
        home.webkit_store(),
        home.mode_file(),
        database.clone(),
        database.with_extension("sqlite-wal"),
        database.with_extension("sqlite-shm"),
    ] {
        if path.exists() {
            std::fs::remove_file(&path)?;
            erased.push(path.display().to_string());
        }
    }
    Ok(json!({"signed_in": false, "engine_cleared": forgot, "erased": erased}))
}

/// Removes `path`, retrying for a few seconds: on Windows an engine process that just ended
/// may still hold a file in it.
async fn remove_dir(path: &std::path::Path) -> Result<(), Failure> {
    let mut tries = 0;
    loop {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if tries >= 20 => {
                return Err(Failure::failed(format!("{}: {error}", path.display())));
            }
            Err(_) => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    }
}
