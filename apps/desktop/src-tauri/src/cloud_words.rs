// SPDX-License-Identifier: MIT
//! Wording for a cloud transcription that brought back no text, one sentence
//! per [`CloudReason`] (the app's wording rule: one whole sentence per entry,
//! a placeholder named in braces and filled in here), and the lead sentence
//! for an Enhancement request a provider refused, which those reasons follow.
//!
//! Each reason's sentence follows a lead sentence that already names the
//! provider and says what became of the words: for a transcription, that
//! nothing was pasted (`dictation.rs`'s `cloud_failure`,
//! `repeated_cloud_failure_notice` and `send_again_notice`); for
//! Enhancement on the overlay, that the words went in without it
//! ([`ENHANCEMENT_REFUSED`]); on the Models page, only that a request was
//! refused ([`ENHANCEMENT_REQUEST_REFUSED`]). So these say "it" for the
//! provider and repeat neither.

use macalla_core::CloudReason;

/// No connection was made: no network, or the provider's address did not
/// answer.
const OFFLINE: &str = "It could not be reached. Check your internet connection.";

/// Connected, but no answer came in time.
const TIMED_OUT: &str = "It took too long to answer. Try again in a moment.";

/// 401: the key was refused.
const KEY_REFUSED: &str =
    "It did not accept the key. Check the key under Providers on the Models page.";

/// 403: refused for something other than a wrong key, such as permissions,
/// a region, or a blocked or unverified project.
const ACCOUNT_REFUSED: &str =
    "It refused this account. Check the account on the provider's website.";

/// 402, or a provider's own out-of-credit or spending-limit code.
const OUT_OF_CREDIT: &str = "The account is out of credit or over its spending limit. Add \
     credit or raise the limit on the provider's website.";

/// 429 that is not about money.
const RATE_LIMITED: &str =
    "It is getting too many requests from this key. Wait a moment and try again.";

/// 5xx: the provider's own side failed.
const PROVIDER_DOWN: &str = "It had a problem on its side. Try again in a few minutes.";

/// Another 4xx, such as a model it does not know.
const REFUSED: &str = "It refused the request. Choose another model or engine on the Models page.";

/// An answer came, but it could not be read or held no text.
const BAD_REPLY: &str = "Its answer could not be read. Try again.";

/// The last sentence of the notice after several failures in a row
/// (`dictation.rs`'s `repeated_cloud_failure_notice`).
pub(crate) const USE_LOCAL_MEANWHILE: &str =
    "To keep dictating meanwhile, choose a local engine on the Models page.";

/// A cloud failure outside dictation (`say.rs`'s `core`), where no lead
/// sentence names the provider. `{provider}` is its name.
const COULD_NOT_TRANSCRIBE: &str = "{provider} could not transcribe that.";

/// The overlay's lead for a dictation's Enhancement request that the
/// provider refused for its key, its account or its credit, so the words
/// went in without it. `{provider}` is the provider's name. Followed by that
/// reason's own sentence ([`enhancement_refused`]). Kept short: the overlay
/// is 96 px tall.
const ENHANCEMENT_REFUSED: &str =
    "{provider} refused Enhancement, so your words were pasted without it.";

/// The Models page's Enhancement card lead for the same refusal, which says
/// nothing about the paste: the card hears of a refusal whether or not the
/// words went in. `{provider}` is the provider's name. Followed by that
/// reason's own sentence ([`enhancement_request_refused`]).
const ENHANCEMENT_REQUEST_REFUSED: &str = "{provider} refused an Enhancement request.";

/// Whether a refused Enhancement request gets a notice: a key, an account or
/// credit, which the person can fix. Passing trouble does not.
fn refusal_said(why: CloudReason) -> bool {
    matches!(
        why,
        CloudReason::KeyRefused | CloudReason::AccountRefused | CloudReason::OutOfCredit
    )
}

