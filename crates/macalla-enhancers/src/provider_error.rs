// SPDX-License-Identifier: MIT
//! What every Tier 1 provider whose agent reads a refused request's body
//! (`.http_status_as_error(false)`: [`crate::endpoint::Endpoint`],
//! [`crate::anthropic::Anthropic`]) does with that body: read it capped,
//! parse it leniently in the provider's own shape, sanitise it, and put only
//! the identifying parts -- never the provider's own free-text message --
//! anywhere a person or a log outliving the call can see it.
//!
//! One parse function per provider ([`parse_openai_detail`],
//! [`parse_anthropic_detail`]) turns that provider's error envelope into the
//! same [`ProviderDetail`] shape; everything else here (reading, sanitising,
//! the info-level [`status_message`] and the debug-only
//! [`debug_provider_message`]) is shared. A provider whose own agent never
//! reads a refused body -- [`crate::openrouter`], [`crate::gemini`],
//! [`crate::openai`], [`crate::mistral`] each build one only for their own
//! public/keyed model listing, not for a chat request that reaches
//! Enhancement -- has no parse function here, because nothing would call it.

use macalla_core::CloudReason;
use serde_json::Value;

/// Anthropic's own Messages API (`docs.claude.com/en/api/overview`, no saved
/// copy of the error page -- see [`parse_anthropic_detail`]) and every
/// OpenAI-compatible server [`crate::endpoint::Endpoint`] talks to answer a
/// 4xx/5xx with a small JSON body; this is generous room for a longer
/// message while still refusing to read an unbounded body from a server that
/// sends something else on failure. Checked on the *decoded* body, same
/// reasoning as [`crate::endpoint`]'s `LIST_BODY_LIMIT`.
pub(crate) const ERROR_BODY_LIMIT: u64 = 16 * 1024;

/// How much of a provider's own text goes into a log line or
/// [`macalla_core::Error::EnhanceRefused`]. `message` is free text a provider
/// writes; `param` and `code` are normally short tokens, but nothing in any
/// of these shapes stops a server sending something longer, so all three are
/// held to the same cap.
const PROVIDER_DETAIL_LIMIT: usize = 300;

/// The provider's own error detail, when present, already sanitised
/// ([`sanitized`]). Never the request body, the prompt or the dictated text
/// -- those are never in a reply to begin with, so there is nothing here to
/// leak.
///
/// Not every provider's envelope has all three: Anthropic's has no `param`
/// (see [`parse_anthropic_detail`]); a missing field is left `None` rather
/// than guessed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct ProviderDetail {
    pub message: Option<String>,
    pub param: Option<String>,
    pub code: Option<String>,
    /// OpenAI's `error.type`, such as `insufficient_quota`: a short token,
    /// read only to sort a refusal ([`reason_for_status`]), never logged.
    /// `None` in Anthropic's shape, whose `error.type` is already
    /// [`ProviderDetail::code`].
    pub kind: Option<String>,
}

/// [`ProviderDetail`] read off a non-2xx response with the capped reader
/// ([`ERROR_BODY_LIMIT`]) and `parse`, one of the per-provider functions
/// below. A read failure (oversize, not UTF-8) or a body that doesn't parse
/// just yields [`ProviderDetail::default`]: the status code is still
/// reported by the caller either way.
pub(crate) fn provider_detail(
    response: &mut ureq::http::Response<ureq::Body>,
    parse: fn(&str) -> ProviderDetail,
) -> ProviderDetail {
    let reader = response.body_mut().with_config().reader();
    match macalla_core::bounded_read::read_capped(reader, ERROR_BODY_LIMIT) {
        Ok(raw) => parse(&raw),
        Err(_) => ProviderDetail::default(),
    }
}

