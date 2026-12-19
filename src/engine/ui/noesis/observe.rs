//! Copy the visible, top-level FrameworkElements already visited under the
//! Noesis lock. This collection does not identify a player or input owner.
#![forbid(unsafe_code)]
use gatekit_sdk::ui::{self, observe::Control};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Keep only one observation. No UI reference survives the callback.
#[derive(Default)]
pub(super) struct History {
    sample: u64,
    serial: u32,
    ids: BTreeMap<[u8; 32], u32>,
}

pub(super) struct Request {
    snapshot: Snapshot,
}

impl Request {
    pub fn begin(previous: &mut History) -> Option<Self> {
        let sample = crate::host::requested(previous.sample)?;
        Some(Self {
            snapshot: Snapshot::new(sample, std::mem::take(previous)),
        })
    }

    pub fn root(&mut self, root: super::Element) {
        self.snapshot.root(root);
    }

    pub fn page(&mut self, page: super::Element, key: &str) {
        self.snapshot.page(page, key);
    }

    pub fn finish(self) -> History {
        // Never retry a submitted request. A new observation needs its own
        // developer-issued ID, including when the UI disappears.
        let missing = [Control::missing(self.snapshot.current.sample)];
        let accepted = crate::host::publish(self.snapshot.complete().unwrap_or(&missing));
        self.snapshot.finish(accepted)
    }
}

struct Snapshot {
    previous: History,
    current: History,
    rows: Vec<Control>,
    incomplete: bool,
}

impl Snapshot {
    fn new(sample: u64, previous: History) -> Self {
        Self {
            current: History {
                sample,
                serial: previous.serial,
                ..Default::default()
            },
            previous,
            rows: Vec::new(),
            incomplete: false,
        }
    }

    fn root(&mut self, root: super::Element) {
        self.add(root, 0, "Root", "ContentRoot", None);
    }

    fn page(&mut self, page: super::Element, name: &str) {
        let Some(root) = self.rows.first() else {
            self.incomplete = true;
            return;
        };
        self.add(page, root.id, "FrameworkElement", name, Some(true));
    }

    fn add(
        &mut self,
        element: super::Element,
        parent: u32,
        role: &str,
        name: &str,
        visible: Option<bool>,
    ) {
        if self.rows.len() == ui::LIMIT || self.incomplete {
            self.incomplete = true;
            return;
        }
        // Page names can repeat and insertion changes sibling indices.
        // Compare local fingerprints, scoped to the observed parent.
        // Only monotonic opaque serials leave this provider.
        let key: [u8; 32] = Sha256::new()
            .chain_update(element.to_le_bytes())
            .chain_update(parent.to_le_bytes())
            .chain_update(name.as_bytes())
            .finalize()
            .into();
        let id = if let Some(&id) = self.previous.ids.get(&key) {
            id
        } else if let Some(next) = self.current.serial.checked_add(1) {
            self.current.serial = next;
            next
        } else {
            self.incomplete = true;
            return;
        };
        if let Some(control) = Control::new(self.current.sample, id, parent, role, name, visible)
            && self.current.ids.insert(key, id).is_none()
        {
            self.rows.push(control);
        } else {
            self.incomplete = true;
        }
    }

    fn complete(&self) -> Option<&[Control]> {
        (!self.incomplete && !self.rows.is_empty()).then_some(self.rows.as_slice())
    }

    fn finish(mut self, accepted: bool) -> History {
        if !accepted || self.incomplete {
            self.current.ids.clear();
        }
        self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_page_names_are_distinct_and_never_imply_player_ownership() {
        let mut snapshot = Snapshot::new(11, History::default());
        assert!(snapshot.complete().is_none());
        snapshot.root(11);
        snapshot.page(12, "PartyLine_c");
        snapshot.page(13, "PartyLine_c");
        let rows = snapshot.complete().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].key, rows[2].key);
        assert_ne!(rows[1].id, rows[2].id);
        assert_eq!(rows[2].parent, rows[0].id);
        snapshot.page(11, &"x".repeat(97));
        assert!(snapshot.complete().is_none());
    }

    #[test]
    fn inserting_the_character_panel_keeps_both_fades_and_their_siblings() {
        fn sample(sample: u64, prior: History, inventory: bool) -> Snapshot {
            let mut view = Snapshot::new(sample, prior);
            view.root(300);
            view.page(301, "AlwaysOnTopOverlay");
            if inventory {
                view.page(302, "CharacterPanel");
            }
            view.page(303, "Overlay");
            view.page(304, "WorldContextMenu");
            view.page(305, "NotificationWidget");
            view.page(306, "DragAndDropPreview");
            view.page(307, "ScreenFade");
            view.page(308, "ScreenFade");
            view.page(309, "CrossplayOverlay");
            view
        }
        fn ids(view: &Snapshot) -> Vec<u32> {
            view.complete().unwrap().iter().map(|r| r.id).collect()
        }
        let hud = sample(1, History::default(), false);
        let original = ids(&hud);
        let opened = sample(3, hud.finish(true), true);
        let mut updated = ids(&opened);
        let panel = updated.remove(2);
        assert_eq!(updated, original);
        assert!(!original.contains(&panel));
        let closed = sample(5, opened.finish(true), false);
        assert_eq!(ids(&closed), original);
        // Reordering two equal names alone must not swap their identities.
        let mut reversed = Snapshot::new(7, closed.finish(true));
        reversed.root(300);
        reversed.page(308, "ScreenFade");
        reversed.page(307, "ScreenFade");
        assert_eq!(ids(&reversed), [original[0], original[7], original[6]]);
        let reopened = sample(9, reversed.finish(true), true);
        assert_ne!(ids(&reopened)[2], panel);
    }

    #[test]
    fn root_replacement_and_observation_gaps_retire_all_previous_ids() {
        let mut previous = History::default();
        let mut high = 0;
        for (sample, root, accepted) in [(1, 100, true), (3, 200, false), (5, 200, true)] {
            let mut view = Snapshot::new(sample, previous);
            view.root(root);
            view.page(150, "ScreenFade");
            let rows = view.complete().unwrap();
            assert!(rows.iter().all(|row| row.id > high));
            high = rows[1].id;
            previous = view.finish(accepted);
        }
        let mut invalid = Snapshot::new(7, previous);
        invalid.root(200);
        invalid.page(150, "ScreenFade");
        invalid.page(150, "ScreenFade");
        assert!(invalid.complete().is_none());
        assert!(invalid.finish(true).ids.is_empty());
    }

    #[test]
    fn a_capacity_failure_never_publishes_a_partial_page_list() {
        let mut snapshot = Snapshot::new(1, History::default());
        snapshot.root(1);
        for i in 1..ui::LIMIT {
            snapshot.page(i + 1, "");
        }
        assert_eq!(snapshot.complete().unwrap().len(), ui::LIMIT);
        snapshot.page(1, "last");
        assert!(snapshot.complete().is_none());
    }
}
