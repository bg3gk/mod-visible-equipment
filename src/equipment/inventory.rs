//! Event-driven belt selection. ECS handles live through the entire walk, and
//! no game-owned array, string pointer or component is retained across ticks.
use super::rules::{self, Item, Kind, Rule, Rules};
use crate::{
    engine::{Handle, World, valid},
    runtime::{Live, Subject},
    settings::uuid,
    ui,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

#[derive(Clone, PartialEq, Debug)]
pub(super) struct Selection {
    pub source: Handle,
    pub instance: String,
    pub root: String,
    pub kind: Kind,
    pub rule: Rule,
    pub effect: String,
    pub level: u8,
}
pub(super) const EFFECTS: [&str; 10] = [
    "",
    "VE_ScrollHalo_Abjuration",
    "VE_ScrollHalo_Conjuration",
    "VE_ScrollHalo_Divination",
    "VE_ScrollHalo_Enchantment",
    "VE_ScrollHalo_Evocation",
    "VE_ScrollHalo_Illusion",
    "VE_ScrollHalo_Necromancy",
    "VE_ScrollHalo_Transmutation",
    "VE_ScrollHalo_Revivify",
];

use crate::engine::inventory::{Ids, Subscription, Use};

struct Row {
    handle: Handle,
    parent: Handle,
    instance: String,
    available: bool,
    spell: (usize, u8),
    kind: Option<Kind>,
    id: String,
    rule: Rule,
}
struct Candidates {
    #[cfg(feature = "fx-trace")]
    bags: usize,
    rows: Vec<Row>,
    watch: HashSet<Handle>,
    bar: Vec<Handle>,
    complete: bool,
}

#[cfg(feature = "fx-trace")]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Publication {
    rows: usize,
    bags: usize,
    hotbar: usize,
    complete: bool,
    wares: bool,
    marked: usize,
}

type Identity = [u8; 16];

struct SavedHistory {
    identity: Identity,
    recent: VecDeque<String>,
    marks: HashMap<Handle, String>,
}

