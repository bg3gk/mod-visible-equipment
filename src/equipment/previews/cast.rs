//! Resolve the cast before changing any wardrobe. A role on the inventory
//! owner outranks the same role on its dummy. Neither native query order nor
//! two equally plausible originals can choose a subject's equipment.
use crate::engine::Handle;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Origin {
    Owner(Handle),
    Dummy,
    Registration,
}
impl Origin {
    fn rank(self) -> u8 {
        match self {
            Self::Owner(_) => 0,
            Self::Dummy => 1,
            Self::Registration => 2,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Role<K> {
    pub actor: Handle,
    pub key: K,
    pub origin: Origin,
}

struct Nomination<K> {
    role: Role<K>,
    ambiguous: bool,
}
pub(crate) struct Roster<K> {
    index: HashMap<Handle, usize>,
    rows: Vec<Nomination<K>>,
}
impl<K> Default for Roster<K> {
    fn default() -> Self {
        Self {
            index: HashMap::new(),
            rows: Vec::new(),
        }
    }
}
impl<K: Copy + Eq> Roster<K> {
    pub fn clear(&mut self) {
        self.index.clear();
        self.rows.clear();
    }

    pub fn has_component(&self, actor: Handle) -> bool {
        self.index
            .get(&actor)
            .is_some_and(|&i| self.rows[i].role.origin != Origin::Registration)
    }

    pub fn offer(&mut self, role: Role<K>) {
        let slot = *self.index.entry(role.actor).or_insert(self.rows.len());
        let Some(old) = self.rows.get_mut(slot) else {
            self.rows.push(Nomination {
                role,
                ambiguous: false,
            });
            return;
        };
        match role.origin.rank().cmp(&old.role.origin.rank()) {
            std::cmp::Ordering::Less => {
                old.role = role;
                old.ambiguous = false;
            }
            std::cmp::Ordering::Equal if role != old.role => old.ambiguous = true,
            _ => {}
        }
    }

    pub fn selected(&self) -> impl Iterator<Item = Role<K>> {
        (0..=2).flat_map(|rank| {
            self.rows.iter().filter_map(move |row| {
                (!row.ambiguous && row.role.origin.rank() == rank).then_some(row.role)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Origin::*;
    fn role(actor: Handle, origin: Origin) -> Role<u8> {
        Role {
            actor,
            key: 1,
            origin,
        }
    }

    #[test]
    fn ownership_is_independent_of_query_order_and_distinct_dummies_can_share_an_owner() {
        let mut roster = Roster::default();
        let owner = role(3, Owner(7));
        let dummy = role(3, Dummy);
        for pair in [[owner, dummy], [dummy, owner]] {
            roster.clear();
            roster.offer(role(8, Registration));
            for row in pair {
                roster.offer(row)
            }
            roster.offer(owner);
            roster.offer(role(4, Owner(7)));
            assert_eq!(
                roster.selected().collect::<Vec<_>>(),
                [owner, role(4, Owner(7)), role(8, Registration)]
            );
        }
    }

    #[test]
    fn an_ambiguous_role_cannot_fall_back_to_another_owners_equipment() {
        let mut roster = Roster::default();
        let first = role(3, Owner(7));
        for other in [role(3, Owner(8)), Role { key: 2, ..first }] {
            roster.clear();
            roster.offer(first);
            roster.offer(other);
            roster.offer(first);
            roster.offer(role(3, Dummy));
            roster.offer(role(3, Registration));
            assert!(roster.has_component(3));
            assert!(roster.selected().next().is_none());
        }
        roster.clear();
        roster.offer(role(3, Registration));
        roster.offer(Role {
            key: 2,
            ..role(3, Registration)
        });
        roster.offer(first);
        assert_eq!(roster.selected().collect::<Vec<_>>(), [first]);
    }
}
