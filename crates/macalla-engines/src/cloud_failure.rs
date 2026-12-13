// SPDX-License-Identifier: MIT
//! Sorting a failed cloud transcription request into a [`CloudReason`]: one
//! rule for every cloud adapter in this crate, so the same reply means the
//! same thing whichever provider sent it.
//!
//! Each status and code here is one a provider documents, as read on
//! 2026-12-12:
//!
//! - <https://docs.mistral.ai/resources/error-glossary>
//! - <https://platform.openai.com/docs/guides/error-codes>
//! - <https://openrouter.ai/docs/api-reference/errors>
//! - <https://docs.cohere.com/reference/errors>
//! - <https://elevenlabs.io/docs/developers/resources/errors>
//! - <https://ai.google.dev/gemini-api/docs/troubleshooting>
//!
//! Where they document a status they agree on it: 401 is the key, 402 is
//! credit, 429 is rate and 5xx is their side. The exceptions are below, each
//! with the provider that sends it.

use macalla_core::CloudReason;

/// OpenAI's codes for being out of money or over a limit, which it sends as
/// a 429 beside its true rate limits (its error-codes page). Matched on the
/// body's `error.code`, so OpenRouter passing one through is read the same.
const OUT_OF_CREDIT_CODES: &[&str] = &[
    "credit_balance_exhausted",
    "organization_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "api_key_spend_limit_exceeded",
    "organization_usage_limit_exceeded",
];

/// A reply that came back with a status other than success.
pub(crate) fn from_status(status: u16, body: &str) -> CloudReason {
    match status {
        401 => CloudReason::KeyRefused,
        402 => CloudReason::OutOfCredit,
        403 => CloudReason::AccountRefused,
        // OpenRouter's "your request timed out"; a gateway timeout.
        408 | 504 => CloudReason::TimedOut,
        429 if out_of_credit_code(body) => CloudReason::OutOfCredit,
        429 => CloudReason::RateLimited,
        500..=599 => CloudReason::ProviderDown,
        _ => CloudReason::Refused,
    }
}

/// A request that got no usable status back. ureq reports a status as an
/// error only on an agent that asked it to; every adapter here reads the
/// status itself, but the arm is kept so the rule holds either way.
pub(crate) fn from_transport(error: &ureq::Error) -> CloudReason {
    use ureq::{Error, Timeout};
    match error {
        Error::StatusCode(status) => from_status(*status, ""),
        // Before a connection: the name did not resolve, or nothing answered.
        Error::Timeout(Timeout::Resolve | Timeout::Connect) => CloudReason::Offline,
        // Connected, then out of time, or the reply stopped arriving.
        Error::Timeout(_) | Error::BodyStalled => CloudReason::TimedOut,
        // An answer came that could not be read.
        Error::Decompress(..) | Error::BodyExceedsLimit(_) | Error::LargeResponseHeader(..) => {
            CloudReason::BadReply
        }
        // Everything else is the connection itself: a name that does not
        // resolve (macOS reports that as Io, "failed to lookup address
        // information"), a refused or dropped connection, TLS, a proxy.
        _ => CloudReason::Offline,
    }
}

fn out_of_credit_code(body: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    let Some(error) = value.get("error") else {
        return false;
    };
    let field = |name: &str| error.get(name).and_then(|v| v.as_str());
    // The page names the billing codes, and says the broader `error.type`
    // can be `insufficient_quota` for any of them.
    field("code").is_some_and(|code| OUT_OF_CREDIT_CODES.contains(&code))
        || field("type") == Some("insufficient_quota")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shared_statuses_mean_the_same_for_every_provider() {
        assert_eq!(from_status(401, ""), CloudReason::KeyRefused);
        assert_eq!(from_status(402, ""), CloudReason::OutOfCredit);
        assert_eq!(from_status(403, ""), CloudReason::AccountRefused);
        assert_eq!(from_status(429, ""), CloudReason::RateLimited);
        assert_eq!(from_status(500, ""), CloudReason::ProviderDown);
        assert_eq!(from_status(503, ""), CloudReason::ProviderDown);
        assert_eq!(from_status(529, ""), CloudReason::ProviderDown);
        assert_eq!(from_status(408, ""), CloudReason::TimedOut);
        assert_eq!(from_status(504, ""), CloudReason::TimedOut);
    }

    #[test]
    fn mistrals_unknown_model_is_a_refused_request() {
        let body = r#"{"object":"error","message":"Invalid model: x","type":"invalid_model","param":null,"code":"1500","raw_status_code":400}"#;
        assert_eq!(from_status(400, body), CloudReason::Refused);
        assert_eq!(from_status(422, ""), CloudReason::Refused);
    }

    #[test]
    fn mistrals_out_of_credits_is_out_of_credit() {
        let body = r#"{"object":"error","message":"Out of credits. Top up your balance to restore access.","type":"billing_wallet_depleted","param":null,"code":"2308","raw_status_code":402}"#;
        assert_eq!(from_status(402, body), CloudReason::OutOfCredit);
    }

    #[test]
    fn openais_credit_and_spend_limit_429s_are_out_of_credit_not_rate_limits() {
        for code in OUT_OF_CREDIT_CODES {
            let body = serde_json::json!({ "error": { "message": "x", "code": code } }).to_string();
            assert_eq!(from_status(429, &body), CloudReason::OutOfCredit, "{code}");
        }
        let by_type =
            serde_json::json!({ "error": { "type": "insufficient_quota", "code": "other" } })
                .to_string();
        assert_eq!(from_status(429, &by_type), CloudReason::OutOfCredit);
        let slow_down =
            serde_json::json!({ "error": { "type": "rate_limit_error", "code": "slow_down" } })
                .to_string();
        assert_eq!(from_status(429, &slow_down), CloudReason::RateLimited);
    }

    #[test]
    fn a_name_that_does_not_resolve_or_a_refused_connection_is_offline() {
        let dns = ureq::Error::Io(std::io::Error::other(
            "failed to lookup address information: nodename nor servname provided, or not known",
        ));
        assert_eq!(from_transport(&dns), CloudReason::Offline);
        assert_eq!(
            from_transport(&ureq::Error::HostNotFound),
            CloudReason::Offline
        );
        assert_eq!(
            from_transport(&ureq::Error::ConnectionFailed),
            CloudReason::Offline
        );
        assert_eq!(
            from_transport(&ureq::Error::Timeout(ureq::Timeout::Connect)),
            CloudReason::Offline
        );
    }

    #[test]
    fn running_out_of_time_after_connecting_is_timed_out() {
        assert_eq!(
            from_transport(&ureq::Error::Timeout(ureq::Timeout::Global)),
            CloudReason::TimedOut
        );
        assert_eq!(
            from_transport(&ureq::Error::BodyStalled),
            CloudReason::TimedOut
        );
    }
}
