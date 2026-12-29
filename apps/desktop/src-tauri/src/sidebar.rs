// SPDX-License-Identifier: MIT
//! The main window's sidebar: which pages it lists, in which groups and
//! order, and their titles and the line under each. The UI draws it and keeps nothing of
//! its own but the page ids, which are also what the tray's `navigate` event
//! carries.

use serde::Serialize;

use crate::sidebar_words as words;

/// One page in the sidebar.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SidebarPage {
    /// The page's id, as the UI and the tray's `navigate` event name it.
    pub id: &'static str,
    /// The page's title, in the sidebar and above the page.
    pub label: &'static str,
    /// The line under the page's title.
    pub lede: &'static str,
}

/// A group of pages under a small heading.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SidebarGroup {
    pub heading: &'static str,
    pub pages: Vec<SidebarPage>,
}

/// The sidebar, top to bottom. Ask joins "Your words" when that page
/// is built; Ogham joins "Setup" when its adapter is compiled in.
#[tauri::command]
pub fn sidebar() -> Vec<SidebarGroup> {
    let page = |id, label, lede| SidebarPage { id, label, lede };
    vec![
        SidebarGroup {
            heading: words::YOUR_WORDS,
            pages: vec![
                page("meetings", words::MEETINGS, words::MEETINGS_LEDE),
                page("history", words::HISTORY, words::HISTORY_LEDE),
                page("files", words::FILES, words::FILES_LEDE),
                page("dictionary", words::DICTIONARY, words::DICTIONARY_LEDE),
            ],
        },
        SidebarGroup {
            heading: words::SETUP,
            pages: vec![
                page("dictation", words::DICTATION, words::DICTATION_LEDE),
                page("models", words::MODELS, words::MODELS_LEDE),
                page("general", words::GENERAL, words::GENERAL_LEDE),
                page("about", words::ABOUT, words::ABOUT_LEDE),
            ],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_is_listed_once() {
        let ids: Vec<&str> = sidebar()
            .iter()
            .flat_map(|g| g.pages.iter().map(|p| p.id))
            .collect();
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), ids.len());
        assert!(sidebar()
            .iter()
            .flat_map(|g| &g.pages)
            .all(|p| !p.label.is_empty() && !p.lede.is_empty()));
        assert_eq!(
            ids,
            [
                "meetings",
                "history",
                "files",
                "dictionary",
                "dictation",
                "models",
                "general",
                "about"
            ]
        );
    }
}