/// OpenAI's error envelope (`{"error": {"message", "type", "param",
/// "code"}}`), the shape every OpenAI-compatible server [`crate::endpoint`]
/// talks to answers a 4xx/5xx with -- leniently: not JSON, no `error`
/// object, or a field of the wrong shape all just leave that field `None`
/// rather than failing the whole read. Used by [`crate::endpoint::Endpoint`]
/// for every OpenAI-compatible server it talks to, Ollama, a person's own
/// endpoint, or a cloud provider behind that layer -- including OpenRouter
/// and Gemini's own OpenAI-compatible chat endpoint, whose completion
/// requests go through [`crate::endpoint::Endpoint`] rather than through
/// `crate::openrouter` or `crate::gemini`, which each hold only their
/// provider's own model-listing request (see the module doc).
pub(crate) fn parse_openai_detail(raw: &str) -> ProviderDetail {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return ProviderDetail::default();
    };
    // Mistral sends the same fields flat, beside `"object": "error"`, with
    // no `error` object (its chat completions refusals, 2026-12-11).
    let flat = value.get("object").and_then(Value::as_str) == Some("error");
    let error = value
        .get("error")
        .filter(|e| e.is_object())
        .or(flat.then_some(&value));
    let field = |name: &str| {
        error
            .and_then(|e| e.get(name))
            .and_then(Value::as_str)
            .map(sanitized)
    };
    ProviderDetail {
        message: field("message"),
        param: field("param"),
        code: field("code"),
        kind: field("type"),
    }
}

/// Anthropic's error envelope: `{"type": "error", "error": {"type",
/// "message"}}` -- no `param`, and no field literally named `code`, so
/// `error.type` (a short token, e.g. `invalid_request_error`) fills
/// [`ProviderDetail::code`] instead, matching what [`crate::anthropic`]'s own
/// test fixtures already send. This shape comes from the `bad_request`
/// helper in [`crate::anthropic`]'s tests, not from a fetched copy of
/// Anthropic's docs. Leniently: not JSON, no `error` object, or a field of
/// the wrong shape all just leave that field `None`.
pub(crate) fn parse_anthropic_detail(raw: &str) -> ProviderDetail {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return ProviderDetail::default();
    };
    let error = value.get("error");
    let field = |name: &str| {
        error
            .and_then(|e| e.get(name))
            .and_then(Value::as_str)
            .map(sanitized)
    };
    ProviderDetail {
        message: field("message"),
        param: None,
        code: field("type"),
        kind: None,
    }
}

/// `s`, folded onto one line (a provider's message could in theory carry a
/// newline) and capped at [`PROVIDER_DETAIL_LIMIT`] characters, for anywhere
/// a provider's own text goes into a log line or an error a person may see.
fn sanitized(s: &str) -> String {
    let one_line: String = s
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    if one_line.chars().count() > PROVIDER_DETAIL_LIMIT {
        one_line.chars().take(PROVIDER_DETAIL_LIMIT).collect()
    } else {
        one_line
    }
}

/// The provider's own error message, at debug level only. Some providers
/// quote the offending input in it, which here could be dictated text, so it
/// never goes into an info line or an [`macalla_core::Error::EnhanceRefused`]:
/// those can reach the app's error lines. `param` and `code` are identifiers
/// and are logged at info by the caller. `url` is taken already redacted --
/// this function does no redaction of its own, so every caller decides what
/// a person's address looks like once and reuses it for both this and
/// [`status_message`].
pub(crate) fn debug_provider_message(url: &str, model: &str, status: u16, detail: &ProviderDetail) {
    if let Some(message) = detail.message.as_deref() {
        tracing::debug!(
            status,
            url = %url,
            model = %model,
            // Named `provider_message`, not `message`: tracing uses the field
            // name "message" for this call's own string literal.
            provider_message = message,
            "the server's own error message"
        );
    }
}

/// The [`macalla_core::Error::EnhanceRefused`] message for a non-2xx reply: the
/// status and the model always, and `detail`'s `param`/`code` in parentheses
/// when the provider sent them. Never the provider's message (see
/// [`debug_provider_message`]). `url` is taken already redacted, same
/// reasoning as there. For example: "the request to <url> for model <model>
/// failed: http status 400 (param: temperature, code: unsupported_value)".
pub(crate) fn status_message(
    url: &str,
    model: &str,
    status: u16,
    detail: &ProviderDetail,
) -> String {
    let mut message =
        format!("the request to {url} for model {model} failed: http status {status}");
    let mut parens = Vec::new();
    if let Some(param) = &detail.param {
        parens.push(format!("param: {param}"));
    }
    if let Some(code) = &detail.code {
        parens.push(format!("code: {code}"));
    }
    if !parens.is_empty() {
        message.push_str(&format!(" ({})", parens.join(", ")));
    }
    message
}

