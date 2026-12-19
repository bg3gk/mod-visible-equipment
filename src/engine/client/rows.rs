//! The visibility table is mutable only during its owning ECS callback.
//! A saved row carries the original encoding and its exact actor and slot.
use super::{Allocator, Equipment, Handle, Row, Types, Visible, World, ecs::ComponentState, valid};
use crate::engine::fields::{Grant, Target};

const FIRST_SLOT: u8 = 3;
fn key(slot: usize) -> Option<u8> {
    (slot < 4).then(|| FIRST_SLOT + slot as u8)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VisibilityEntry {
    actor: Handle,
    key: u8,
    row: Row,
}

impl VisibilityEntry {
    fn proposed(actor: Handle, slot: usize, item: Handle, original: Option<Self>) -> Option<Self> {
        let key = key(slot)?;
        if !valid(item) {
            return None;
        }
        let entry = original.unwrap_or(Self {
            actor,
            key,
            row: Row {
                item,
                weapon: 1,
                drawn: 0,
            },
        });
        (entry.actor == actor && entry.key == key && entry.item() == item && !entry.drawn())
            .then_some(entry)
    }

    pub fn item(self) -> Handle {
        self.row.item
    }
    pub fn drawn(self) -> bool {
        self.row.drawn != 0
    }
}

/// A slot is either a hidden original or a visible supplement. A reverse
/// edit restores its baseline and releases the same physical reservation.
struct Change {
    entry: VisibilityEntry,
    hidden: bool,
    grant: Grant,
}

impl Change {
    fn matches(
        entry: VisibilityEntry,
        hidden: bool,
        item: Handle,
        current: Option<VisibilityEntry>,
    ) -> bool {
        if hidden {
            current.is_none() && entry.item() == item
        } else {
            current == Some(entry)
        }
    }
}

#[derive(Default)]
pub(crate) struct RowClaims {
    slots: [Option<Change>; 4],
    directory: Option<Directory>,
}

// The table can move with its ECS row. Compacting entries or growing their
// buffers also changes addresses. Keep only the bucket allocation observed
// after a successful edit, never a pointer to an element.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Directory {
    heads: usize,
    capacity: u32,
}

impl RowClaims {
    pub(crate) fn same_table(&self, rows: &VisibilityRows<'_>) -> bool {
        self.directory.is_none_or(|d| d == rows.directory())
    }

    pub(crate) fn reconcile(&mut self, rows: &VisibilityRows<'_>, items: [Handle; 4]) {
        if self.directory.is_none() {
            return;
        }
        if !self.same_table(rows) {
            *self = Self::default();
            return;
        }
        for (i, claim) in self.slots.iter_mut().enumerate() {
            if claim.as_ref().is_some_and(|c| {
                !Change::matches(c.entry, c.hidden, items[i], rows.get(i)) || !c.grant.current()
            }) {
                *claim = None;
            }
        }
        if self.slots.iter().all(Option::is_none) {
            self.directory = None;
        }
    }

    pub(crate) fn added(&self, i: usize) -> Option<VisibilityEntry> {
        self.slots
            .get(i)?
            .as_ref()
            .filter(|c| !c.hidden)
            .map(|c| c.entry)
    }
    pub(crate) fn hidden(&self, i: usize) -> Option<VisibilityEntry> {
        self.slots
            .get(i)?
            .as_ref()
            .filter(|c| c.hidden)
            .map(|c| c.entry)
    }

    pub(crate) fn hide(
        &mut self,
        rows: &mut VisibilityRows<'_>,
        i: usize,
        entry: VisibilityEntry,
    ) -> bool {
        self.edit(rows, i, entry, true)
    }

    pub(crate) fn show(&mut self, rows: &mut VisibilityRows<'_>, i: usize, item: Handle) -> bool {
        VisibilityEntry::proposed(rows.actor, i, item, self.hidden(i))
            .is_some_and(|entry| self.edit(rows, i, entry, false))
    }

