// SPDX-License-Identifier: MIT
//! The items a follow-up message to a meeting's people is made from: the
//! decisions and action items a summary kept, and nothing else.
//!
//! No model is asked. Nothing is stored either: the items are read from the
//! kept summary each time, so a summary made again changes them. This module
//! is policy only. The words around the items belong to the app that shows
//! them.

use crate::meetings::SummaryPart;

/// One action in a follow-up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowUpAction {
    /// Who will do it, as the summary keeps it after any change by hand.
    pub owner: Option<String>,
    pub text: String,
}

/// What a follow-up says, in meeting order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FollowUp {
    pub decisions: Vec<String>,
    pub actions: Vec<FollowUpAction>,
}

impl FollowUp {
    /// Whether there is nothing to say: no decisions and no actions.
    pub fn is_empty(&self) -> bool {
        self.decisions.is_empty() && self.actions.is_empty()
    }
}

/// The follow-up for a meeting's kept `summary`: the decisions and action
/// items that passed the guard, part by part in meeting order. A line the
/// guard dropped is not in the parts, so it never appears. A decision whose
/// text is the same, once trimmed, as an earlier one's is left out, and so is
/// an action with the same owner and text: two owners of one task are two
/// commitments. The first keeps its place. Key points are not part of a follow-up.
pub fn follow_up(summary: &[SummaryPart]) -> FollowUp {
    let mut out = FollowUp::default();
    for lists in summary.iter().filter_map(|part| part.lists.as_ref()) {
        for point in &lists.decisions {
            let text = point.text.trim();
            if !text.is_empty() && !out.decisions.iter().any(|seen| seen == text) {
                out.decisions.push(text.to_string());
            }
        }
        for item in &lists.action_items {
            let text = item.text.trim();
            let owner = item
                .owner
                .as_deref()
                .map(str::trim)
                .filter(|owner| !owner.is_empty());
            let seen = out
                .actions
                .iter()
                .any(|a| a.text == text && a.owner.as_deref() == owner);
            if !text.is_empty() && !seen {
                out.actions.push(FollowUpAction {
                    owner: owner.map(str::to_string),
                    text: text.to_string(),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meeting_summary::{ActionItem, DropCause, DroppedItem, PartLists, Point, Section};

    fn point(text: &str) -> Point {
        Point {
            text: text.into(),
            quote: "q".into(),
            said: None,
        }
    }

    fn action(owner: Option<&str>, text: &str) -> ActionItem {
        ActionItem {
            text: text.into(),
            quote: "q".into(),
            owner: owner.map(str::to_string),
            said: None,
        }
    }

    fn part(decisions: &[&str], actions: Vec<ActionItem>) -> SummaryPart {
        SummaryPart {
            start_ms: 0,
            end_ms: 1,
            lists: Some(PartLists {
                key_points: vec![point("a key point")],
                decisions: decisions.iter().map(|d| point(d)).collect(),
                action_items: actions,
                ..PartLists::default()
            }),
        }
    }

    #[test]
    fn dropped_lines_and_key_points_are_not_in_it() {
        let mut p = part(&["Ship on Friday"], vec![]);
        p.lists.as_mut().unwrap().dropped.push(DroppedItem {
            section: Some(Section::Decisions),
            line: "Cancel the launch".into(),
            cause: DropCause::OutsideSections,
        });
        let f = follow_up(&[p]);
        assert_eq!(f.decisions, vec!["Ship on Friday"]);
        assert!(f.actions.is_empty());
    }

    #[test]
    fn an_owner_changed_by_hand_is_the_one_used() {
        // `set_action_owner` rewrites the stored owner, so the stored one is it.
        let f = follow_up(&[part(&[], vec![action(Some("Priya"), "Send the deck")])]);
        assert_eq!(
            f.actions,
            vec![FollowUpAction {
                owner: Some("Priya".into()),
                text: "Send the deck".into()
            }]
        );
    }

    #[test]
    fn an_action_with_no_owner_has_none() {
        let f = follow_up(&[part(&[], vec![action(None, "Book a room")])]);
        assert_eq!(f.actions[0].owner, None);
    }

    #[test]
    fn parts_are_in_meeting_order_and_a_repeat_is_left_out() {
        let f = follow_up(&[
            part(&["A", "B"], vec![action(None, "Do X")]),
            part(
                &[" B ", "C"],
                vec![action(Some("Sam"), "Do X"), action(None, "Do Y")],
            ),
        ]);
        assert_eq!(f.decisions, vec!["A", "B", "C"]);
        assert_eq!(
            f.actions
                .iter()
                .map(|a| a.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Do X", "Do X", "Do Y"],
            "the same text for another owner is another action"
        );
    }

    #[test]
    fn the_same_action_for_two_owners_is_two_actions_and_for_one_owner_is_one() {
        let f = follow_up(&[
            part(&[], vec![action(Some("Brian"), "Send the notes")]),
            part(
                &[],
                vec![
                    action(Some("Aoife"), "Send the notes"),
                    action(Some("Brian"), " Send the notes "),
                ],
            ),
        ]);
        assert_eq!(
            f.actions,
            vec![
                FollowUpAction {
                    owner: Some("Brian".into()),
                    text: "Send the notes".into()
                },
                FollowUpAction {
                    owner: Some("Aoife".into()),
                    text: "Send the notes".into()
                },
            ]
        );
    }

    #[test]
    fn items_from_the_notes_count_and_a_failed_part_between_two_keeps_the_order() {
        let said = Some(crate::meeting_summary::Said {
            turn: 0,
            start_ms: 0,
        });
        let mut first = part(&["Said aloud"], vec![action(None, "Act aloud")]);
        first.lists.as_mut().unwrap().decisions[0].said = said.clone();
        first.lists.as_mut().unwrap().action_items[0].said = said;
        let failed = SummaryPart {
            start_ms: 1,
            end_ms: 2,
            lists: None,
        };
        // `said: None` is an item that rests on the notes alone.
        let last = part(&["From notes"], vec![action(None, "Act from notes")]);
        let f = follow_up(&[first, failed, last]);
        assert_eq!(f.decisions, vec!["Said aloud", "From notes"]);
        assert_eq!(
            f.actions
                .iter()
                .map(|a| a.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Act aloud", "Act from notes"]
        );
    }

    #[test]
    fn a_part_that_failed_adds_nothing() {
        let failed = SummaryPart {
            start_ms: 0,
            end_ms: 1,
            lists: None,
        };
        assert!(follow_up(&[failed]).is_empty());
    }

    #[test]
    fn nothing_kept_is_empty_and_one_list_alone_is_not() {
        assert!(follow_up(&[]).is_empty());
        assert!(!follow_up(&[part(&["A"], vec![])]).is_empty());
        assert!(!follow_up(&[part(&[], vec![action(None, "X")])]).is_empty());
    }
}
