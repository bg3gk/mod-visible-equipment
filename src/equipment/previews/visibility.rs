//! Compose a displayed role from owned observations. Native references and
//! attachment masks stay with the provider that sampled the role.
use crate::{
    engine::{Handle, SlotVisual, valid},
    runtime::{Live, Subject},
    visibility::{Choice, Claims, Decision, Slot, evaluate_scene},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Owner,
    Template,
    HideAll,
    Release,
}

impl Source {
    pub fn for_actor(actor: &Subject) -> Self {
        if super::force_hide(actor) {
            Self::HideAll
        } else if !evaluate_scene(&actor.scene).permits_weapons {
            Self::Release
        } else if actor.scene.template_only {
            Self::Template
        } else {
            Self::Owner
        }
    }
    pub fn resolve(self, owner: Handle, local: Option<Handle>) -> Handle {
        match self {
            Self::Owner if local.is_some_and(|item| valid(item) && item != owner) => 0,
            Self::Owner => owner,
            Self::Template => local.unwrap_or(0),
            Self::HideAll | Self::Release => 0,
        }
    }
    pub fn accepts(self, item: Handle, local: Option<Handle>) -> bool {
        self == Self::HideAll || valid(item) && local == Some(item)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Evidence {
    #[default]
    Empty,
    Known(bool),
    Unknown,
}

impl Evidence {
    // A partially unreadable set of parts cannot confirm a slot state.
    fn observe(&mut self, visible: Option<bool>) {
        *self = match (*self, visible) {
            (Self::Empty, Some(value)) => Self::Known(value),
            (Self::Known(old), Some(value)) => Self::Known(old || value),
            _ => Self::Unknown,
        }
    }
    fn value(self) -> Option<bool> {
        match self {
            Self::Known(value) => Some(value),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Writes(Evidence);
impl Writes {
    pub fn applied(&mut self, visible: bool) {
        self.0 = match self.0 {
            Evidence::Empty => Evidence::Known(visible),
            Evidence::Known(old) if old == visible => self.0,
            _ => Evidence::Unknown,
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Row {
    pub item: Handle,
    pub local: Option<Handle>,
    pub native: SlotVisual,
    pub private: Option<SlotVisual>,
    // Ordered child identity is already included in the native publication.
    // A change of mount on the very same child can still change eligibility.
    sheathed: u128,
    drawn: bool,
    baseline: bool,
    visible: Evidence,
}

impl Row {
    pub fn new(item: Handle, local: Option<Handle>) -> Self {
        Self {
            item,
            local,
            ..Self::default()
        }
    }

    pub fn piece(&mut self, index: usize, sheathed: bool, visible: Option<bool>, owned: bool) {
        self.baseline |= owned || visible == Some(true);
        if sheathed {
            self.sheathed |= 1u128 << index;
            self.visible.observe(visible);
        } else {
            self.drawn = true;
        }
    }

    /// An unreadable secondary piece can still be attached to the sheath.
    pub fn unresolved(&mut self) {
        self.visible.observe(None);
    }

    fn slot(self) -> Slot {
        if !valid(self.item) {
            return Slot::default();
        }
        Slot {
            item: self.item,
            visual: self.private.unwrap_or(self.native),
            drawn: self.drawn,
            baseline: self.baseline,
        }
    }

    fn same_target(self, other: Self) -> bool {
        self.item == other.item
            && self.local == other.local
            && self.native == other.native
            && self.private == other.private
            && self.sheathed == other.sheathed
            && self.drawn == other.drawn
    }

    fn outcome(self, writes: Writes, after: Self) -> Option<(u8, u8)> {
        let wire = |value: Option<bool>| value.map_or(0, |v| 1 + u8::from(v));
        if !self.same_target(after) {
            None
        } else if after.private.is_some() {
            Some((0, 2))
        } else {
            Some((wire(writes.0.value()), wire(after.visible.value())))
        }
    }
}

#[derive(Default)]
pub(crate) struct Plan {
    claims: Claims,
    last_masks: [Option<bool>; 4],
    pub items: [Handle; 4],
    pub choices: [Choice; 4],
    pub missing: [bool; 4],
}

impl Plan {
    pub fn release(&mut self) {
        self.last_masks = [None; 4];
        self.items = [0; 4];
        self.choices = [Choice::Release; 4];
        self.missing = [false; 4];
        self.claims.clear();
    }

    pub fn decide(
        &mut self,
        live: &Live,
        h: Handle,
        actor: &Subject,
        rows: &[Row; 4],
        current: impl FnOnce() -> Option<[Row; 4]>,
    ) -> Option<Decision> {
        let before = rows.map(|row| row.visible.value());
        let refresh = self.last_masks != before;
        self.last_masks = before;
        let decision = self
            .claims
            .resolve(live, h, actor, rows.map(Row::slot), refresh)?;
        self.items = rows.map(|row| row.item);
        self.choices = decision.choices;
        self.missing = [false; 4];
        if decision.refreshed {
            self.revalidate(rows, current());
        }
        Some(decision)
    }

    fn revalidate(&mut self, rows: &[Row; 4], current: Option<[Row; 4]>) {
        for (i, row) in rows.iter().enumerate() {
            if current.as_ref().is_none_or(|now| now[i] != *row) {
                self.items[i] = 0;
                self.choices[i] = Choice::Release;
            }
        }
    }

    pub fn confirm(
        &mut self,
        decision: Decision,
        rows: &[Row; 4],
        writes: [Writes; 4],
        readback: impl FnOnce() -> Option<[Row; 4]>,
    ) {
        if !decision.refreshed {
            return;
        }
        let mut stale = std::array::from_fn(|i| self.items[i] != rows[i].item);
        if decision.needs_confirmation() {
            let after = readback();
            decision.confirm(|i| {
                if !stale[i]
                    && let Some(now) = &after
                    && let Some(outcome) = rows[i].outcome(writes[i], now[i])
                {
                    self.last_masks[i] = now[i].visible.value();
                    outcome
                } else {
                    stale[i] = true;
                    (0, 0)
                }
            });
        }
        if stale.contains(&true) {
            self.claims.invalidate(stale);
        }
    }
}

impl Drop for Plan {
    fn drop(&mut self) {
        if self.claims.active() {
            self.claims.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn single(visible: Option<bool>) -> Row {
        let mut row = Row::new(7, Some(7));
        row.piece(0, true, visible, false);
        row
    }

    #[test]
    fn pending_secondary_piece_cannot_confirm_a_slot_outcome() {
        let mut after = single(Some(false));
        after.unresolved();
        assert_eq!(after.outcome(Writes::default(), after), Some((0, 0)));
        after.piece(1, true, Some(true), false);
        assert_eq!(after.outcome(Writes::default(), after), Some((0, 0)));
        assert!(after.slot().baseline);
    }
    #[test]
    fn external_changes_are_not_our_writes_and_writes_are_not_readbacks() {
        let shown = single(Some(true));
        let hidden = single(Some(false));
        let unknown = single(None);
        let mut writes = Writes::default();
        assert_eq!(shown.outcome(writes, hidden), Some((0, 1)));
        assert_eq!(hidden.outcome(writes, shown), Some((0, 2)));
        writes.applied(false);
        assert_eq!(shown.outcome(writes, hidden), Some((1, 1)));
        assert_eq!(shown.outcome(writes, shown), Some((1, 2)));
        assert_eq!(shown.outcome(writes, unknown), Some((1, 0)));
        writes.applied(true);
        assert_eq!(hidden.outcome(writes, shown), Some((0, 2)));
        writes = Writes::default();
        writes.applied(true);
        assert_eq!(hidden.outcome(writes, shown), Some((2, 2)));
        assert_eq!(hidden.outcome(writes, unknown), Some((2, 0)));
    }

    #[test]
    fn only_read_back_sheathed_parts_of_the_requested_slot_are_observed() {
        let mut row = Row::new(7, Some(7));
        assert_eq!(row.visible.value(), None);
        row.piece(0, false, Some(true), false);
        assert_eq!(row.visible.value(), None);
        row.piece(1, true, Some(false), true);
        assert_eq!(row.visible.value(), Some(false));
        assert!(row.slot().drawn && row.slot().baseline);
        row.piece(2, true, Some(true), false);
        assert_eq!(row.visible.value(), Some(true));
        row.piece(3, true, None, false);
        assert_eq!(row.visible.value(), None);
        row.piece(4, true, Some(true), false);
        assert_eq!(row.visible.value(), None);
        let mut owned = Row::new(7, Some(7));
        owned.piece(127, true, Some(false), true);
        assert!(owned.slot().baseline);
        assert_eq!(owned.visible.value(), Some(false));
    }

    #[test]
    fn a_replaced_item_reassigned_mount_or_private_copy_cannot_confirm_an_old_decision() {
        let absent = Row::new(7, None);
        let private = Row {
            private: Some(SlotVisual::default()),
            ..absent
        };
        let writes = Writes::default();
        assert_eq!(absent.outcome(writes, private), None);
        assert_eq!(private.outcome(writes, absent), None);
        assert_eq!(private.outcome(writes, private), Some((0, 2)));
        assert_eq!(absent.outcome(writes, Row::new(8, None)), None);
        assert_eq!(absent.outcome(writes, Row::new(7, Some(7))), None);

        let mut initial = single(Some(true));
        initial.piece(1, false, Some(true), false);
        let mut reassigned = Row::new(7, Some(7));
        reassigned.piece(0, false, Some(true), false);
        reassigned.piece(1, true, Some(true), false);
        assert_eq!(initial.outcome(writes, reassigned), None);
    }

    #[test]
    fn only_an_unbound_role_can_offer_its_own_item_in_place_of_the_owner() {
        assert_eq!(Source::Owner.resolve(7, Some(8)), 0);
        assert_eq!(Source::Owner.resolve(7, None), 7);
        assert_eq!(Source::Template.resolve(7, Some(8)), 8);
        assert_eq!(Source::Template.resolve(7, None), 0);
        assert!(!Source::Owner.accepts(7, Some(8)));
        assert!(!Source::Template.accepts(0, Some(0)));
        assert!(Source::HideAll.accepts(0, Some(8)));
    }

    #[test]
    fn a_replacement_between_sample_and_reply_invalidates_only_its_slot() {
        let rows = std::array::from_fn(|i| Row::new(i as u64 + 1, None));
        let mut changed = rows;
        changed[1].local = Some(42);
        let mut plan = Plan {
            items: rows.map(|r| r.item),
            choices: [Choice::Show; 4],
            missing: [false; 4],
            claims: Claims::default(),
            last_masks: [None; 4],
        };
        plan.revalidate(&rows, Some(changed));
        assert_eq!(plan.items, [1, 0, 3, 4]);
        assert_eq!(
            plan.choices,
            [Choice::Show, Choice::Release, Choice::Show, Choice::Show]
        );
        plan.revalidate(&rows, None);
        assert_eq!(plan.items, [0; 4]);
        assert_eq!(plan.choices, [Choice::Release; 4]);
    }

    #[test]
    fn an_unchanged_empty_role_needs_no_second_scan_or_acknowledgement() {
        let rows = [Row::default(); 4];
        let mut plan = Plan::default();
        for _ in 0..3 {
            let decision = plan
                .decide(&Live::default(), 7, &Subject::default(), &rows, || panic!())
                .unwrap();
            plan.confirm(decision, &rows, [Writes::default(); 4], || panic!());
        }
    }
}