#[derive(Default)]
struct Owner {
    identity: Option<Identity>,
    suspended: Option<SavedHistory>,
    recent: VecDeque<String>,
    marks: HashMap<Handle, String>,
    events: Subscription,
    selected: Vec<Selection>,
    epoch: u64,
    dirty: bool,
    visit: u64,
    #[cfg(feature = "fx-trace")]
    publication: Option<Publication>,
    pending: Option<Candidates>,
    local: bool,
    controller: bool,
}
impl Owner {
    fn bind(&mut self, identity: Option<Identity>) {
        if self.identity == identity {
            return;
        }
        // Keep a single confirmed history across a gap. Use a provisional
        // selection until a fresh UUID distinguishes return from replacement.
        let previous = std::mem::take(self);
        self.identity = identity;
        self.visit = previous.visit;
        self.dirty = true;
        if let Some(identity) = identity {
            if let Some(saved) = previous.suspended
                && saved.identity == identity
            {
                self.recent = saved.recent;
                self.marks = saved.marks;
            }
        } else if let Some(identity) = previous.identity {
            self.suspended = Some(SavedHistory {
                identity,
                recent: previous.recent,
                marks: previous.marks,
            });
        }
    }
    fn select(
        &mut self,
        w: World,
        live: &Live,
        actor: &Subject,
        ids: Ids,
        controller: bool,
        rules: &Rules,
    ) -> bool {
        let mut rows = Vec::new();
        let mut watch = HashSet::new();
        #[cfg(feature = "fx-trace")]
        let mut bags = 0;
        let Some(snapshot) = ids.visit(w, live, actor, &mut self.events, controller, |entry| {
            #[cfg(feature = "fx-trace")]
            if entry.nested {
                bags += 1;
            }
            let rule = rules.get(&entry.template);
            let kind = if entry.available && (entry.grams <= 2000 || rule.show == Some(true)) {
                let path = entry.parents();
                Item {
                    template: &entry.template,
                    instance: &entry.instance,
                    grams: entry.grams,
                    parents: path.as_deref().unwrap_or_default(),
                    object: path.is_some(),
                    usage: entry.usage,
                    stat: &entry.stat,
                }
                .classify(rule.show)
            } else {
                None
            };
            if entry.nested || kind.is_some() {
                watch.insert(entry.handle);
            }
            let spell = if kind == Some(Kind::Scroll) {
                entry.spell()
            } else {
                (0, 0)
            };
            rows.push(Row {
                handle: entry.handle,
                parent: entry.parent,
                instance: entry.instance,
                available: entry.available,
                spell,
                kind,
                id: entry.template,
                rule,
            });
        }) else {
            return false;
        };
        self.local = snapshot.local;
        self.controller = controller;
        self.pending = Some(Candidates {
            #[cfg(feature = "fx-trace")]
            bags,
            rows,
            watch,
            bar: snapshot.bar,
            complete: snapshot.complete,
        });
        self.observe(true, |items| ui::wares(w, live.frame, items));
        true
    }
    fn observe(
        &mut self,
        fresh: bool,
        read: impl FnOnce(&HashSet<Handle>) -> Option<Vec<(Handle, bool)>>,
    ) {
        let Some(candidates) = self.pending.take() else {
            return;
        };
        self.epoch = ui::wares_epoch();
        let changes = if candidates.watch.is_empty() {
            Some(Vec::new())
        } else {
            read(&candidates.watch)
        };
        let available = changes.is_some();
        if fresh || available {
            self.mark(
                &candidates.rows,
                changes.unwrap_or_default(),
                candidates.complete,
            );
            self.rank(
                &candidates.rows,
                &candidates.bar,
                candidates.complete && available,
            );
            #[cfg(feature = "fx-trace")]
            {
                self.publication = Some(Publication {
                    rows: candidates.rows.len(),
                    bags: candidates.bags,
                    hotbar: candidates.bar.len(),
                    complete: candidates.complete,
                    wares: available,
                    marked: self.marks.len(),
                });
            }
        }
        if !available {
            // Only owned values survive a busy UI callback. Any inventory
            // change replaces them before a Wares flag can be applied.
            self.pending = Some(candidates);
        }
    }
    fn mark(&mut self, rows: &[Row], changes: Vec<(Handle, bool)>, complete: bool) {
        if self.marks.is_empty() && changes.is_empty() {
            return;
        }
        let instances = rows
            .iter()
            .map(|r| (r.handle, r.instance.as_str()))
            .collect::<HashMap<_, _>>();
        // The UI need not republish a Wares flag when a missing bag returns.
        // Retain that observation only while the instance still matches.
        self.marks.retain(|h, instance| match instances.get(h) {
            Some(&id) if !id.is_empty() => id == instance,
            _ => !complete,
        });
        for (h, marked) in changes {
            let Some(&id) = instances.get(&h) else {
                continue;
            };
            if id.is_empty() {
                // An unidentified bag may provisionally hide its children.
                // It cannot clear a mark on a previously identified bag.
                if marked {
                    self.marks.entry(h).or_default();
                } else if self.marks.get(&h).is_some_and(String::is_empty) {
                    self.marks.remove(&h);
                }
            } else if marked {
                self.marks.insert(h, id.to_owned());
            } else {
                self.marks.remove(&h);
            }
        }
    }
    /// Rows are breadth-first by bag, then ordered by inventory slot.
    /// Therefore a parent mark has already propagated before its children.
    fn rank(&mut self, rows: &[Row], bar: &[Handle], complete: bool) {
        let mut hidden: HashSet<Handle> = self.marks.keys().copied().collect();
        let mut by_id = HashMap::new();
        let mut by_template = HashMap::new();
        let mut present = HashSet::new();
        let check_history = complete && !self.recent.is_empty();
        for (i, row) in rows.iter().enumerate() {
            if hidden.contains(&row.parent) {
                hidden.insert(row.handle);
            }
            if !row.available {
                continue;
            }
            // Policy can hide an item that is still in stock.
            if check_history {
                present.insert(&row.id);
            }
            if row.kind.is_some() && !hidden.contains(&row.handle) {
                by_id.insert(row.handle, i);
                by_template.entry(&row.id).or_insert(i);
            }
        }
        if check_history {
            self.recent.retain(|id| present.contains(id));
        }
        let candidates = self
            .recent
            .iter()
            .filter_map(|r| by_template.get(r).copied())
            .chain(bar.iter().filter_map(|h| by_id.get(h).copied()))
            .chain((0..rows.len()).filter(|&i| by_id.contains_key(&rows[i].handle)));
        let mut selected = Vec::<Selection>::new();
        for i in candidates {
            let row = &rows[i];
            let Some(kind) = row.kind else { continue };
            if selected.iter().any(|s| s.root == row.id) {
                continue;
            }
            let (school, level) = if kind == Kind::Scroll {
                row.spell
            } else {
                (0, 0)
            };
            let effect = effect(&row.id, kind, &row.rule, school);
            selected.push(Selection {
                source: row.handle,
                instance: row.instance.clone(),
                root: row.id.clone(),
                kind,
                rule: row.rule.clone(),
                effect,
                level,
            });
            if selected.len() == 4 {
                break;
            }
        }
        self.selected = selected;
    }
}

