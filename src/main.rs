//! Teams as a clapp:cli — rusty-teams' engine (its `core`, `graph`, `chatsvc`, `session`,
//! `store` and `browser` crates, vendored unchanged in `rusty-teams/`) behind one command line,
//! with no window.

mod auth;
mod calendar;
mod cards;
mod chats;
mod cli;
mod connect;
mod engine;
mod files;
mod home;
mod manage;
mod mcp;
mod out;
mod read;
mod search;
mod send;
mod target;
mod view;

use std::process::ExitCode;

use clap::Parser;

use cli::{Cli, HELP, Verb};
use home::Home;
use out::{Failure, Outcome};

async fn run(verb: Verb, home: &Home) -> Outcome {
    match verb {
        Verb::Auth(command) => auth::run(command, home).await,
        Verb::Chats(command) => chats::chats(command, home).await,
        Verb::Channels(command) => chats::channels(command, home).await,
        Verb::Read(command) => read::run(command, home).await,
        Verb::Search(command) => search::search(command, home).await,
        Verb::People(command) => search::people(command, home).await,
        Verb::Files(command) => files::run(command, home).await,
        Verb::Send(command) => send::send(command, home).await,
        Verb::Edit(command) => send::edit(command, home).await,
        Verb::React(command) => send::react(command, home).await,
        Verb::Mark(command) => manage::mark(command, home).await,
        Verb::Manage(command) => manage::manage(command, home).await,
        Verb::Status(command) => manage::status(command, home).await,
        Verb::Calendar(command) => calendar::calendar(command, home).await,
        Verb::Cards(command) => cards::run(command, home).await,
        Verb::Translate(command) => calendar::translate(command, home).await,
        Verb::Copilot(command) => calendar::copilot(command, home).await,
        Verb::Watch(_) | Verb::Mcp => unreachable!("streamed verbs run in main"),
    }
}

fn fail(failure: Failure) -> ExitCode {
    eprintln!("teams: {}", failure.message);
    ExitCode::from(failure.code as u8)
}

/// `teams __selftest`: the offline check of the system engine, through a helper of its own that
/// stops after. `teams __selftest helper` only starts the helper and leaves it running, for the
/// gate that proves it starts detached.
fn selftest(home: &Home, helper_only: bool) -> Outcome {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| Failure::failed(error.to_string()))?;
    let outcome = runtime.block_on(async {
        let client = engine::connect(home, true)
            .await?
            .ok_or_else(|| Failure::failed("the engine helper did not start"))?;
        if helper_only {
            return client
                .request(serde_json::json!({"op": "ping"}))
                .await
                .map_err(|error| engine::wire_failure(&error));
        }
        let report = client
            .request(serde_json::json!({"op": "selftest"}))
            .await
            .map_err(|error| engine::wire_failure(&error));
        #[cfg(target_os = "macos")]
        let report = match report {
            Ok(mut report) => engine::remote_selftest(&client).await.map(|remote| {
                report["remote"] = remote;
                report
            }),
            failed => failed,
        };
        let _ = client.request(serde_json::json!({"op": "stop"})).await;
        drop(client);
        engine::client_wait_for_exit(home).await;
        if let Ok(report) = &report {
            let stores: Vec<String> = [&report["store"], &report["remote"]["store"]]
                .into_iter()
                .filter_map(|store| store.as_str().map(str::to_owned))
                .collect();
            engine::clear_webkit_stores(&stores).await;
        }
        report
    });
    runtime.shutdown_timeout(std::time::Duration::from_millis(200));
    outcome
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().collect();
    if let Some(hidden @ (engine::HELPER_ARG | engine::SELFTEST_ARG)) =
        arguments.get(1).map(String::as_str)
    {
        let home = match Home::resolve() {
            Ok(home) => home,
            Err(message) => return fail(Failure::failed(message)),
        };
        if hidden == engine::HELPER_ARG {
            return engine::run_helper(home);
        }
        let helper_only = arguments.get(2).map(String::as_str) == Some("helper");
        return match selftest(&home, helper_only) {
            Ok(report) => {
                out::print(&report);
                ExitCode::SUCCESS
            }
            Err(failure) => fail(failure),
        };
    }
    if matches!(
        arguments.get(1).map(String::as_str),
        None | Some("help" | "-h" | "--help")
    ) {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let cli = match Cli::try_parse_from(&arguments) {
        Ok(cli) => cli,
        Err(error) => {
            let code = if error.use_stderr() { 2 } else { 0 };
            let _ = error.print();
            return ExitCode::from(code);
        }
    };
    let home = match Home::resolve() {
        Ok(home) => home,
        Err(message) => return fail(Failure::failed(message)),
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => return fail(Failure::failed(error.to_string())),
    };
    let outcome = runtime.block_on(async {
        match cli.verb {
            Verb::Watch(command) => calendar::watch(command, &home).await.map(|()| None),
            Verb::Mcp => mcp::serve(&home).await.map(|()| None),
            verb => run(verb, &home).await.map(Some),
        }
    });
    // The engine leaves background work behind; the answer is out, so do not wait for it.
    runtime.shutdown_timeout(std::time::Duration::from_millis(200));
    match outcome {
        Ok(Some(answer)) => {
            out::print(&answer);
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(failure) => fail(failure),
    }
}