/// OpenAI's codes for being out of money or over a limit, which it sends as
/// a 429 beside its true rate limits, as `cloud_failure::OUT_OF_CREDIT_CODES`
/// in `macalla-engines` reads them (OpenAI's error-codes page, read
/// 2026-12-12). Matched on `error.code`, so a server passing one through is
/// read the same.
const OUT_OF_CREDIT_CODES: &[&str] = &[
    "credit_balance_exhausted",
    "organization_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "api_key_spend_limit_exceeded",
    "organization_usage_limit_exceeded",
];

/// The [`CloudReason`] for a non-2xx reply to a chat request, by the same
/// rule `macalla-engines`' `cloud_failure::from_status` applies to a
/// transcription request: 401 the key, 402 credit, 403 the account, 429 the
/// rate unless `detail` names a billing code ([`OUT_OF_CREDIT_CODES`]) or
/// the type `insufficient_quota`, which are credit, 5xx the provider's side,
/// 408 and 504 out of time, any other status a refused request. Kept here,
/// not moved into the core: an HTTP status is an adapter's detail, and the
/// domain crate takes only the sorted reason, so the few lines repeated
/// across the two adapter crates are accepted.
pub(crate) fn reason_for_status(status: u16, detail: &ProviderDetail) -> CloudReason {
    match status {
        401 => CloudReason::KeyRefused,
        402 => CloudReason::OutOfCredit,
        403 => CloudReason::AccountRefused,
        408 | 504 => CloudReason::TimedOut,
        429 if out_of_credit(detail) => CloudReason::OutOfCredit,
        429 => CloudReason::RateLimited,
        500..=599 => CloudReason::ProviderDown,
        _ => CloudReason::Refused,
    }
}

/// Whether `detail` says the account is out of money or over a limit. The
/// error-codes page names the billing codes, and says the broader
/// `error.type` can be `insufficient_quota` for any of them.
fn out_of_credit(detail: &ProviderDetail) -> bool {
    detail
        .code
        .as_deref()
        .is_some_and(|code| OUT_OF_CREDIT_CODES.contains(&code))
        || detail.kind.as_deref() == Some("insufficient_quota")
}

