//! EquipmentType has one process-wide row per family. Claims cover only
//! blank shield names. All lookup and restoration starts at the live bank.
use super::{Guid, Live, Name, Table, at, build, field, hooks, read, writable};
use crate::log;
use gatekit_sdk::bindings as host;
use std::{
    mem::offset_of,
    sync::atomic::{
        AtomicU32,
        Ordering::{AcqRel, Acquire},
    },
};

#[repr(C)]
#[derive(Clone, Copy)]
struct EquipmentType {
    vtable: usize,
    id: Guid,
    names: [Name; 15],
}
const _: () = assert!(size_of::<EquipmentType>() == 88 && size_of::<Name>() == 4);

type Banks = Table<u32, usize>;
type Resources = Table<Guid, EquipmentType>;

const SHIELD: Guid = Guid {
    data: [
        0x3a, 0xdd, 0xc6, 0xfa, 0xeb, 0x6c, 0xfc, 0x40, 0xe8, 0x91, 0x39, 0x6f, 0x3c, 0xc3, 0x8a,
        0xd9,
    ],
};
const FIELDS: [(usize, &str, &str); 4] = [
    (3, "equipment.shield.parent.3", "Dummy_Sheath_Shield"),
    (5, "equipment.shield.parent.5", "Dummy_Sheath_Shield"),
    (9, "equipment.shield.child.9", "Dummy_Sheath"),
    (10, "equipment.shield.child.10", "Dummy_Sheath"),
];

/// Snapshot table headers by value. Neither a directory nor a row may be
/// borrowed across a transfer to GateKit, even if no addresses changed.
fn table<K: Copy, V: Copy>(address: usize, limit: u32) -> Result<Table<K, V>, ()> {
    if !address.is_multiple_of(align_of::<Table<K, V>>())
        || !read(address, size_of::<Table<K, V>>())
    {
        return Err(());
    }
    let result = unsafe { *(address as *const Table<K, V>) };
    let n = result.keys.count as usize;
    if !result.valid(limit) || (n > 0 && !read(result.keys.data as usize, n * size_of::<K>())) {
        return Err(());
    }
    Ok(result)
}