    fn edit(
        &mut self,
        rows: &mut VisibilityRows<'_>,
        i: usize,
        entry: VisibilityEntry,
        hide: bool,
    ) -> bool {
        if !valid(entry.item())
            || entry.drawn()
            || entry.actor != rows.actor
            || Some(entry.key) != key(i)
        {
            return false;
        }
        if !self.same_table(rows) {
            return false;
        }
        let claim = &mut self.slots[i];
        let target = Target::Row {
            actor: rows.actor,
            key: entry.key,
        };
        let replacement = match claim {
            Some(c) if c.hidden != hide && c.entry == entry && c.grant.current() => None,
            Some(_) => return false,
            None => {
                let Some(grant) = target.acquire().filter(Grant::current) else {
                    return false;
                };
                Some(Change {
                    entry,
                    hidden: hide,
                    grant,
                })
            }
        };
        // Re-read after arbitration. A failed comparison or inaccessible
        // dirty-bit publication cannot authorize a change or release.
        let changed = rows.edit(i, entry, hide);
        if changed {
            *claim = replacement;
            self.directory = self
                .slots
                .iter()
                .any(Option::is_some)
                .then(|| rows.directory());
        }
        changed
    }
}

pub(crate) struct VisibilityRows<'phase> {
    actor: Handle,
    world: World<'phase>,
    ty: super::Id,
    snapshot: Snapshot,
    changed: bool,
}

