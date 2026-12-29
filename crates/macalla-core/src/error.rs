// SPDX-License-Identifier: MIT
//! Library errors. `thiserror` here, `anyhow` only at the app boundary.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("audio: {0}")]
    Audio(String),

    #[error("stt engine {engine}: {message}")]
    Stt {
        engine: &'static str,
        message: String,
    },

    /// A cloud transcription request that failed, with the reason sorted
    /// into a [`CloudReason`] the apps can word. `message` is the adapter's
    /// own log text (the provider's reply, ureq's transport error), never
    /// shown to a person. Display keeps the `Stt` shape, so a log line reads
    /// the same whichever variant carried it.
    #[error("stt engine {engine}: {message}")]
    Cloud {
        engine: &'static str,
        reason: CloudReason,
        message: String,
    },

    #[error("enhancer {backend}: {message}")]
    Enhance {
        backend: &'static str,
        message: String,
    },

    /// An Enhancement request that failed with a reason the adapter could
    /// sort into a [`CloudReason`]: a status the provider sent back, a
    /// timeout, or no connection. Mirrors [`Error::Cloud`] for the
    /// transcription side. `message` is the adapter's own log text, never
    /// shown to a person and never holding a key. Display keeps the
    /// `Enhance` shape, so a log line reads the same whichever variant
    /// carried it.
    #[error("enhancer {backend}: {message}")]
    EnhanceRefused {
        backend: &'static str,
        reason: CloudReason,
        message: String,
    },

    /// A shaped reply that stopped at the length limit the adapter gave it,
    /// before the model finished. What came back can be valid JSON, but it
    /// is only the start of the answer, so it is never used. Distinct from
    /// [`Error::EnhanceRefused`], which carries a failure the adapter sorted
    /// into a reason (a refused status, such as a request over the model's
    /// window, a timeout, no connection), and from [`Error::Enhance`], which
    /// carries every other failure (a reply that could not be read, one not
    /// shaped as asked) as log text. `limit` is in the model's own tokens.
    #[error(
        "enhancer {backend}: the reply reached its limit of {limit} tokens before it finished"
    )]
    ReplyCut { backend: &'static str, limit: u32 },

    #[error("engine {engine} does not support {what}")]
    Unsupported {
        engine: &'static str,
        what: &'static str,
    },

    #[error("block schema version {found} is not supported (expected {expected})")]
    SchemaVersion { found: u32, expected: u32 },

    #[error("history: {0}")]
    History(String),

    /// The meetings library's store: a database that would not open, read
    /// or write. Log text, not for a person.
    #[error("meetings: {0}")]
    Meetings(String),

    /// A model file: missing, damaged, or a download that failed or was
    /// cancelled. The message is fit to show a person.
    #[error("model: {0}")]
    Model(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Why a cloud provider gave no transcript ([`Error::Cloud`]), or no
/// Enhancement answer ([`Error::EnhanceRefused`]), as far as its reply (or
/// the lack of one) says. Sorted by the adapter from each provider's
/// documented statuses and error codes; the apps turn it into words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudReason {
    /// No connection was made: the name did not resolve, or the connection
    /// was refused or timed out before any reply.
    Offline,
    /// Connected, but the whole request ran out of time, or the provider
    /// said it timed out.
    TimedOut,
    /// The provider refused the key (401).
    KeyRefused,
    /// The provider refused this account or key for something other than
    /// the key being wrong: permissions, region, a blocked or unverified
    /// project (403).
    AccountRefused,
    /// Out of credit, or over a spending or usage limit (402, and the
    /// providers that send these as a 429 or 403 with their own code).
    OutOfCredit,
    /// Too many requests just now (429).
    RateLimited,
    /// The provider's side failed or is overloaded (5xx).
    ProviderDown,
    /// The provider refused the request itself, such as a model it does not
    /// know (another 4xx).
    Refused,
    /// An answer came, but it could not be read or held no text.
    BadReply,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_enhancement_logs_in_the_enhance_shape() {
        let message = "the request to https://api.example.com/v1/chat/completions \
                       for model m failed: http status 401";
        let refused = Error::EnhanceRefused {
            backend: "endpoint",
            reason: CloudReason::KeyRefused,
            message: message.into(),
        };
        let plain = Error::Enhance {
            backend: "endpoint",
            message: message.into(),
        };
        assert_eq!(refused.to_string(), plain.to_string());
    }
}