/// The [`CloudReason`] for a chat request that got no status back, by the
/// same rule as `cloud_failure::from_transport` in `macalla-engines`.
pub(crate) fn reason_for_transport(error: &ureq::Error) -> CloudReason {
    use ureq::{Error, Timeout};
    match error {
        Error::StatusCode(status) => reason_for_status(*status, &ProviderDetail::default()),
        // Before a connection: the name did not resolve, or nothing answered.
        Error::Timeout(Timeout::Resolve | Timeout::Connect) => CloudReason::Offline,
        // Connected, then out of time, or the reply stopped arriving.
        Error::Timeout(_) | Error::BodyStalled => CloudReason::TimedOut,
        Error::Decompress(..) | Error::BodyExceedsLimit(_) | Error::LargeResponseHeader(..) => {
            CloudReason::BadReply
        }
        // The connection itself: a refused or dropped connection, a name
        // that does not resolve (reported as Io on macOS), TLS, a proxy.
        _ => CloudReason::Offline,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mistrals_flat_error_body_is_read_like_openais_nested_one() {
        // Mistral's chat completions refusal, 2026-12-11: no `error` object,
        // the fields at the top level beside `"object": "error"`.
        let raw = serde_json::json!({
            "object": "error",
            "message": "reasoning_effort is not enabled for this model",
            "type": "invalid_request_invalid_args",
            "param": null,
            "code": "3051",
            "raw_status_code": 400
        })
        .to_string();
        let detail = parse_openai_detail(&raw);
        assert_eq!(
            detail.message.as_deref(),
            Some("reasoning_effort is not enabled for this model")
        );
        assert_eq!(detail.code.as_deref(), Some("3051"));
        assert_eq!(detail.param, None);
    }

    #[test]
    fn a_top_level_message_without_object_error_is_not_read() {
        let raw = serde_json::json!({"message": "hello", "code": "1"}).to_string();
        assert_eq!(parse_openai_detail(&raw), ProviderDetail::default());
    }

    #[test]
    fn openai_shaped_fields_are_read_and_sanitised() {
        let raw = serde_json::json!({
            "error": {
                "message": "line one\nline two",
                "type": "invalid_request_error",
                "param": "temperature",
                "code": "unsupported_value",
            }
        })
        .to_string();
        let detail = parse_openai_detail(&raw);
        assert_eq!(detail.message.as_deref(), Some("line one line two"));
        assert_eq!(detail.param.as_deref(), Some("temperature"));
        assert_eq!(detail.code.as_deref(), Some("unsupported_value"));
    }

    #[test]
    fn anthropic_shaped_fields_have_no_param_and_type_becomes_code() {
        let raw = serde_json::json!({
            "type": "error",
            "error": {
                "type": "invalid_request_error",
                "message": "`temperature` does not support 0 with this model.",
            }
        })
        .to_string();
        let detail = parse_anthropic_detail(&raw);
        assert_eq!(
            detail.message.as_deref(),
            Some("`temperature` does not support 0 with this model.")
        );
        assert_eq!(detail.param, None);
        assert_eq!(detail.code.as_deref(), Some("invalid_request_error"));
    }

    #[test]
    fn non_json_bodies_parse_to_the_default_for_either_shape() {
        assert_eq!(parse_openai_detail("not json"), ProviderDetail::default());
        assert_eq!(
            parse_anthropic_detail("not json"),
            ProviderDetail::default()
        );
    }

    #[test]
    fn a_long_message_is_capped_and_folded_to_one_line() {
        let long = format!("line one\nline two\n{}", "x".repeat(500));
        let raw = serde_json::json!({"error": {"message": long}}).to_string();
        let detail = parse_openai_detail(&raw);
        let message = detail.message.unwrap();
        assert!(!message.contains('\n'), "{message}");
        assert!(message.len() < 500, "{message}");
    }

    #[test]
    fn each_status_gives_the_reason_transcription_gives_it() {
        use macalla_core::CloudReason;
        for (status, reason) in [
            (401, CloudReason::KeyRefused),
            (402, CloudReason::OutOfCredit),
            (403, CloudReason::AccountRefused),
            (408, CloudReason::TimedOut),
            (504, CloudReason::TimedOut),
            (429, CloudReason::RateLimited),
            (500, CloudReason::ProviderDown),
            (529, CloudReason::ProviderDown),
            (400, CloudReason::Refused),
            (404, CloudReason::Refused),
            (422, CloudReason::Refused),
        ] {
            assert_eq!(
                reason_for_status(status, &ProviderDetail::default()),
                reason,
                "{status}"
            );
        }
    }

    #[test]
    fn openais_credit_and_spend_limit_429s_are_out_of_credit_not_rate_limits() {
        use macalla_core::CloudReason;
        for code in OUT_OF_CREDIT_CODES {
            let raw = serde_json::json!({"error": {"message": "x", "code": code}}).to_string();
            assert_eq!(
                reason_for_status(429, &parse_openai_detail(&raw)),
                CloudReason::OutOfCredit,
                "{code}"
            );
        }
        let by_type = serde_json::json!({"error": {"type": "insufficient_quota", "code": "other"}})
            .to_string();
        assert_eq!(
            reason_for_status(429, &parse_openai_detail(&by_type)),
            CloudReason::OutOfCredit
        );
        let slow_down =
            serde_json::json!({"error": {"type": "rate_limit_error", "code": "slow_down"}})
                .to_string();
        assert_eq!(
            reason_for_status(429, &parse_openai_detail(&slow_down)),
            CloudReason::RateLimited
        );
        // Only a 429 is read for these: a 400 naming one is still refused.
        assert_eq!(
            reason_for_status(400, &parse_openai_detail(&by_type)),
            CloudReason::Refused
        );
    }

    #[test]
    fn status_message_never_carries_the_providers_own_message() {
        let detail = ProviderDetail {
            message: Some("do not leak this".into()),
            param: Some("temperature".into()),
            code: Some("unsupported_value".into()),
            kind: None,
        };
        let message = status_message("https://api.example.com/v1", "model-x", 400, &detail);
        assert!(!message.contains("do not leak this"), "{message}");
        assert!(message.contains("400"));
        assert!(message.contains("model-x"));
        assert!(message.contains("temperature"));
        assert!(message.contains("unsupported_value"));
    }
}
