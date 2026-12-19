//! Addresses here are private identity comparisons. Each transition resolves
//! the current directory again. No pointer is exposed to another package.
use super::{Id, System};
use gatekit_sdk::bindings::{self as host, Instance};
use std::{
    mem::offset_of,
    sync::atomic::{AtomicUsize, Ordering::*},
};

/// Physical offsets within the client system directory. A package's own
/// subscription order, callback name or wrapper never selects the range.
const SYSTEMS: u64 = u64::from_be_bytes(*b"ecl.sys\0");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Directory {
    pub client: usize,
    pub world: usize,
    pub data: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Identity {
    pub directory: Directory,
    pub id: Id,
    pub instance: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Target {
    pub identity: Identity,
    pub world: u64,
    pub generation: u64,
    pub original: usize,
}

impl Target {
    pub fn declaration(self, key: u64, alias: &'static str) -> host::Binding<'static> {
        let offset =
            usize::from(self.identity.id) * size_of::<System>() + offset_of!(System, update);
        host::Binding::component(
            key,
            alias,
            SYSTEMS,
            Instance {
                world: self.world,
                generation: self.generation,
                ..Default::default()
            },
            offset as u32,
            size_of::<AtomicUsize>() as u32,
            "system-update-x64-v1",
            super::adapter,
        )
    }

    /// A missing target means its lifetime ended. An unreadable target is
    /// unknown and cannot prove that a detach succeeded.
    pub fn apply(
        self,
        current: Option<(Identity, &AtomicUsize)>,
        hook: usize,
        action: u32,
        writable: impl FnOnce(&AtomicUsize) -> bool,
    ) -> i32 {
        let Some((_, slot)) = current.filter(|(id, _)| *id == self.identity) else {
            return match action {
                host::DETACH | host::VERIFY_GONE => host::OK,
                _ => host::REJECTED,
            };
        };
        let actual = slot.load(Acquire);
        let exchange = |from, to| {
            if actual == from
                && writable(slot)
                && slot.compare_exchange(from, to, AcqRel, Acquire).is_ok()
            {
                host::OK
            } else {
                host::REJECTED
            }
        };
        match action {
            host::ATTACH => exchange(self.original, hook),
            host::VERIFY if actual == hook => host::OK,
            // The native slot can disappear or be replaced independently.
            // Leave another callback intact. A retained wrapper can still
            // forward to its original but can no longer deliver observations.
            host::DETACH | host::VERIFY_GONE if actual != hook => host::OK,
            host::DETACH => exchange(hook, self.original),
            _ => host::REJECTED,
        }
    }
}

#[derive(Default)]
pub(super) struct Slot {
    pub live: Option<Target>,
    pub pending: Option<Target>,
    generation: u64,
    attempted: Option<Option<(Identity, u64, usize)>>,
}

impl Slot {
    /// Reconsider a rejected claim only when a new observation changes
    /// the desired registration. Equal IDs can refer to new worlds.
    pub fn prepare(&mut self, desired: Option<(Identity, u64, usize)>, installed: bool) -> bool {
        if self.live.map(|t| (t.identity, t.world, t.original)) == desired
            && (desired.is_none() || installed)
        {
            self.pending = self.live;
            self.attempted = None;
            return false;
        }
        if self.attempted == Some(desired) {
            return false;
        }
        self.attempted = Some(desired);
        self.pending = desired.and_then(|(identity, world, original)| {
            self.generation = self.generation.checked_add(1)?;
            Some(Target {
                identity,
                world,
                original,
                generation: self.generation,
            })
        });
        true
    }

    pub fn resolve(&self, generation: u64) -> Option<Target> {
        self.pending
            .filter(|t| t.generation == generation)
            .or_else(|| self.live.filter(|t| t.generation == generation))
    }

    pub fn commit(&mut self) {
        self.live = self.pending;
        self.attempted = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGINAL: usize = 0x100;
    const HOOK: usize = 0x200;
    const OTHER: usize = 0x300;
    const ID: Identity = Identity {
        directory: Directory {
            client: 11,
            world: 22,
            data: 33,
        },
        id: 73,
        instance: 44,
    };

    #[test]
    fn claim_identity_is_the_physical_system_slot_independent_of_watch_order() {
        let target = Target {
            identity: ID,
            world: 7,
            generation: 8,
            original: ORIGINAL,
        };
        let one = target.declaration(1, "primary");
        let two = target.declaration(4, "second");
        let a = one.declaration();
        let b = two.declaration();
        assert_eq!(a.storage, b.storage);
        assert_eq!(a.offset, 73 * 0xf8 + 0x18);
        assert_eq!(a.offset, b.offset);
        assert_eq!(a.length, 8);
        assert_eq!(
            a.instance,
            Instance {
                world: 7,
                generation: 8,
                ..Default::default()
            }
        );
    }

    #[test]
    fn rejected_replacement_keeps_prior_ownership_without_poll_retries() {
        let mut slot = Slot::default();
        let initial = Some((ID, 1, ORIGINAL));
        assert!(slot.prepare(initial, false));
        slot.commit();
        let first = slot.live.unwrap();
        assert!(!slot.prepare(initial, true));
        assert_eq!(slot.pending, Some(first));
        let next = Some((Identity { instance: 55, ..ID }, 1, ORIGINAL));
        assert!(slot.prepare(next, false));
        let tentative = slot.pending.unwrap();
        assert_eq!(slot.resolve(first.generation), Some(first));
        assert_eq!(slot.resolve(tentative.generation), Some(tentative));
        assert!(!slot.prepare(next, false));
        assert_eq!(slot.live, Some(first));
        assert!(!slot.prepare(initial, true));
        assert_eq!(slot.resolve(tentative.generation), None);
        assert!(slot.prepare(None, false));
        slot.commit();
        assert_eq!(slot.resolve(first.generation), None);
        assert!(slot.prepare(Some((ID, 2, ORIGINAL)), false));
        slot.commit();
        assert!(slot.live.unwrap().generation > tentative.generation);
    }

    #[test]
    fn guarded_detach_never_writes_a_reused_slot_or_an_unrelated_callback() {
        let target = Target {
            identity: ID,
            world: 7,
            generation: 8,
            original: ORIGINAL,
        };
        let entry = AtomicUsize::new(ORIGINAL);
        let change =
            |identity, action| target.apply(Some((identity, &entry)), HOOK, action, |_| true);
        assert_eq!(change(ID, host::ATTACH), host::OK);
        assert_eq!(change(ID, host::VERIFY), host::OK);
        assert_eq!(change(ID, host::ATTACH), host::REJECTED);
        for new in [
            Identity {
                id: ID.id + 1,
                ..ID
            },
            Identity {
                instance: ID.instance + 1,
                ..ID
            },
            Identity {
                directory: Directory {
                    world: 999,
                    ..ID.directory
                },
                ..ID
            },
            Identity {
                directory: Directory {
                    data: 999,
                    ..ID.directory
                },
                ..ID
            },
        ] {
            assert_eq!(change(new, host::VERIFY), host::REJECTED);
            assert_eq!(change(new, host::DETACH), host::OK);
            assert_eq!(change(new, host::VERIFY_GONE), host::OK);
            assert_eq!(entry.load(Acquire), HOOK);
        }
        assert_eq!(change(ID, host::DETACH), host::OK);
        assert_eq!(change(ID, host::VERIFY_GONE), host::OK);
        assert_eq!(entry.load(Acquire), ORIGINAL);
        let raced = target.apply(Some((ID, &entry)), HOOK, host::ATTACH, |slot| {
            slot.store(OTHER, Release);
            true
        });
        assert_eq!(raced, host::REJECTED);
        assert_eq!(change(ID, host::DETACH), host::OK);
        assert_eq!(entry.load(Acquire), OTHER);
    }
}
