//! The helper's line protocol: one JSON object per line each way, over a socket only this user
//! can open, and the first line must carry the token from the data folder.
//!
//! | from | line |
//! |---|---|
//! | command | `{"id", "op", ...}`: hello, start, login, check, diagnose, wake, hold, open, call, close, ping, stop, forget, selftest |
//! | helper | `{"id", "ok": value}` or `{"id", "err": error}` |
//! | helper | `{"tab", "event": {"method", "params"}}`: a page event for a tab the command opened |
//!
//! Errors keep their kind across the socket, so `session` above the remote transport reacts to
//! a sign-in page or a refused token exactly as it would in one process.

use serde_json::{Value, json};
use session::{App, Error};

use crate::out::Failure;

pub fn app_name(app: App) -> &'static str {
    match app {
        App::Teams => "teams",
        App::Personal => "personal",
    }
}

pub fn app_of(name: &str) -> Option<App> {
    match name {
        "teams" => Some(App::Teams),
        "personal" => Some(App::Personal),
        _ => None,
    }
}

pub fn session_error_json(error: &Error) -> Value {
    match error {
        Error::NoBrowser { endpoint, reason } => {
            json!({"kind": "no_browser", "endpoint": endpoint, "reason": reason})
        }
        Error::NoAppTab => json!({"kind": "no_app_tab"}),
        Error::LoginRequired(text) => json!({"kind": "login_required", "message": text}),
        Error::NoFreshToken { scope, detail } => {
            json!({"kind": "no_fresh_token", "scope": scope, "detail": detail})
        }
        Error::Api {
            status,
            url,
            message,
            body,
        } => json!({"kind": "api", "status": status, "url": url, "message": message, "body": body}),
        Error::Cdp(text) => json!({"kind": "cdp", "message": text}),
        Error::WriteInterrupted(text) => json!({"kind": "write_interrupted", "message": text}),
    }
}

pub fn failure_json(failure: &Failure) -> Value {
    json!({"kind": "failure", "code": failure.code, "message": failure.message})
}

fn text(error: &Value, key: &str) -> String {
    error[key].as_str().unwrap_or_default().to_owned()
}

/// The error a line names, as `session` knows it. A helper failure becomes the sign-in error
/// it stands for, so the session asks for a sign-in instead of retrying.
pub fn session_error(error: &Value) -> Error {
    match error["kind"].as_str().unwrap_or_default() {
        "no_app_tab" => Error::NoAppTab,
        "login_required" => Error::LoginRequired(text(error, "message")),
        "no_fresh_token" => Error::NoFreshToken {
            scope: text(error, "scope"),
            detail: text(error, "detail"),
        },
        "api" => Error::Api {
            status: error["status"].as_u64().unwrap_or_default() as u16,
            url: text(error, "url"),
            message: text(error, "message"),
            body: Box::new(error["body"].clone()),
        },
        "cdp" => Error::Cdp(text(error, "message")),
        "write_interrupted" => Error::WriteInterrupted(text(error, "message")),
        "failure" if error["code"] == crate::out::SIGNED_OUT => {
            Error::LoginRequired(text(error, "message"))
        }
        "failure" => Error::NoBrowser {
            endpoint: "the engine helper".into(),
            reason: text(error, "message"),
        },
        _ => Error::NoBrowser {
            endpoint: text(error, "endpoint"),
            reason: text(error, "reason"),
        },
    }
}

/// The error a line names, as the command line reports it.
pub fn failure(error: &Value) -> Failure {
    match error["kind"].as_str() {
        Some("failure") => Failure {
            code: error["code"].as_i64().unwrap_or(1) as i32,
            message: text(error, "message"),
        },
        _ => Failure::from_session(session_error(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_errors_cross_the_socket_unchanged() {
        let errors = [
            Error::NoBrowser {
                endpoint: "WebKit".into(),
                reason: "gone".into(),
            },
            Error::NoAppTab,
            Error::LoginRequired("sign in".into()),
            Error::NoFreshToken {
                scope: "ic3".into(),
                detail: "invalid_grant".into(),
            },
            Error::api(
                403,
                "https://graph.test/me",
                json!({"error": {"message": "no"}}),
            ),
            Error::Cdp("bad".into()),
            Error::WriteInterrupted("lost".into()),
        ];
        for error in errors {
            let back = session_error(&session_error_json(&error));
            assert_eq!(back.to_string(), error.to_string());
            assert_eq!(back.refresh_refused(), error.refresh_refused());
        }
    }

    #[test]
    fn a_signed_out_failure_is_a_sign_in_for_the_session() {
        let line = failure_json(&Failure::signed_out());
        assert!(matches!(session_error(&line), Error::LoginRequired(_)));
        assert_eq!(failure(&line).code, crate::out::SIGNED_OUT);
        let browser = failure_json(&Failure::browser("no engine".into()));
        assert_eq!(failure(&browser).code, 4);
        assert_eq!(failure(&browser).message, "no engine");
    }

    #[test]
    fn apps_have_wire_names() {
        for app in [App::Teams, App::Personal] {
            assert_eq!(app_of(app_name(app)), Some(app));
        }
        assert_eq!(app_of("outlook"), None);
    }
}
