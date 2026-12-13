// SPDX-License-Identifier: MIT
//! Wording for a cloud transcription that brought back no text, one sentence
//! per [`CloudReason`] (the app's wording rule: one whole sentence per entry,
//! a placeholder named in braces and filled in here).
//!
//! Each reason's sentence follows a lead sentence that already names the
//! provider and says nothing was pasted (`dictation.rs`'s `cloud_failure`,
//! `repeated_cloud_failure_notice` and `send_again_notice`), so these say
//! "it" for the provider and do not repeat that nothing was pasted.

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
    fn being_offline_does_not_blame_the_key() {
        // The case that started this: offline, and the notice said to check
        // the key.
        assert!(!reason(CloudReason::Offline).contains("key"));
        assert!(reason(CloudReason::Offline).contains("internet connection"));
    }
}