fn directory() -> Result<Option<Banks>, ()> {
    let p = at(build().banks);
    if !read(p, size_of::<usize>()) {
        return Err(());
    }
    let address = unsafe { (p as *const usize).read_unaligned() };
    if address == 0 {
        return Ok(None);
    }
    table(address, 1024).map(Some)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Bank {
    key: u32,
    address: usize,
    labels: [Name; 2],
    strings: usize,
}
impl Bank {
    fn lookup(self, directory: &Banks, strings: usize) -> Result<Option<Resources>, ()> {
        if self.strings != strings {
            return Ok(None);
        }
        let slot = unsafe { directory.find(self.key) };
        if slot.is_null() {
            return Ok(None);
        }
        if !read(slot as usize, size_of::<usize>()) {
            return Err(());
        }
        let address = unsafe { *slot };
        if address != self.address {
            return Ok(None);
        }
        if !read(address, 0x10) {
            return Err(());
        }
        if unsafe { *((address + 8) as *const [Name; 2]) } != self.labels {
            return Ok(None);
        }
        table(address + 0x50, 65536).map(Some)
    }
    fn resources(self) -> Result<Option<Resources>, ()> {
        let Some(directory) = directory()? else {
            return Ok(None);
        };
        let strings = Name::table();
        if strings == 0 {
            return Err(());
        }
        self.lookup(&directory, strings)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    bank: Bank,
    row: usize,
    vtable: usize,
    family: Name,
}
impl Source {
    fn locate(bank: Bank, resources: &Resources) -> Result<Option<(Self, EquipmentType)>, ()> {
        let ptr = unsafe { resources.find(SHIELD) };
        if ptr.is_null() {
            return Ok(None);
        }
        let row = ptr as usize;
        if !read(row, size_of::<EquipmentType>()) {
            return Err(());
        }
        let data = unsafe { *ptr };
        if data.id != SHIELD || data.vtable == 0 {
            return Err(());
        }
        Ok(Some((
            Self {
                bank,
                row,
                vtable: data.vtable,
                family: data.names[0],
            },
            data,
        )))
    }
    fn discover() -> Option<(Self, EquipmentType)> {
        let strings = Name::table();
        let directory = directory().ok()??;
        if strings == 0
            || !read(
                directory.values.data as usize,
                directory.keys.count as usize * size_of::<usize>(),
            )
        {
            return None;
        }
        for (i, &key) in unsafe { directory.keys.view() }.iter().enumerate() {
            let address = unsafe { *directory.values.data.add(i) };
            if !address.is_multiple_of(8) || !read(address, 0x10) {
                continue;
            }
            let labels = unsafe { *((address + 8) as *const [Name; 2]) };
            if labels[0].text() != "EquipmentTypes" && labels[1].text() != "EquipmentType" {
                continue;
            }
            let bank = Bank {
                key,
                address,
                labels,
                strings,
            };
            let Some(resources) = bank.lookup(&directory, strings).ok().flatten() else {
                continue;
            };
            if let Ok(Some((source, row))) = Self::locate(bank, &resources)
                && source.family.text() == "Shield"
            {
                return Some((source, row));
            }
        }
        None
    }
    fn current(self) -> Result<bool, ()> {
        let Some(resources) = self.bank.resources()? else {
            return Ok(false);
        };
        Ok(Self::locate(self.bank, &resources)?.is_some_and(|(source, _)| self == source))
    }
}

#[derive(Default)]
pub(crate) struct EquipmentTypes {
    source: Option<Source>,
    native: bool,
}
impl EquipmentTypes {
    pub(crate) fn ready(&self) -> bool {
        self.source.is_some() && (self.native || hooks::SHEATH.active())
    }
    pub(crate) fn open(&mut self) {
        if self.source.is_some_and(|s| s.current() != Ok(false)) {
            return;
        }
        self.source = None;
        self.native = false;
        let Some((source, row)) = Source::discover() else {
            return;
        };
        self.source = Some(source);
        let mut points = Vec::with_capacity(FIELDS.len());
        for (index, alias, text) in FIELDS {
            let original = row.names[index];
            if original != Name::default() && original.text() != "NONE" {
                continue;
            }
            let replacement = Name::make(text);
            if replacement == Name::default() {
                log("Shield sheath name unavailable");
                return;
            }
            let change = Field::new(source, index, original, replacement);
            points.push(hooks::Point::sheath(alias, change));
        }
        self.native = points.is_empty();
        let count = points.len();
        if self.native || hooks::SHEATH.register(points) {
            log(format!("Shield sheath bindings ready fields={count}"));
        } else {
            log("Shield sheath bindings declined");
        }
    }
}

impl Live {
    pub(in crate::engine) fn template_family(&self, template: usize) -> String {
        if template == 0 {
            return String::new();
        }
        let Some(source) = self.resources.source else {
            return String::new();
        };
        let Ok(Some(resources)) = source.bank.resources() else {
            return String::new();
        };
        let id = unsafe { field::<Guid>(template, 0x578) };
        let entry = unsafe { resources.find(id) };
        if entry.is_null() || !read(entry as usize, size_of::<EquipmentType>()) {
            return String::new();
        }
        if unsafe { (*entry).id } != id {
            return String::new();
        }
        unsafe { (*entry).names[0] }.text()
    }
}

// Stable storage key for the shield GUID in the EquipmentType namespace. Independent providers targeting
// the same family reserve offsets relative to the same row, never its address.
const STORAGE: u64 = u64::from_le_bytes(*b"eqShield");

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum State {
    Prepared,
    Attached,
    Installed,
    Restored,
    Displaced,
}

/// At every point one name belongs to the slot and the other to this change.
/// Transfer the references with the values. Retain rollback capability until
/// the host commits the complete binding set.
pub(in crate::engine) struct Field {
    source: Source,
    offset: usize,
    original: Name,
    replacement: Name,
    held: Name,
    state: State,
    #[cfg(any(test, feature = "fx-trace"))]
    rechecks: u32,
}
#[derive(Default)]
pub(in crate::engine) struct Sample(Option<Source>);

impl Field {
    fn new(source: Source, index: usize, original: Name, replacement: Name) -> Self {
        Self {
            source,
            offset: offset_of!(EquipmentType, names) + index * size_of::<Name>(),
            original,
            replacement,
            held: replacement,
            state: State::Prepared,
            #[cfg(any(test, feature = "fx-trace"))]
            rechecks: 0,
        }
    }
    pub(in crate::engine) fn declaration(
        &self,
        key: u64,
        alias: &'static str,
        world: u64,
        generation: u64,
        adapter: host::Adapter,
    ) -> host::Binding<'static> {
        host::Binding::component(
            key,
            alias,
            STORAGE,
            host::Instance {
                world,
                generation,
                ..Default::default()
            },
            self.offset as u32,
            size_of::<Name>() as u32,
            "fixed-string-u32",
            adapter,
        )
    }
    fn slot<'a>(&self, sample: &'a mut Sample) -> Result<Option<&'a AtomicU32>, ()> {
        if sample.0 != Some(self.source) {
            if !self.source.current()? {
                return Ok(None);
            }
            sample.0 = Some(self.source);
        }
        // The checked source points at the same live row. All four fields
        // are aligned and inside the validated span.
        let address = self.source.row + self.offset;
        Ok(Some(unsafe { &*(address as *const AtomicU32) }))
    }
    pub(in crate::engine) fn owned(&mut self, sample: &mut Sample) -> bool {
        if self.state != State::Installed {
            return false;
        }
        match self.slot(sample) {
            Err(()) => false,
            Ok(Some(slot)) if slot.load(Acquire) == self.replacement.id => true,
            _ => {
                self.state = State::Displaced;
                false
            }
        }
    }
    pub(in crate::engine) fn apply(&mut self, action: u32) -> i32 {
        let mut sample = Sample::default();
        let slot = match self.slot(&mut sample) {
            Err(()) => {
                return if action == host::ATTACH {
                    host::REJECTED
                } else {
                    host::UNCERTAIN
                };
            }
            Ok(value) => value,
        };
        self.transfer(slot, action)
    }
    fn transfer(&mut self, slot: Option<&AtomicU32>, action: u32) -> i32 {
        let Some(slot) = slot else {
            if matches!(action, host::DETACH | host::VERIFY_GONE) {
                self.state = State::Displaced;
                return host::OK;
            }
            return host::REJECTED;
        };
        let actual = slot.load(Acquire);
        let swap = |from: Name, to: Name| {
            let address = std::ptr::from_ref(slot) as usize;
            writable(address, size_of::<Name>())
                && slot
                    .compare_exchange(from.id, to.id, AcqRel, Acquire)
                    .is_ok()
        };
        match action {
            host::ATTACH
                if matches!(self.state, State::Prepared | State::Restored)
                    && self.original != self.replacement
                    && actual == self.original.id
                    && swap(self.original, self.replacement) =>
            {
                self.held = self.original;
                self.state = State::Attached;
                #[cfg(any(test, feature = "fx-trace"))]
                {
                    self.rechecks = 0;
                }
            }
            host::VERIFY if self.state == State::Attached && actual == self.replacement.id => {
                self.state = State::Installed;
            }
            // A retained field can be verified during any other binding
            // transition, including a change to the renderer's claims.
            host::VERIFY if self.state == State::Installed && actual == self.replacement.id => {
                #[cfg(any(test, feature = "fx-trace"))]
                {
                    self.rechecks = self.rechecks.saturating_add(1);
                }
            }
            host::VERIFY if matches!(self.state, State::Installed | State::Attached) => {
                self.state = State::Displaced;
                return host::REJECTED;
            }
            host::DETACH if actual != self.replacement.id => {
                self.state = State::Displaced;
            }
            host::DETACH
                if matches!(self.state, State::Installed | State::Attached)
                    && swap(self.replacement, self.original) =>
            {
                self.held = self.replacement;
                self.state = State::Restored;
            }
            host::VERIFY_GONE if self.state == State::Restored && actual == self.original.id => {}
            host::VERIFY_GONE
                if self.state == State::Displaced && actual != self.replacement.id => {}
            _ => return host::REJECTED,
        }
        host::OK
    }
    #[cfg(any(test, feature = "fx-trace"))]
    pub(in crate::engine) fn rechecks(&self) -> u32 {
        self.rechecks
    }
    #[cfg(feature = "fx-trace")]
    pub(in crate::engine) fn restored(&self) -> bool {
        self.state == State::Restored
    }
    pub(in crate::engine) fn release_detached(&mut self) {
        if matches!(self.state, State::Restored | State::Displaced) {
            self.release();
        }
    }
    fn release(&mut self) {
        if self.held != Name::default() && Name::table() == self.source.bank.strings {
            self.held.release();
        }
    }
}
impl Drop for Field {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> Source {
        Source {
            bank: Bank {
                key: 4,
                address: 0,
                labels: [Name::default(); 2],
                strings: 1,
            },
            row: 0,
            vtable: 14,
            family: Name { id: 9 },
        }
    }
    fn change(index: usize) -> Field {
        Field::new(source(), index, Name { id: 3 }, Name { id: 8 })
    }

