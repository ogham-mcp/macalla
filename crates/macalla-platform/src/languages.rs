// SPDX-License-Identifier: MIT
//! The languages the person has set for their system, in the order they
//! set them: Language & Region on macOS, the display language list on
//! Windows, `LANGUAGE`/`LANG` on Linux. Read through `sys-locale`, which
//! asks each OS directly.
//!
//! The list says what the person reads, not what they speak into Macalla:
//! someone may run macOS in English and dictate in Spanish. Use it to put
//! likely choices first, never to choose for them.

/// The system's preferred languages as BCP-47 tags (`en-GB`, `de-DE`), most
/// preferred first. Empty when the system does not say.
pub fn preferred_languages() -> Vec<String> {
    sys_locale::get_locales()
        .map(|tag| tag.replace('_', "-"))
        .filter(|tag| !tag.is_empty())
        .collect()
}

// The only test reads the Mac's own settings, so the module is macOS-only;
// elsewhere an empty module left `use super::*` unused and clippy failed.
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// A Mac always has at least one language in Language & Region, and the
    /// tags come back with hyphens.
    #[test]
    fn the_mac_lists_its_languages() {
        let languages = preferred_languages();
        eprintln!("preferred languages: {languages:?}");
        assert!(!languages.is_empty());
        assert!(languages.iter().all(|tag| !tag.contains('_')));
    }
}