/// [`ENHANCEMENT_REFUSED`] for `provider`, then `why`'s sentence; `None` for
/// a reason this notice does not cover ([`refusal_said`]).
pub(crate) fn enhancement_refused(provider: &str, why: CloudReason) -> Option<String> {
    refusal_said(why).then(|| {
        format!(
            "{} {}",
            ENHANCEMENT_REFUSED.replace("{provider}", provider),
            reason(why)
        )
    })
}

/// [`ENHANCEMENT_REQUEST_REFUSED`] for `provider`, then `why`'s sentence;
/// `None` for a reason this notice does not cover ([`refusal_said`]).
pub(crate) fn enhancement_request_refused(provider: &str, why: CloudReason) -> Option<String> {
    refusal_said(why).then(|| {
        format!(
            "{} {}",
            ENHANCEMENT_REQUEST_REFUSED.replace("{provider}", provider),
            reason(why)
        )
    })
}

/// The sentence for `reason`.
pub(crate) fn reason(reason: CloudReason) -> &'static str {
    match reason {
        CloudReason::Offline => OFFLINE,
        CloudReason::TimedOut => TIMED_OUT,
        CloudReason::KeyRefused => KEY_REFUSED,
        CloudReason::AccountRefused => ACCOUNT_REFUSED,
        CloudReason::OutOfCredit => OUT_OF_CREDIT,
        CloudReason::RateLimited => RATE_LIMITED,
        CloudReason::ProviderDown => PROVIDER_DOWN,
        CloudReason::Refused => REFUSED,
        CloudReason::BadReply => BAD_REPLY,
    }
}

/// [`COULD_NOT_TRANSCRIBE`] for `provider`.
pub(crate) fn could_not_transcribe(provider: &str) -> String {
    COULD_NOT_TRANSCRIBE.replace("{provider}", provider)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reason_has_its_own_sentence() {
        let all = [
            CloudReason::Offline,
            CloudReason::TimedOut,
            CloudReason::KeyRefused,
            CloudReason::AccountRefused,
            CloudReason::OutOfCredit,
            CloudReason::RateLimited,
            CloudReason::ProviderDown,
            CloudReason::Refused,
            CloudReason::BadReply,
        ];
        let sentences: std::collections::HashSet<&str> = all.iter().map(|r| reason(*r)).collect();
        assert_eq!(sentences.len(), all.len());
    }

    #[test]
    fn a_refused_key_account_or_credit_names_the_provider_then_says_why() {
        assert_eq!(
            enhancement_refused("Mistral", CloudReason::KeyRefused).as_deref(),
            Some(
                "Mistral refused Enhancement, so your words were pasted without it. It did not \
                 accept the key. Check the key under Providers on the Models page."
            )
        );
        // The Models page claims neither "last" nor "pasted".
        assert_eq!(
            enhancement_request_refused("Mistral", CloudReason::KeyRefused).as_deref(),
            Some(
                "Mistral refused an Enhancement request. It did not accept the key. Check the \
                 key under Providers on the Models page."
            )
        );
        for why in [CloudReason::AccountRefused, CloudReason::OutOfCredit] {
            let said = enhancement_refused("Mistral", why).expect("said");
            assert!(said.starts_with("Mistral refused"), "{said}");
            assert!(said.ends_with(reason(why)), "{said}");
        }
    }

    #[test]
    fn a_passing_or_unsorted_enhancement_failure_gets_no_refusal_notice() {
        for why in [
            CloudReason::Offline,
            CloudReason::TimedOut,
            CloudReason::RateLimited,
            CloudReason::ProviderDown,
            CloudReason::Refused,
            CloudReason::BadReply,
        ] {
            assert_eq!(enhancement_refused("Mistral", why), None, "{why:?}");
            assert_eq!(enhancement_request_refused("Mistral", why), None, "{why:?}");
        }
    }

    #[test]
    fn being_offline_does_not_blame_the_key() {
        // The case that started this: offline, and the notice said to check
        // the key.
        assert!(!reason(CloudReason::Offline).contains("key"));
        assert!(reason(CloudReason::Offline).contains("internet connection"));
    }
}