    #[test]
    fn a_partial_transfer_can_roll_back_and_restore_the_exact_references() {
        let a = AtomicU32::new(3);
        let b = AtomicU32::new(7);
        let mut first = change(3);
        let mut second = change(5);
        assert_eq!(first.held, first.replacement);
        assert_eq!(first.transfer(Some(&a), host::ATTACH), host::OK);
        assert_eq!(first.held, first.original);
        assert_eq!(first.transfer(Some(&a), host::VERIFY), host::OK);
        assert_eq!(second.transfer(Some(&b), host::ATTACH), host::REJECTED);
        assert_eq!(second.held, second.replacement);
        assert_eq!(first.transfer(Some(&a), host::DETACH), host::OK);
        assert_eq!(first.transfer(Some(&a), host::VERIFY_GONE), host::OK);
        assert_eq!(first.held, first.replacement);
        assert_eq!((a.load(Acquire), b.load(Acquire)), (3, 7));
        // Re-activation of the old binding after a rejected roster change.
        assert_eq!(first.transfer(Some(&a), host::ATTACH), host::OK);
        assert_eq!(first.transfer(Some(&a), host::VERIFY), host::OK);
        assert_eq!(first.transfer(Some(&a), host::DETACH), host::OK);
        assert_eq!(first.transfer(Some(&a), host::VERIFY_GONE), host::OK);
    }