struct Cast {
    owner: Handle,
    identity: Option<Identity>,
    seen: u64,
    token: [u8; 16],
    source: Handle,
    root: String,
}
#[derive(Default)]
pub(super) struct Bags {
    ids: Option<Ids>,
    rules: Arc<Rules>,
    world: u64,
    owners: HashMap<Handle, Owner>,
    active: HashSet<Handle>,
    casts: HashMap<Handle, Cast>,
    snapshots: u64,
    uses: u64,
}
impl Bags {
    // A package publication changes classification, eligibility and effects
    // even when no inventory row moved. Keep instance history and Wares marks.
    fn bind_rules(&mut self, current: Arc<Rules>) {
        if Arc::ptr_eq(&self.rules, &current) {
            return;
        }
        self.rules = current;
        for owner in self.owners.values_mut() {
            owner.pending = None;
            owner.selected.clear();
            owner.dirty = true;
        }
    }

    fn confirm(&mut self, actor: Handle, key: String, identity: Option<Identity>) {
        let Some(s) = self.owners.get_mut(&actor) else {
            return;
        };
        if !uuid(&key) {
            return;
        }
        let recent = if identity == s.identity {
            s.dirty = true;
            &mut s.recent
        } else if let Some(saved) = &mut s.suspended
            && identity == Some(saved.identity)
        {
            &mut saved.recent
        } else {
            return;
        };
        recent.retain(|v| v != &key);
        recent.push_front(key);
        recent.truncate(128);
        self.uses += 1;
    }
    fn bind_world(&mut self, world: u64) {
        if self.world != world {
            *self = Self {
                world,
                ..Self::default()
            }
        }
    }
    fn observe_owners(&mut self, live: &Live) {
        self.active.clear();
        self.active.extend(
            live.subjects
                .values()
                .filter(|s| s.current(live.frame) && s.belt && !s.natural)
                .map(|s| s.owner),
        );
        self.active
            .extend(self.casts.values().map(|cast| cast.owner));
        self.owners.retain(|h, o| {
            if self.active.contains(h) {
                return true;
            }
            // A hidden owner can still have a pending Wares result. Keep the
            // snapshot for revalidation on return. Never visit it while hidden.
            if o.pending.is_some() {
                return true;
            }
            o.bind(None);
            o.suspended
                .as_ref()
                .is_some_and(|saved| !saved.recent.is_empty() || !saved.marks.is_empty())
        });
    }
    fn finish(&mut self, h: Handle, success: bool, token: Option<[u8; 16]>) {
        if let Some(active) = self.casts.get(&h)
            && token.is_none_or(|id| id == active.token)
            && let Some(active) = self.casts.remove(&h)
            && success
        {
            self.confirm(active.owner, active.root, active.identity);
        }
    }
    pub fn tick(&mut self, w: World, live: &Live) {
        self.bind_world(live.world_generation);
        self.bind_rules(rules::snapshot());
        let ids = *self.ids.get_or_insert_with(|| Ids::bind(w));
        let epoch = ui::wares_epoch();
        self.observe_owners(live);
        for (&h, o) in &mut self.owners {
            if !self.active.contains(&h) {
                continue;
            }
            o.bind(Ids::owner_identity(w, h, &live.types));
            if !o.dirty {
                o.dirty = (o.pending.is_none() && o.epoch != epoch)
                    || o.events.changed(w, ids, &live.types);
            }
        }
        ids.uses(
            w,
            &live.types,
            !self.owners.is_empty(),
            |event| match event {
                Use::Consumed { actor, template } => {
                    if self.active.contains(&actor)
                        && let Some(account) = self.owners.get(&actor)
                    {
                        self.confirm(actor, template, account.identity);
                    } else if let Some(identity) = Ids::owner_identity(w, actor, &live.types) {
                        self.confirm(actor, template, Some(identity));
                    }
                }
                Use::Casting {
                    id,
                    owner,
                    source,
                    token,
                } => {
                    let Some(account) = self
                        .owners
                        .get(&owner)
                        .filter(|_| self.active.contains(&owner))
                    else {
                        self.casts.remove(&id);
                        return;
                    };
                    if let Some(active) = self.casts.get_mut(&id)
                        && active.token == token
                        && active.owner == owner
                        && active.source == source
                    {
                        active.seen = live.frame;
                        return;
                    }
                    self.casts.remove(&id);
                    if let Some(root) = ids.cast_root(w, source, &live.types) {
                        self.casts.insert(
                            id,
                            Cast {
                                owner,
                                identity: account.identity,
                                source,
                                seen: live.frame,
                                token,
                                root,
                            },
                        );
                    }
                }
                Use::Finished { id, success, token } => self.finish(id, success, token),
            },
        );
        self.casts.retain(|_, c| c.seen >= live.frame);
        if live.frame.is_multiple_of(360) {
            crate::log(format!(
                "Belt frame={} owners={} snapshots={} uses={}",
                live.frame,
                self.owners.len(),
                self.snapshots,
                self.uses
            ))
        }
    }
    pub fn items(&mut self, w: World, live: &Live, actor: &Subject) -> &[Selection] {
        let Some(ids) = self.ids else { return &[] };
        if !valid(actor.owner) || !ids.supports(w, &live.types) {
            return &[];
        }
        let o = self.owners.entry(actor.owner).or_insert_with(|| Owner {
            identity: Ids::owner_identity(w, actor.owner, &live.types),
            dirty: true,
            ..Owner::default()
        });
        let controller = ui::controller_active();
        #[cfg(feature = "fx-trace")]
        let previous = o.publication;
        if o.dirty || (o.local && o.controller != controller) {
            if !o.select(w, live, actor, ids, controller, &self.rules) {
                o.dirty = true;
                return &[];
            }
            o.dirty = false;
            self.snapshots += 1;
        } else if o.pending.is_some() && o.visit != live.frame {
            o.observe(false, |items| ui::wares(w, live.frame, items));
        }
        #[cfg(feature = "fx-trace")]
        if let Some(p) = o.publication
            && previous != Some(p)
        {
            crate::log(format!(
                "Inventory world={} frame={} owner={:x} rows={} bags={} hotbar={} complete={} wares={} marked={}",
                live.world_generation,
                live.frame,
                actor.owner,
                p.rows,
                p.bags,
                p.hotbar,
                p.complete,
                p.wares,
                p.marked
            ));
        }
        o.visit = live.frame;
        &o.selected
    }
}
pub(super) fn effect(root: &str, kind: Kind, rule: &Rule, school: usize) -> String {
    let key = if kind == Kind::Scroll && root == "c1c3e4fb-d68c-4e10-afdc-d4550238d50e" {
        9
    } else {
        school
    };
    match rule.effect.as_deref() {
        Some("" | "none") => String::new(),
        None | Some("auto") => EFFECTS.get(key).copied().unwrap_or_default().to_owned(),
        Some(value) => EFFECTS
            .iter()
            .find(|s| s.strip_prefix("VE_ScrollHalo_") == Some(value))
            .copied()
            .unwrap_or(value)
            .to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(h: Handle, key: &str) -> Row {
        Row {
            handle: h,
            parent: 0,
            instance: format!("instance-{h}"),
            available: true,
            spell: (0, 0),
            kind: Some(Kind::Potion),
            id: key.into(),
            rule: Rule::default(),
        }
    }
    fn ids(o: &Owner) -> Vec<&str> {
        o.selected.iter().map(|s| s.root.as_str()).collect()
    }

    #[test]
    fn clearing_wares_requires_the_bag_identity_before_exposing_descendants() {
        let mut owner = Owner::default();
        owner.recent.push_back("scroll".into());
        let mut rows = [
            Row {
                kind: None,
                ..row(4, "bag")
            },
            row(5, "potion"),
            Row {
                parent: 4,
                kind: None,
                ..row(6, "pouch")
            },
            Row {
                parent: 6,
                ..row(7, "scroll")
            },
        ];
        let bar = [7, 5];
        owner.mark(&rows, vec![(4, true)], true);
        let instance = std::mem::take(&mut rows[0].instance);
        owner.mark(&rows, vec![(4, false)], false);
        owner.rank(&rows, &bar, false);
        assert_eq!(ids(&owner), ["potion"]);
        rows[0].instance = instance;
        owner.mark(&rows, vec![], true);
        owner.rank(&rows, &bar, true);
        assert_eq!(ids(&owner), ["potion"]);
        owner.mark(&rows, vec![(4, false)], true);
        owner.rank(&rows, &bar, true);
        assert_eq!(ids(&owner), ["scroll", "potion"]);
    }

    #[test]
    fn a_rule_can_hide_a_recent_use_without_depleting_its_stack() {
        let mut owner = Owner::default();
        owner.recent.push_back("potion".into());
        let mut rows = [row(1, "scroll"), row(2, "potion")];
        rows[1].kind = None;
        rows[1].rule.show = Some(false);
        owner.rank(&rows, &[1, 2], true);
        assert_eq!(ids(&owner), ["scroll"]);
        rows[1].kind = Some(Kind::Potion);
        rows[1].rule.show = None;
        owner.rank(&rows, &[1, 2], true);
        assert_eq!(ids(&owner), ["potion", "scroll"]);
        rows[1].available = false;
        rows[1].kind = None;
        owner.rank(&rows, &[1, 2], true);
        assert_eq!(ids(&owner), ["scroll"]);
        assert!(owner.recent.is_empty());
        owner.rank(&[row(1, "scroll"), row(3, "potion")], &[1, 3], true);
        assert_eq!(ids(&owner), ["scroll", "potion"]);
    }

    #[test]
    fn moving_a_pouch_between_owners_rechecks_its_path_and_active_bar() {
        let mut from = Owner::default();
        let mut to = Owner::default();
        from.recent.push_back("scroll".into());
        let rows = [
            row(1, "first"),
            row(2, "second"),
            row(3, "third"),
            row(4, "fourth"),
            Row {
                kind: None,
                ..row(5, "pouch")
            },
            Row {
                parent: 5,
                ..row(6, "scroll")
            },
            Row {
                parent: 5,
                ..row(7, "second")
            },
        ];
        from.rank(&rows, &[7, 2, 7, 4], true);
        assert_eq!(ids(&from), ["scroll", "second", "fourth", "first"]);
        assert_eq!(from.selected[1].source, 7);
        from.mark(&rows, vec![(5, true)], true);
        from.rank(&rows, &[7, 2, 7, 4], true);
        assert_eq!(ids(&from), ["second", "fourth", "first", "third"]);
        assert_eq!(from.selected[0].source, 2);

        // The old bar still points into the departed pouch.
        from.mark(&rows[..4], vec![], true);
        from.rank(&rows[..4], &[7, 6], true);
        assert!(from.recent.is_empty() && from.marks.is_empty());
        assert_eq!(ids(&from), ["first", "second", "third", "fourth"]);
        to.rank(&rows[4..], &[7, 7, 6], true);
        assert_eq!(ids(&to), ["second", "scroll"]);
        to.rank(&rows[4..], &[6, 7], true);
        assert_eq!(ids(&to), ["scroll", "second"]);
    }

    #[test]
    fn a_new_rule_snapshot_invalidates_pending_wares_without_forgetting_history() {
        let mut bags = Bags::default();
        let mut owner = Owner::default();
        owner.rank(&[row(4, "saved")], &[], true);
        owner.pending = Some(Candidates {
            #[cfg(feature = "fx-trace")]
            bags: 0,
            rows: vec![row(5, "next")],
            watch: HashSet::from([5]),
            bar: vec![5],
            complete: true,
        });
        owner.recent.push_back("recent".into());
        owner.marks.insert(4, "instance-4".into());
        bags.owners.insert(11, owner);
        bags.bind_rules(bags.rules.clone());
        assert_eq!(ids(&bags.owners[&11]), ["saved"]);
        assert!(bags.owners[&11].pending.is_some());
        bags.bind_rules(Arc::default());
        let owner = bags.owners.get_mut(&11).unwrap();
        assert!(owner.dirty && owner.pending.is_none());
        owner.observe(false, |_| panic!("A stale Wares query ran"));
        assert!(owner.selected.is_empty());
        assert_eq!(owner.recent.front().unwrap(), "recent");
        assert_eq!(owner.marks[&4], "instance-4");
        owner.dirty = false;
        bags.bind_rules(bags.rules.clone());
        assert!(!bags.owners[&11].dirty);
    }

    #[test]
    fn a_rejected_callback_cannot_replace_a_pending_inventory_or_clear_the_owner() {
        let mut owner = Owner {
            identity: Some([8; 16]),
            local: true,
            controller: true,
            ..Owner::default()
        };
        owner.rank(&[row(4, "saved")], &[], true);
        owner.pending = Some(Candidates {
            #[cfg(feature = "fx-trace")]
            bags: 0,
            rows: vec![row(5, "next")],
            watch: HashSet::from([5]),
            bar: Vec::new(),
            complete: false,
        });
        let w = World::default();
        assert!(!owner.select(
            w,
            &Live::default(),
            &Subject::default(),
            Ids::bind(w),
            false,
            &Rules::default()
        ));
        assert_eq!(owner.identity, Some([8; 16]));
        assert!(owner.local && owner.controller);
        assert_eq!(ids(&owner), ["saved"]);
        assert_eq!(owner.pending.as_ref().unwrap().rows[0].handle, 5);
    }

    #[test]
    fn late_wares_read_reranks_only_the_current_inventory() {
        let batch = |source| Candidates {
            #[cfg(feature = "fx-trace")]
            bags: 1,
            rows: vec![
                Row {
                    kind: None,
                    ..row(1, "bag")
                },
                Row {
                    parent: 1,
                    ..row(source, "potion")
                },
                row(4, "scroll"),
            ],
            watch: HashSet::from([1, source, 4]),
            bar: vec![source],
            complete: true,
        };
        let mut owner = Owner {
            pending: Some(batch(2)),
            ..Owner::default()
        };
        owner.recent.push_back("consumed".into());
        owner.observe(true, |_| None);
        assert_eq!(ids(&owner), ["potion", "scroll"]);
        assert_eq!(owner.selected[0].source, 2);
        for _ in 0..120 {
            owner.observe(false, |_| None);
            assert_eq!(owner.pending.as_ref().unwrap().rows.len(), 3);
            assert_eq!(owner.selected[0].source, 2);
            assert_eq!(owner.recent.len(), 1);
        }
        owner.pending = Some(batch(3));
        owner.observe(true, |_| None);
        assert_eq!(owner.selected[0].source, 3);
        owner.observe(false, |items| {
            assert!(!items.contains(&2));
            assert!(items.contains(&3));
            Some(vec![(1, true)])
        });
        assert!(owner.pending.is_none());
        assert!(owner.recent.is_empty());
        assert_eq!(ids(&owner), ["scroll"]);
        owner.observe(false, |_| panic!("repeated completed request"));
    }

    #[test]
    fn an_unpublished_uuid_does_not_overwrite_a_known_wares_owner() {
        let mut owner = Owner::default();
        let mut rows = [row(7, "bag")];
        let original = rows[0].instance.clone();
        owner.mark(&rows, vec![(7, true)], true);
        rows[0].instance.clear();
        owner.mark(&rows, vec![(7, true)], false);
        assert_eq!(owner.marks[&7], original);
        rows[0].instance = original.clone();
        owner.mark(&rows, vec![], true);
        assert_eq!(owner.marks[&7], original);
        rows[0].instance = "replacement".into();
        owner.mark(&rows, vec![], true);
        assert!(owner.marks.is_empty());
    }

    #[test]
    fn recent_then_bar_then_inventory_and_wares() {
        let mut owner = Owner::default();
        owner
            .recent
            .extend(["missing".into(), "z".into(), "child".into()]);
        let rows = [
            row(1, "a"),
            row(2, "b"),
            row(3, "c"),
            row(4, "d"),
            row(5, "z"),
            row(6, "b"),
            Row {
                kind: None,
                ..row(7, "marked bag")
            },
            Row {
                parent: 7,
                kind: None,
                ..row(8, "nested bag")
            },
            Row {
                parent: 8,
                ..row(9, "child")
            },
        ];
        owner.mark(&rows, vec![(7, true)], true);
        owner.rank(&rows, &[9, 3, 6, 2], false);
        assert_eq!(ids(&owner), ["z", "c", "b", "a"]);
        assert_eq!(owner.recent.len(), 3);
        owner.rank(&rows, &[9, 3, 6, 2], true);
        assert_eq!(owner.recent.len(), 2);
        owner.marks.clear();
        owner.rank(&rows, &[3, 2], true);
        assert_eq!(ids(&owner), ["z", "child", "c", "b"]);
        owner.rank(&rows[..4], &[], true);
        assert_eq!(ids(&owner), ["a", "b", "c", "d"]);
        assert!(owner.recent.is_empty());
    }
    #[test]
    fn a_partially_replicated_bag_keeps_its_wares_flag_until_replaced() {
        let mut owner = Owner::default();
        let mut rows = [
            Row {
                kind: None,
                ..row(4, "bag")
            },
            Row {
                parent: 4,
                ..row(5, "potion")
            },
        ];
        owner.mark(&rows, vec![(4, true)], true);
        owner.mark(&[], Vec::new(), false);
        owner.mark(&rows, Vec::new(), true);
        owner.rank(&rows, &[5], true);
        assert!(owner.selected.is_empty());
        rows[0].instance = "new-bag".into();
        owner.mark(&rows, Vec::new(), false);
        owner.rank(&rows, &[5], false);
        assert_eq!(ids(&owner), ["potion"]);
        owner.mark(&rows, vec![(4, true)], true);
        owner.mark(&[], Vec::new(), true);
        assert!(owner.marks.is_empty());
    }

    #[test]
    fn a_partial_publication_keeps_priority_without_displaying_a_disputed_item() {
        let mut owner = Owner::default();
        let mut rows = [
            Row {
                kind: None,
                ..row(4, "pouch")
            },
            Row {
                parent: 4,
                ..row(5, "scroll")
            },
            row(6, "potion"),
        ];
        owner.recent.push_back("scroll".to_string());
        owner.mark(&rows, vec![(4, true)], true);
        owner.rank(&rows, &[6, 5], true);
        assert_eq!(ids(&owner), ["potion"]);
        // A disputed path is absent from the provider's provisional rows.
        owner.mark(&rows[2..], Vec::new(), false);
        owner.rank(&rows[2..], &[5, 6], false);
        assert_eq!(ids(&owner), ["potion"]);
        assert!(owner.marks.contains_key(&4));
        assert_eq!(owner.recent.front().map(String::as_str), Some("scroll"));
        // Unmarking the bag cannot publish a malformed child stack.
        let kind = rows[1].kind.take();
        owner.mark(&rows, vec![(4, false)], false);
        owner.rank(&rows, &[5, 6], false);
        assert_eq!(ids(&owner), ["potion"]);
        rows[1].kind = kind;
        owner.rank(&rows, &[6, 5], true);
        assert_eq!(ids(&owner), ["scroll", "potion"]);
        // Confirmed empty now ends the history of this root.
        rows[1].kind = None;
        rows[1].available = false;
        owner.rank(&rows, &[6, 5], true);
        assert_eq!(ids(&owner), ["potion"]);
        assert!(owner.recent.is_empty());
    }
    #[test]
    fn automatic_and_explicit_effects() {
        let mut owner = Owner::default();
        let mut scroll = row(1, "scroll");
        scroll.kind = Some(Kind::Scroll);
        for (idx, expected) in EFFECTS.iter().enumerate().take(9) {
            scroll.spell = (idx, 2);
            owner.rank(std::slice::from_ref(&scroll), &[], true);
            assert_eq!(owner.selected[0].effect, *expected);
        }
        scroll.id = "c1c3e4fb-d68c-4e10-afdc-d4550238d50e".into();
        for (input, expected) in [
            (None, EFFECTS[9]),
            (Some("none"), ""),
            (Some("Evocation"), EFFECTS[5]),
            (Some("MYMOD_Emitter"), "MYMOD_Emitter"),
        ] {
            scroll.rule.effect = input.map(str::to_owned);
            scroll.spell = (2, 2);
            owner.rank(std::slice::from_ref(&scroll), &[], true);
            assert_eq!(owner.selected[0].effect, expected);
        }
        owner.rank(&[], &[], true);
        assert!(owner.selected.is_empty());
    }

    #[test]
    fn same_template_replacement_changes_the_binding_without_inheriting_wares() {
        let mut owner = Owner::default();
        let mut items = [row(5, "potion"), row(9, "potion")];
        owner.rank(&items, &[5], true);
        let first = owner.selected[0].clone();
        owner.rank(&items, &[9], true);
        assert_eq!(owner.selected.len(), 1);
        assert_eq!(owner.selected[0].source, 9);
        assert_ne!(first, owner.selected[0]);
        owner.mark(&items, vec![(5, true)], true);
        owner.rank(&items, &[5], true);
        assert_eq!(owner.selected[0].source, 9);
        items[0].instance = "replacement".into();
        owner.mark(&items, Vec::new(), true);
        owner.rank(&items, &[5], true);
        assert_eq!(owner.selected[0].source, 5);
        assert_ne!(owner.selected[0], first);
        items[0].kind = None;
        owner.rank(&items, &[5], true);
        assert_eq!(owner.selected[0].source, 9);
    }

    #[test]
    fn only_the_same_owner_recovers_history_after_partial_publication() {
        let original = Some([1; 16]);
        let replacement = Some([2; 16]);
        let mut owner = Owner {
            identity: original,
            visit: 123,
            ..Owner::default()
        };
        owner.recent.push_back("scroll".into());
        owner.marks.insert(99, "item".into());
        owner.bind(original);
        assert!(!owner.dirty);
        owner.bind(None);
        assert!(owner.dirty && owner.recent.is_empty() && owner.marks.is_empty());
        owner.recent.push_back("provisional".into());
        owner.bind(None);
        assert!(owner.suspended.is_some());
        owner.bind(original);
        assert_eq!(owner.visit, 123);
        assert_eq!(owner.recent, ["scroll"]);
        assert_eq!(owner.marks[&99], "item");
        owner.bind(None);
        owner.bind(replacement);
        assert!(owner.suspended.is_none() && owner.recent.is_empty() && owner.marks.is_empty());
        owner.recent.push_back("potion".into());
        owner.bind(original);
        assert!(owner.recent.is_empty());
    }

    #[test]
    fn an_absent_view_does_not_age_out_pending_inventory_or_confirmed_history() {
        let mut live = Live {
            frame: 50_000,
            ..Default::default()
        };
        let mut bags = Bags::default();
        let mut owner = Owner {
            identity: Some([7; 16]),
            ..Default::default()
        };
        owner.recent.push_back("scroll".into());
        bags.owners.insert(1, owner);
        bags.owners.insert(
            2,
            Owner {
                pending: Some(Candidates {
                    #[cfg(feature = "fx-trace")]
                    bags: 0,
                    rows: vec![],
                    bar: vec![],
                    complete: true,
                    watch: HashSet::from([5]),
                }),
                ..Default::default()
            },
        );
        bags.owners.insert(3, Owner::default());
        bags.observe_owners(&live);
        assert!(bags.active.is_empty());
        assert!(!bags.owners.contains_key(&3));
        assert_eq!(
            bags.owners[&1].suspended.as_ref().unwrap().recent,
            ["scroll"]
        );
        assert!(bags.owners[&2].pending.as_ref().unwrap().watch.contains(&5));
        live.subjects.insert(
            8,
            Subject {
                owner: 1,
                belt: true,
                last: live.frame,
                ..Default::default()
            },
        );
        bags.observe_owners(&live);
        assert_eq!(bags.active, HashSet::from([1]));
        bags.owners.get_mut(&1).unwrap().bind(Some([7; 16]));
        assert_eq!(bags.owners[&1].recent, ["scroll"]);
        bags.bind_world(2);
        assert!(bags.owners.is_empty());
    }

    #[test]
    fn spell_completion_is_scoped_to_its_confirmed_owner_and_world() {
        let original = Some([1; 16]);
        let replacement = Some([2; 16]);
        let make = || Cast {
            owner: 1,
            identity: original,
            source: 4,
            seen: 1,
            token: [9; 16],
            root: "c1c3e4fb-d68c-4e10-afdc-d4550238d50e".into(),
        };
        let mut bags = Bags::default();
        bags.bind_world(3);
        for (h, identity) in [(1, original), (2, replacement)] {
            bags.owners.insert(
                h,
                Owner {
                    identity,
                    ..Owner::default()
                },
            );
        }
        bags.casts.insert(5, make());
        bags.owners.get_mut(&1).unwrap().bind(None);
        bags.finish(5, true, Some([9; 16]));
        assert!(bags.owners[&1].recent.is_empty());
        bags.owners.get_mut(&1).unwrap().bind(original);
        assert_eq!(bags.owners[&1].recent.len(), 1);
        assert!(bags.owners[&2].recent.is_empty());
        bags.casts.insert(5, make());
        bags.owners.get_mut(&1).unwrap().bind(replacement);
        bags.finish(5, true, Some([9; 16]));
        assert!(bags.owners[&1].recent.is_empty());
        assert_eq!(bags.uses, 1);
        bags.owners.get_mut(&1).unwrap().bind(None);
        bags.casts.insert(5, make());
        bags.bind_world(4);
        assert!(bags.owners.is_empty() && bags.casts.is_empty());
    }

    #[test]
    fn cast_replacement_and_world_change_do_not_replay_use() {
        let mut bags = Bags::default();
        bags.bind_world(3);
        bags.owners.insert(1, Owner::default());
        let cast = || Cast {
            identity: None,
            owner: 1,
            source: 4,
            seen: 1,
            token: [7; 16],
            root: "c1c3e4fb-d68c-4e10-afdc-d4550238d50e".into(),
        };
        bags.casts.insert(5, cast());
        bags.finish(5, true, Some([6; 16]));
        assert!(bags.casts.contains_key(&5));
        assert_eq!(bags.uses, 0);
        bags.finish(5, false, Some([7; 16]));
        assert_eq!(bags.uses, 0);
        bags.casts.insert(5, cast());
        bags.finish(5, true, Some([7; 16]));
        bags.finish(5, true, Some([7; 16]));
        assert_eq!(bags.uses, 1);
        bags.casts.insert(5, cast());
        bags.bind_world(4);
        bags.owners.insert(1, Owner::default());
        bags.finish(5, true, Some([7; 16]));
        assert!(bags.owners[&1].recent.is_empty());
        assert_eq!(bags.uses, 0);
    }
}
