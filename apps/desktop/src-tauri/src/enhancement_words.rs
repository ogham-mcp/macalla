// SPDX-License-Identifier: MIT
//! What the Enhancement card says about a provider that cannot be used,
//! worded here and nowhere else (user-facing wording lives in one
//! place per app). `macalla-enhancers` reports Apple Intelligence's state as
//! a typed `Availability`; `commands.rs` picks an entry here by that state and
//! the platform, and never builds one.
//!
//! Each entry is a whole sentence. The platform is not a placeholder: each
//! platform has its own entry, because other languages may word them apart.

/// Apple Intelligence on a Windows build, which can never have it.
pub(crate) const APPLE_INTELLIGENCE_NOT_ON_WINDOWS: &str =
    "Apple Intelligence is not available on Windows.";

/// Apple Intelligence on a Linux build, which can never have it.
pub(crate) const APPLE_INTELLIGENCE_NOT_ON_LINUX: &str =
    "Apple Intelligence is not available on Linux.";

/// The line under a cleanup model that a provider serves for another
/// company, so the person sees whose model it is. `{maker}` is the company's
/// name as it writes it.
const SERVED_BY_MISTRAL: &str = "Made by {maker}, served by Mistral.";

/// [`SERVED_BY_MISTRAL`] for `maker`.
pub(crate) fn served_by_mistral(maker: &str) -> String {
    SERVED_BY_MISTRAL.replace("{maker}", maker)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_mistral_serves_for_another_company_names_both() {
        assert_eq!(
            served_by_mistral("DeepSeek"),
            "Made by DeepSeek, served by Mistral."
        );
    }
}
