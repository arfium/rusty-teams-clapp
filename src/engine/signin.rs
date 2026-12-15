//! When a sign-in in the system engine is done: copied from upstream's
//! `crates/browser/src/sign_in_ready.rs` (MIT, rusty-teams authors), which keeps it crate-private
//! for its browser. Teams is signed in once the page holds a fresh access token for the chat
//! service (IC3); key names, expired entries or tokens of other services alone are not enough,
//! and other services count only after `IC3_GRACE` of checks without a long pause.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use serde_json::Value;

/// Page script. Returns `{opened, freshResources}`: the origins (never the tokens) of bearer
/// access tokens whose `expiresOn` is still ahead, in the clear or opened with the
/// `msal.cache.encryption` cookie.
pub static PAGE_EXPRESSION: LazyLock<String> =
    LazyLock::new(|| PAGE_TEMPLATE.replace("__UNSEAL__", session::UNSEAL_SCRIPT));

const PAGE_TEMPLATE: &str = r#"(async () => {
  const sealed = [];
  const plain = [];
  for (let index = 0; index < localStorage.length; index++) {
    const key = localStorage.key(index);
    let entry;
    try { entry = JSON.parse(localStorage.getItem(key)); } catch (error) { continue; }
    if (!entry || typeof entry !== 'object') continue;
    if (entry.id && entry.nonce && entry.data) sealed.push([key, entry]);
    else plain.push(entry);
  }
  const unsealEntries = __UNSEAL__;
  const openedEntries = (await unsealEntries(sealed, new Map())).map(([key, entry]) => entry);
  const now = Date.now();
  const fresh = (entry) => entry && entry.credentialType === 'AccessToken' && (!entry.tokenType || entry.tokenType === 'Bearer') && Number(entry.expiresOn) * 1000 > now && typeof entry.secret === 'string' && entry.secret.length > 0;
  const origin = (scope) => { try { return new URL(scope).origin; } catch (error) { return null; } };
  const freshResources = [...new Set(plain.concat(openedEntries).filter(fresh)
    .flatMap((entry) => String(entry.target || '').split(' ').map(origin).filter(Boolean)))];
  return {opened: openedEntries.length, freshResources};
})()"#;

const IC3_GRACE: Duration = Duration::from_secs(180);
const MAX_CHECK_GAP: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageTokens {
    Ic3,
    OnlyOther,
    None,
}

pub fn page_tokens(value: &Value) -> PageTokens {
    let resources = value
        .get("freshResources")
        .and_then(Value::as_array)
        .map(|resources| {
            resources
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if resources.contains(&session::IC3) {
        PageTokens::Ic3
    } else if resources.is_empty() {
        PageTokens::None
    } else {
        PageTokens::OnlyOther
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct OtherWait {
    since: Option<(Instant, Instant)>,
}

impl OtherWait {
    /// Ready on an IC3 token, or on other fresh tokens seen for `IC3_GRACE` without a pause
    /// longer than `MAX_CHECK_GAP` between two checks.
    pub fn ready(&mut self, tokens: PageTokens, now: Instant) -> bool {
        match tokens {
            PageTokens::Ic3 => {
                self.since = None;
                true
            }
            PageTokens::None => {
                self.since = None;
                false
            }
            PageTokens::OnlyOther => {
                let since = match self.since {
                    Some((since, last)) if now.saturating_duration_since(last) <= MAX_CHECK_GAP => {
                        since
                    }
                    _ => now,
                };
                self.since = Some((since, now));
                now.saturating_duration_since(since) >= IC3_GRACE
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_ic3_token_is_ready_at_once() {
        let report = json!({"opened": 1, "freshResources": [session::IC3]});
        assert_eq!(page_tokens(&report), PageTokens::Ic3);
        assert!(OtherWait::default().ready(PageTokens::Ic3, Instant::now()));
    }

    #[test]
    fn no_tokens_or_a_bad_report_is_none() {
        assert_eq!(
            page_tokens(&json!({"freshResources": []})),
            PageTokens::None
        );
        assert_eq!(page_tokens(&json!(null)), PageTokens::None);
    }

    #[test]
    fn other_tokens_count_after_the_grace_without_a_long_pause() {
        let start = Instant::now();
        let mut wait = OtherWait::default();
        let mut now = start;
        assert!(!wait.ready(PageTokens::OnlyOther, now));
        while now.duration_since(start) < IC3_GRACE {
            now += Duration::from_secs(10);
            if now.duration_since(start) < IC3_GRACE {
                assert!(!wait.ready(PageTokens::OnlyOther, now));
            }
        }
        assert!(wait.ready(PageTokens::OnlyOther, now));
        let mut paused = OtherWait::default();
        assert!(!paused.ready(PageTokens::OnlyOther, start));
        assert!(!paused.ready(PageTokens::OnlyOther, start + IC3_GRACE));
    }

    #[test]
    fn the_page_script_unseals_with_upstreams_code() {
        assert!(PAGE_EXPRESSION.contains("freshResources"));
        assert!(!PAGE_EXPRESSION.contains("__UNSEAL__"));
    }
}