    #[test]
    fn retained_fields_verify_without_another_transfer_of_ownership() {
        let slot = AtomicU32::new(3);
        let mut field = change(3);
        assert_eq!(field.transfer(Some(&slot), host::ATTACH), host::OK);
        assert_eq!(field.state, State::Attached);
        for count in 0..=10 {
            assert_eq!(field.transfer(Some(&slot), host::VERIFY), host::OK);
            assert_eq!(field.state, State::Installed);
            assert_eq!(field.rechecks(), count);
            assert_eq!(field.held, field.original);
            assert_eq!(field.transfer(Some(&slot), host::ATTACH), host::REJECTED);
        }
        assert_eq!(field.transfer(Some(&slot), host::DETACH), host::OK);
        assert_eq!(field.transfer(Some(&slot), host::VERIFY_GONE), host::OK);
        assert_eq!(field.rechecks(), 10);
        assert_eq!(field.held, field.replacement);
        // A real reattachment after rollback must produce another installation.
        assert_eq!(field.transfer(Some(&slot), host::ATTACH), host::OK);
        assert_eq!(field.transfer(Some(&slot), host::VERIFY), host::OK);
        assert_eq!(field.rechecks(), 0);
        assert_eq!(field.transfer(Some(&slot), host::DETACH), host::OK);
        assert_eq!(slot.into_inner(), 3);
    }

    #[test]
    fn a_successor_keeps_its_name_and_reuse_does_not_revive_the_lease() {
        let slot = AtomicU32::new(3);
        let mut field = change(3);
        assert_eq!(field.transfer(Some(&slot), host::ATTACH), host::OK);
        slot.store(23, std::sync::atomic::Ordering::Release);
        assert_eq!(field.transfer(Some(&slot), host::VERIFY), host::REJECTED);
        assert_eq!(field.transfer(Some(&slot), host::DETACH), host::OK);
        assert_eq!(field.transfer(Some(&slot), host::VERIFY_GONE), host::OK);
        assert_eq!(slot.load(Acquire), 23);
        assert_eq!(field.held, field.original);
        let same_value = AtomicU32::new(8);
        assert_ne!(field.transfer(Some(&same_value), host::DETACH), host::OK);
        assert_eq!(same_value.into_inner(), 8);
        assert_eq!(field.transfer(None, host::DETACH), host::OK);
        assert_eq!(field.transfer(None, host::VERIFY_GONE), host::OK);
    }

    #[test]
    fn each_claim_uses_the_actual_name_span_in_the_shared_row() {
        unsafe extern "C" fn callback(_: u64, _: u64, _: u32) -> i32 {
            host::REJECTED
        }
        for ((index, alias, _), offset) in FIELDS.into_iter().zip([36, 44, 60, 64]) {
            let field = change(index);
            let claim = field.declaration(index as u64, alias, 7, 11, callback);
            let d = claim.declaration();
            assert_eq!((d.storage, d.offset, d.length), (STORAGE, offset, 4));
            assert_eq!((d.instance.world, d.instance.generation), (7, 11));
        }
    }

    #[test]
    fn a_reallocated_row_with_the_same_family_is_a_new_owner() {
        let s = source();
        let mut head = 0;
        let mut link = -2;
        let mut key = SHIELD;
        let mut row = EquipmentType {
            vtable: s.vtable,
            id: SHIELD,
            names: [s.family; 15],
        };
        let mut successor = row;
        let mut resources = Resources::default();
        resources.keys.data = &mut key;
        resources.keys.capacity = 1;
        resources.keys.count = 1;
        resources.values.data = &mut row;
        resources.values.capacity = 1;
        resources.heads.data = &mut head;
        resources.heads.capacity = 1;
        resources.links.data = &mut link;
        resources.links.count = 1;
        resources.links.capacity = 1;
        let (first, _) = Source::locate(s.bank, &resources).unwrap().unwrap();
        resources.values.data = &mut successor;
        let (second, _) = Source::locate(s.bank, &resources).unwrap().unwrap();
        assert!(first != second);
        unsafe { (*resources.values.data).id = Guid::default() };
        assert!(Source::locate(s.bank, &resources).is_err());
    }
}
