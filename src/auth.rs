//! `teams auth`: the sign-in browser's life. Login shows upstream's sign-in window and waits
//! until the Teams page holds its token (browser `teams_sign_in_ready`), then hides it again,
//! the way rusty-teams' own `hide_after_login` does.

use std::time::{Duration, Instant};

use graph::Graph;
use serde_json::json;

use crate::cli::Auth;
use crate::connect;
use crate::home::Home;
use crate::out::{Failure, Outcome};

const POLL: Duration = Duration::from_secs(2);
const STATUS_WAIT: Duration = Duration::from_secs(90);

pub async fn run(command: Auth, home: &Home) -> Outcome {
    match command {
        Auth::Login { timeout } => login(home, Duration::from_secs(timeout)).await,
        Auth::Status => status(home).await,
        Auth::Logout => logout(home).await,
        Auth::Stop => stop(home).await,
    }
}

async fn account(home: &Home) -> Outcome {
    let (browser, session) = connect::session(home).await?;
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
        "browser": browser.config().executable().ok().map(|path| path.display().to_string()),
        "port": browser.config().port,
    }))
}

async fn login(home: &Home, timeout: Duration) -> Outcome {
    session::ensure_crypto_provider();
    home.ensure().map_err(Failure::failed)?;
    if home.signed_in()
        && let Ok(answer) = account(home).await
    {
        return Ok(answer);
    }
    let browser = connect::sign_in_browser(home)?;
    browser
        .login_window()
        .await
        .map_err(|error| Failure::browser(format!("the sign-in window did not open: {error}")))?;
    eprintln!(
        "teams: a browser window shows the Teams sign-in; sign in there (waiting up to {} s)",
        timeout.as_secs()
    );
    let started = Instant::now();
    loop {
        tokio::time::sleep(POLL).await;
        if browser.teams_sign_in_ready().await {
            break;
        }
        if !browser.is_running().await {
            return Err(Failure::failed(
                "the sign-in window was closed before Teams was signed in",
            ));
        }
        if started.elapsed() > timeout {
            return Err(Failure {
                code: crate::out::SIGNED_OUT,
                message: format!(
                    "not signed in after {} s; the window stays open, finish there and run `teams auth status`",
                    timeout.as_secs()
                ),
            });
        }
    }
    browser
        .headless()
        .await
        .map_err(|error| Failure::browser(format!("signed in, but the browser did not go headless: {error}")))?;
    account(home).await
}

async fn status(home: &Home) -> Outcome {
    if !home.signed_in() {
        return Err(Failure::signed_out());
    }
    account(home).await
}

async fn stop_browser(home: &Home) -> Result<bool, Failure> {
    if !home.profile().exists() {
        return Ok(false);
    }
    let browser = connect::sign_in_browser(home)?;
    let running = browser.is_running().await;
    if running {
        browser
            .stop_or_kill()
            .await
            .map_err(|error| Failure::browser(format!("the browser did not stop: {error}")))?;
    }
    Ok(running)
}

async fn stop(home: &Home) -> Outcome {
    let stopped = stop_browser(home).await?;
    Ok(json!({"stopped": stopped}))
}

async fn logout(home: &Home) -> Outcome {
    let stopped = match stop_browser(home).await {
        Ok(stopped) => stopped,
        // No browser on this machine: there is nothing running to stop, only files to erase.
        Err(Failure { code: 4, .. }) => false,
        Err(failure) => return Err(failure),
    };
    connect::close_store();
    let mut erased = Vec::new();
    for path in [home.profile(), home.images()] {
        if path.exists() {
            std::fs::remove_dir_all(&path)?;
            erased.push(path.display().to_string());
        }
    }
    let database = home.database();
    for path in [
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
    Ok(json!({"signed_in": false, "browser_stopped": stopped, "erased": erased}))
}