impl Types {
    pub(crate) fn visit_rows(
        self,
        w: World,
        mut callback: impl FnMut(Handle, VisibilityRows<'_>),
    ) -> usize {
        w.each(self.rows, |actor, p| {
            if let Some(rows) = unsafe { VisibilityRows::for_callback(w, self.rows, actor, p) } {
                callback(actor, rows)
            }
        })
    }
    pub(crate) fn visit_missed(
        self,
        w: World,
        actor: Handle,
        callback: impl FnOnce(VisibilityRows<'_>),
    ) {
        let p = w.get(actor, self.rows);
        if let Some(rows) = unsafe { VisibilityRows::for_callback(w, self.rows, actor, p) } {
            callback(rows)
        }
    }
    pub(crate) fn publication(
        self,
        w: World,
        actor: Handle,
        slot: usize,
        item: Handle,
        displayed: bool,
    ) -> Publication {
        let Some(key) = key(slot) else {
            return Publication::Unknown;
        };
        let p = match w.component_state(actor, self.equipment) {
            Some(ComponentState::Present(p)) => p,
            Some(ComponentState::Absent) => return Publication::NoRequest,
            _ => return Publication::Unknown,
        };
        let Some(equipment) =
            unsafe { (p as *const Equipment).as_ref() }.filter(|e| e.slots.valid(256))
        else {
            return Publication::Unknown;
        };
        let Some(entry) = (unsafe { equipment.slots.find(key).as_ref() }) else {
            return Publication::NoRequest;
        };
        Publication::sample(
            item,
            entry.item,
            entry.loaded != 0,
            entry.request != 0,
            displayed,
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Publication {
    Published,
    Loading,
    NoRequest,
    Unknown,
}
impl Publication {
    fn sample(
        item: Handle,
        source: Handle,
        loaded: bool,
        requested: bool,
        displayed: bool,
    ) -> Self {
        if item != source {
            Self::NoRequest
        } else if loaded || displayed {
            Self::Published
        } else if requested {
            Self::Loading
        } else {
            Self::NoRequest
        }
    }
    pub(crate) fn defer(self) -> bool {
        matches!(self, Self::Loading | Self::Unknown)
    }
}

// The callback owns the four relevant rows. Keep no reference into native
// storage across the resolver, claims or acknowledgement. The digest includes
// every slot for invalidation, while edits compare the four full records.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Snapshot {
    directory: Directory,
    slots: [Option<Row>; 4],
    digest: u64,
}

impl Snapshot {
    // The ECS provider has resolved a live table for this synchronous read.
    unsafe fn read(table: &Visible) -> Option<Self> {
        if !table.valid(256) {
            return None;
        }
        let mut slots = [None; 4];
        let mut digest = u64::from(table.keys.count);
        for (index, &key) in unsafe { table.keys.view() }.iter().enumerate() {
            let row = unsafe { *table.values.data.add(index) };
            if let Some(slot) = slots.get_mut(key.wrapping_sub(FIRST_SLOT) as usize)
                && slot.replace(row).is_some()
            {
                return None;
            }
            let state = key as u64 | ((row.drawn as u64) << 8) | ((row.weapon as u64) << 16);
            digest = (digest ^ row.item).wrapping_mul(1099511628211) ^ state;
        }
        Some(Self {
            directory: Directory {
                heads: table.heads.data.addr(),
                capacity: table.heads.capacity,
            },
            slots,
            digest,
        })
    }
}

impl<'phase> VisibilityRows<'phase> {
    fn directory(&self) -> Directory {
        self.snapshot.directory
    }

    unsafe fn for_callback(
        world: World<'phase>,
        ty: super::Id,
        actor: Handle,
        p: usize,
    ) -> Option<Self> {
        if !valid(actor) {
            return None;
        }
        let snapshot = unsafe { Snapshot::read((p as *const Visible).as_ref()?)? };
        Some(Self {
            actor,
            world,
            ty,
            snapshot,
            changed: false,
        })
    }

    pub(crate) fn get(&self, slot: usize) -> Option<VisibilityEntry> {
        Some(VisibilityEntry {
            actor: self.actor,
            key: key(slot)?,
            row: self.snapshot.slots[slot]?,
        })
    }

    fn resolve(&self) -> Option<*mut Visible> {
        match self.world.component_state(self.actor, self.ty)? {
            ComponentState::Present(address) => Some(address as *mut Visible),
            ComponentState::Expired | ComponentState::Absent => None,
        }
    }

    // Re-read both the entity salt and the table after any external decision.
    // A successful comparison also confirms the copied values for a receipt.
    pub(crate) fn current(&self) -> bool {
        self.resolve().is_some_and(|p| unsafe {
            p.as_ref().and_then(|table| Snapshot::read(table)) == Some(self.snapshot)
        })
    }

    fn edit(&mut self, slot: usize, entry: VisibilityEntry, hide: bool) -> bool {
        let Some(p) = self.resolve() else {
            return false;
        };
        let (world, actor, ty) = (self.world, self.actor, self.ty);
        // Reserve the owning column's dirty bit before the edit. An ECS move
        // can preserve the same bucket directory but change the column.
        unsafe { self.edit_at(p, slot, entry, hide, || world.mark_changed(actor, ty)) }
    }

    // The verified phase and grant provide exclusive access to this map.
    // Reserving the notification touches only the ECS dirty bits.
    unsafe fn edit_at(
        &mut self,
        p: *mut Visible,
        slot: usize,
        entry: VisibilityEntry,
        hide: bool,
        reserve: impl FnOnce() -> bool,
    ) -> bool {
        let Some(table) = (unsafe { p.as_mut() }) else {
            return false;
        };
        if key(slot) != Some(entry.key)
            || entry.actor != self.actor
            || self.get(slot) != hide.then_some(entry)
            || unsafe { Snapshot::read(table) } != Some(self.snapshot)
            || !reserve()
        {
            return false;
        }
        let changed = unsafe {
            if hide {
                table.erase(entry.key)
            } else {
                table.insert(entry.key, entry.row, &Allocator::new())
            }
        };
        if changed {
            // Erase compacts values. Insert may allocate the bucket directory.
            // Both operations preserve key uniqueness on a validated table.
            self.snapshot =
                unsafe { Snapshot::read(table) }.expect("valid edited visibility table");
            self.changed = true;
        }
        changed
    }

    pub(crate) fn changed(&self) -> bool {
        self.changed
    }
    pub(crate) fn mix_stamp(&self, policy: u64) -> u64 {
        self.snapshot.digest ^ policy.rotate_left(29)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_depends_on_the_matching_request_or_displayed_child() {
        let sample = |source, loaded, requested, displayed| {
            Publication::sample(10, source, loaded, requested, displayed)
        };
        assert_eq!(sample(10, false, true, false), Publication::Loading);
        assert_eq!(sample(10, false, true, true), Publication::Published);
        assert_eq!(sample(10, true, true, false), Publication::Published);
        // A cancelled or unsatisfiable request cannot leave a timed wait.
        assert_eq!(sample(10, false, false, false), Publication::NoRequest);
        // A pending request or loaded child for another item conveys nothing
        // about the owner of this visibility row.
        assert_eq!(sample(11, true, true, true), Publication::NoRequest);
        assert!(Publication::Unknown.defer() && Publication::Loading.defer());
        assert!(!Publication::NoRequest.defer() && !Publication::Published.defer());
    }

    fn fixture(check: impl FnOnce(&mut VisibilityRows<'_>, &mut Visible)) {
        // All buffers have spare space, so the real table operations never
        // allocate or release memory through a native allocator.
        let mut heads = [-1; 16];
        let mut keys = [0; 8];
        let mut values = [Row::default(); 8];
        let mut links = [0; 8];
        let mut rows = Visible::default();
        rows.heads.data = heads.as_mut_ptr();
        rows.heads.capacity = 16;
        rows.values.data = values.as_mut_ptr();
        rows.values.capacity = 8;
        rows.keys.data = keys.as_mut_ptr();
        rows.keys.capacity = 8;
        rows.links.data = links.as_mut_ptr();
        rows.links.capacity = 8;
        let p = std::ptr::from_mut(&mut rows) as usize;
        let mut current = unsafe {
            VisibilityRows::for_callback(World::default(), super::super::INVALID_ID, 10, p)
        }
        .unwrap();
        check(&mut current, &mut rows);
    }

    fn show(
        rows: &mut VisibilityRows<'_>,
        table: &mut Visible,
        slot: usize,
        item: Handle,
        original: Option<VisibilityEntry>,
    ) -> Option<VisibilityEntry> {
        let entry = VisibilityEntry::proposed(rows.actor, slot, item, original)?;
        unsafe { rows.edit_at(table, slot, entry, false, || true) }.then_some(entry)
    }

    fn remove(
        rows: &mut VisibilityRows<'_>,
        table: &mut Visible,
        slot: usize,
        entry: VisibilityEntry,
    ) -> bool {
        unsafe { rows.edit_at(table, slot, entry, true, || true) }
    }

    #[test]
    fn reindexing_keeps_the_original_but_a_recreated_table_cannot_inherit_it() {
        fixture(|rows, table| {
            let first = show(rows, table, 0, 11, None).unwrap();
            let second = show(rows, table, 2, 13, None).unwrap();
            let mut ownership = RowClaims {
                directory: Some(rows.directory()),
                ..Default::default()
            };
            assert!(remove(rows, table, 0, first));
            assert_eq!(rows.get(2), Some(second));
            assert!(ownership.same_table(rows));
            assert!(remove(rows, table, 2, second));
            assert!(ownership.same_table(rows));
            assert_eq!(show(rows, table, 0, 11, Some(first)), Some(first));
            assert_eq!(show(rows, table, 2, 13, Some(second)), Some(second));
            assert!(ownership.same_table(rows));

            // Relocate the ECS component and the dense values independently.
            let mut moved = std::mem::take(table);
            let mut values = [Row::default(); 8];
            values[..2].copy_from_slice(&[first.row, second.row]);
            moved.values.data = values.as_mut_ptr();
            let mut current = VisibilityRows {
                actor: rows.actor,
                world: rows.world,
                ty: rows.ty,
                snapshot: unsafe { Snapshot::read(&moved) }.unwrap(),
                changed: false,
            };
            assert!(ownership.same_table(&current));
            assert_eq!(current.get(2), Some(second));
            let mut replacement = [-1; 16];
            // A distinct bucket directory with equivalent entries conveys
            // no proof that the previous publication survived.
            replacement[3] = 0;
            replacement[5] = 1;
            moved.heads.data = replacement.as_mut_ptr();
            assert!(!remove(&mut current, &mut moved, 2, second));
            current.snapshot = unsafe { Snapshot::read(&moved) }.unwrap();
            assert_eq!(current.get(2), Some(second));
            assert!(!ownership.same_table(&current));
            ownership.reconcile(&current, [11, 0, 13, 0]);
            assert!(ownership.directory.is_none());
        });
    }

    #[test]
    fn a_missing_phase_cannot_publish_or_erase_an_observed_row() {
        fixture(|rows, table| {
            let mut claims = RowClaims::default();
            assert!(!claims.show(rows, 0, 9));
            assert!(!rows.changed());
            assert_eq!(rows.get(0), None);
            let original = show(rows, table, 0, 9, None).unwrap();
            assert!(!claims.hide(rows, 0, original));
            assert_eq!(rows.get(0), Some(original));
            assert_eq!(claims.hidden(0), None);
            assert_eq!(claims.added(0), None);
        })
    }

    #[test]
    fn a_changed_sibling_or_ambiguous_key_invalidates_the_whole_decision() {
        fixture(|rows, table| {
            let first = show(rows, table, 0, 11, None).unwrap();
            let second = show(rows, table, 2, 13, None).unwrap();
            let mut other = second.row;
            other.drawn = 1;
            unsafe { table.values.data.add(1).write(other) };
            // The client retains only owned data. Reject the edit before
            // reserving the dirty bit, even on the unchanged first slot.
            assert_eq!(rows.get(2), Some(second));
            assert!(!unsafe {
                rows.edit_at(table, 0, first, true, || panic!("stale reservation"))
            });
            assert_eq!(
                unsafe { table.find(first.key).as_ref().copied() },
                Some(first.row)
            );
            unsafe { table.values.data.add(1).write(second.row) };
            assert!(!unsafe { rows.edit_at(table, 0, first, true, || false) });
            assert_eq!(
                unsafe { table.find(first.key).as_ref().copied() },
                Some(first.row)
            );
            unsafe { table.keys.data.add(1).write(first.key) };
            assert!(unsafe { Snapshot::read(table) }.is_none());
            assert!(!remove(rows, table, 0, first));
            assert_eq!(table.keys.count, 2);
        });
    }

    #[test]
    fn an_unavailable_publication_cannot_be_used_after_the_resolver() {
        fixture(|rows, table| {
            let first = show(rows, table, 1, 11, None).unwrap();
            let second = show(rows, table, 3, 13, None).unwrap();
            let mut moved = std::mem::take(table);
            assert!(!remove(rows, table, 3, second));
            assert!(remove(rows, &mut moved, 1, first));
            assert_eq!(rows.get(3), Some(second));
            moved.links.count = 0;
            assert!(!remove(rows, &mut moved, 3, second));
            assert_eq!(moved.keys.count, 1);
            assert_eq!(rows.get(3), Some(second));
        });
    }

    #[test]
    #[ignore = "release timing of a stable four-slot visibility table, excluding ECS lookup"]
    fn visibility_snapshot_timings() {
        use std::{hint::black_box, time::Instant};
        const SAMPLES: usize = 262144;
        fixture(|rows, table| {
            for i in 0..4 {
                show(rows, table, i, i as u64 + 10, None).unwrap();
            }
            let measure = |snapshot: bool| {
                let start = Instant::now();
                for _ in 0..SAMPLES {
                    let table = black_box(&*table);
                    if snapshot {
                        black_box(unsafe { Snapshot::read(table) }.unwrap());
                    } else {
                        // The reference does only validation and cache hashing.
                        // It provides no record of the slots for later decisions.
                        assert!(table.valid(256));
                        let mut digest = u64::from(table.keys.count);
                        for (i, &key) in unsafe { table.keys.view() }.iter().enumerate() {
                            let row = unsafe { &*table.values.data.add(i) };
                            let state = key as u64
                                | ((row.drawn as u64) << 8)
                                | ((row.weapon as u64) << 16);
                            digest = (digest ^ row.item).wrapping_mul(1099511628211) ^ state;
                        }
                        assert_eq!(black_box(digest), rows.snapshot.digest);
                    }
                }
                start.elapsed().as_secs_f64() * 1e9 / SAMPLES as f64
            };
            measure(true);
            measure(false);
            for pair in 0..5 {
                let first = measure(pair % 2 != 0);
                let second = measure(pair % 2 == 0);
                let (digest, snapshot) = if pair % 2 == 0 {
                    (first, second)
                } else {
                    (second, first)
                };
                println!(
                    "visibility samples={SAMPLES} pair={pair} digest_ns={digest:.2} snapshot_ns={snapshot:.2} delta_ns={:.2}",
                    snapshot - digest
                );
            }
        })
    }

    #[test]
    fn replacements_end_the_lease_even_if_the_item_survives() {
        let original = VisibilityEntry::proposed(10, 1, 7, None).unwrap();
        assert!(Change::matches(original, true, 7, None));
        assert!(!Change::matches(original, true, 8, None));
        assert!(!Change::matches(original, true, 7, Some(original)));
        assert!(Change::matches(original, false, 7, Some(original)));
        let mut drawn = original;
        drawn.row.drawn = 1;
        assert!(!Change::matches(original, false, 7, Some(drawn)));
        assert!(!Change::matches(original, false, 7, None));
    }

    #[test]
    fn a_foreign_replacement_with_the_same_item_is_not_the_supplement() {
        fixture(|rows, table| {
            let shield = show(rows, table, 1, 12, None).unwrap();
            let other = show(rows, table, 2, 14, None).unwrap();
            assert_eq!((shield.key, other.key), (4, 5));
            assert!(!remove(rows, table, 2, shield));
            assert!(remove(rows, table, 1, shield));
            let mut foreign = shield;
            foreign.row.weapon = 0;
            assert_eq!(show(rows, table, 1, 12, Some(foreign)), Some(foreign));
            assert!(!remove(rows, table, 1, shield));
            assert_eq!(rows.get(1), Some(foreign));
            assert_eq!(rows.get(2), Some(other));
            assert!(remove(rows, table, 1, foreign));
            assert_eq!(show(rows, table, 1, 12, Some(foreign)), Some(foreign));
            assert_eq!(rows.get(1), Some(foreign));
        })
    }

    #[test]
    fn a_stash_cannot_cross_actors_slots_equipment_or_draw_state() {
        fixture(|rows, table| {
            let original = show(rows, table, 3, 9, None).unwrap();
            assert!(remove(rows, table, 3, original));
            assert_eq!(show(rows, table, 0, 9, Some(original)), None);
            assert_eq!(show(rows, table, 3, 20, Some(original)), None);
            assert_eq!(show(rows, table, 4, 9, None), None);
            assert_eq!(show(rows, table, 3, 0, None), None);
            let mut drawn = original;
            drawn.row.drawn = 1;
            assert_eq!(show(rows, table, 3, 9, Some(drawn)), None);
            rows.actor = 11;
            assert_eq!(show(rows, table, 3, 9, Some(original)), None);
            assert_eq!(rows.get(3), None);
        })
    }
}
