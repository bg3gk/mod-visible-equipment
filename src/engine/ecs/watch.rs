//! Watch stable entity identities and dirty fields in the equipment phase.
//! Dense map indices are hints only. Never retain a pointer across callbacks.
use super::{ClientWorld, Location, Pool, Storage};
use crate::engine::{Handle, Id, World, valid};
use std::{collections::BTreeMap, sync::atomic::Ordering};

#[derive(Default)]
pub(in crate::engine) struct Events {
    groups: BTreeMap<u16, Group>,
    pending: Vec<Handle>,
}

#[derive(Default)]
struct Group {
    columns: [u64; 4],
    pages: BTreeMap<u16, u64>,
    members: Vec<Member>,
}

struct Member {
    handle: Handle,
    index: u32,
    location: Location,
}

impl Member {
    fn resolve(pool: &Pool, handle: Handle) -> Option<(&Storage, Self)> {
        let storage = pool.resolve(handle)?;
        let (index, &location) = storage.locations.position(handle)?;
        if location.row >= 64 || u32::from(location.page) >= storage.pages.count {
            return None;
        }
        Some((
            storage,
            Self {
                handle,
                index,
                location,
            },
        ))
    }

    fn current(&mut self, pool: &Pool, storage: &Storage) -> bool {
        if !pool
            .current(self.handle)
            .is_some_and(|s| s.storage == storage.id)
        {
            return false;
        }
        let map = &storage.locations;
        if self.index < map.keys.count {
            let i = self.index as usize;
            // The group validates both dense arrays for this callback.
            if unsafe { *map.keys.data.add(i) } == self.handle {
                return unsafe { *map.values.data.add(i) } == self.location;
            }
        }
        // Compacting unrelated entries can move a key in the map without
        // moving the corresponding ECS row. Keep its dirty-bit subscription.
        let Some((index, &location)) = map.position(self.handle) else {
            return false;
        };
        self.index = index;
        location == self.location
    }
}

impl Events {
    pub fn add(&mut self, w: World, h: Handle, fields: &[Id]) {
        let Some((storage, member)) = w
            .native()
            .and_then(ClientWorld::pool)
            .and_then(|pool| Member::resolve(pool, h))
        else {
            if valid(h) {
                self.pending.push(h);
            }
            return;
        };
        let group = self.groups.entry(storage.id).or_default();
        let Location { page, row } = member.location;
        group.members.push(member);
        for &id in fields {
            if storage.member(id)
                && let Some(&slot) = storage.slots.lookup(id)
                && u32::from(slot) < storage.slots.keys.count
            {
                group.columns[slot as usize / 64] |= 1u64 << (slot & 63);
            }
        }
        *group.pages.entry(page).or_default() |= 1u64 << row;
    }
    pub fn changed(&mut self, w: World) -> bool {
        let Some(pool) = w.native().and_then(ClientWorld::pool) else {
            return !self.groups.is_empty();
        };
        if self
            .pending
            .iter()
            .any(|&h| Member::resolve(pool, h).is_some())
        {
            return true;
        }
        for (&index, group) in &mut self.groups {
            let Some(storage) = pool.storage(index as usize) else {
                return true;
            };
            if !storage.locations.rows_valid()
                || !super::directory(&storage.pages, 65536)
                || group
                    .pages
                    .last_key_value()
                    .is_some_and(|(&p, _)| u32::from(p) >= storage.pages.count)
                || group.members.iter_mut().any(|m| !m.current(pool, storage))
            {
                return true;
            }
            for (i, columns) in group.columns.iter().enumerate() {
                if *columns == 0 {
                    continue;
                }
                let mut mask = columns & storage.modified[i].load(Ordering::Relaxed);
                while mask != 0 {
                    let index = i * 64 + mask.trailing_zeros() as usize;
                    for (&page, &rows) in &group.pages {
                        let Some(col) =
                            storage.column(index as u8, super::Location { page, row: 0 })
                        else {
                            return true;
                        };
                        if rows & col.dirty.load(Ordering::Relaxed) != 0 {
                            return true;
                        }
                    }
                    mask &= mask - 1;
                }
            }
        }
        false
    }
}
