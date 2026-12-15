//! What the agent reads: one JSON document on stdout for an answer, one sentence on stderr for
//! a failure, and an exit code that tells the two apart.
//!
//! | exit | meaning |
//! |---|---|
//! | 0 | done; stdout holds the JSON answer |
//! | 1 | Teams or the cache refused; stderr says why |
//! | 2 | the command line is wrong |
//! | 3 | not signed in: run `teams auth login` |
//! | 4 | no web engine to sign in with: neither the system's nor an installed browser |

use chrono::{DateTime, Utc};
use serde_json::Value;

pub const SIGNED_OUT: i32 = 3;

#[derive(Debug)]
pub struct Failure {
    pub code: i32,
    pub message: String,
}

impl Failure {
    pub fn failed(message: impl Into<String>) -> Failure {
        Failure {
            code: 1,
            message: message.into(),
        }
    }

    pub fn usage(message: impl Into<String>) -> Failure {
        Failure {
            code: 2,
            message: message.into(),
        }
    }

    pub fn signed_out() -> Failure {
        Failure {
            code: SIGNED_OUT,
            message: "not signed in to Teams: run `teams auth login`".to_owned(),
        }
    }

    pub fn signed_out_pending() -> Failure {
        Failure {
            code: SIGNED_OUT,
            message: "the Teams sign-in window is open and waiting: finish signing in there, \
                      or run `teams auth login` again"
                .to_owned(),
        }
    }

    pub fn browser(message: String) -> Failure {
        Failure { code: 4, message }
    }

    /// A session error from the engine itself: no engine to start is exit 4.
    pub fn from_engine(error: session::Error) -> Failure {
        match error {
            session::Error::NoBrowser { reason, .. } => Failure::browser(reason),
            other => Failure::from_session(other),
        }
    }

    pub fn from_session(error: session::Error) -> Failure {
        match &error {
            session::Error::LoginRequired(_) => Failure::signed_out(),
            session::Error::NoFreshToken { .. } if error.refresh_refused() => Failure::signed_out(),
            _ => Failure::failed(error.to_string()),
        }
    }
}

impl From<teams_core::Error> for Failure {
    fn from(error: teams_core::Error) -> Failure {
        match error {
            teams_core::Error::Graph(inner) => inner.into(),
            other => Failure::failed(other.to_string()),
        }
    }
}

impl From<store::Error> for Failure {
    fn from(error: store::Error) -> Failure {
        Failure::failed(format!("cache: {error}"))
    }
}

impl From<graph::Error> for Failure {
    fn from(error: graph::Error) -> Failure {
        match error {
            graph::Error::Session(inner) => Failure::from_session(inner),
            other => Failure::failed(other.to_string()),
        }
    }
}

impl From<chatsvc::Error> for Failure {
    fn from(error: chatsvc::Error) -> Failure {
        match error {
            chatsvc::Error::Session(inner) => Failure::from_session(inner),
            other => Failure::failed(other.to_string()),
        }
    }
}

impl From<session::Error> for Failure {
    fn from(error: session::Error) -> Failure {
        Failure::from_session(error)
    }
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Failure {
        Failure::failed(error.to_string())
    }
}

pub type Outcome = Result<Value, Failure>;

pub fn time(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn time_opt(time: Option<DateTime<Utc>>) -> Value {
    time.map(|time| Value::String(self::time(time)))
        .unwrap_or(Value::Null)
}

pub fn print(value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
    );
}
