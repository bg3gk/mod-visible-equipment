//! Copied inventory values and template queries for a single ECS callback.
#![allow(unsafe_op_in_unsafe_fn)]
use super::{ecs::ComponentState, *};
use crate::{
    runtime::{Live, Subject, Types},
    settings::uuid,
};
use std::collections::{HashMap, HashSet, VecDeque};
#[derive(Clone, Copy)]
pub(crate) struct Ids {
    data: Id,
    usage: Id,
    original: Id,
    stack: Id,
    control: Id,
    hotbar: Id,
    decks: Id,
    cast: Id,
    finished: Id,
}
impl Ids {
    pub(crate) fn bind(w: World) -> Self {
        let exact = |name: &str, size: usize| {
            let id = w.ty(name);
            if id != INVALID_ID && w.size(id) == size {
                id
            } else {
                INVALID_ID
            }
        };
        Self {
            data: exact("eoc::DataComponent", 12),
            usage: exact("eoc::UseComponent", 0x50),
            original: exact("eoc::templates::OriginalTemplateComponent", 8),
            stack: w.ty("eoc::inventory::StackComponent"),
            control: w.ty("eoc::ClientControlComponent"),
            hotbar: exact("eoc::hotbar::ContainerComponent", 0x48),
            decks: exact("eoc::hotbar::CurrentDecksComponent", 64),
            cast: exact("eoc::spell_cast::StateComponent", 0xc8),
            finished: exact("eoc::spell_cast::FinishedEventOneFrameComponent", 2),
        }
    }
}
pub(super) fn template(w: World, h: Handle, original: Id, types: &Types) -> Name {
    unsafe {
        for id in [original, types.template_id] {
            if let Some(name) = w.component::<Name>(h, id).as_ref()
                && name.id != u32::MAX
            {
                return *name;
            }
        }
        Name::default()
    }
}
#[repr(C)]
#[derive(Default)]
struct Text {
    ptr: usize,
    len: i32,
}
/// RPGStats and spell maps are keyed by FixedString's content hash, unlike
/// the template manager, which buckets by the interned string index.
unsafe fn named<T: Copy>(map: &Table<Name, T>, key: Name) -> Option<T> {
    if key.id == u32::MAX || !map.valid(1 << 20) || map.keys.count == 0 {
        return None;
    }
    let resolve: unsafe extern "system" fn(*const Name, *mut Text) -> usize =
        std::mem::transmute(at(build().resolve));
    let mut text = Text::default();
    resolve(&key, &mut text);
    if text.ptr < 0x10018 || !(1..2048).contains(&text.len) {
        return None;
    }
    let hash = field::<u32>(text.ptr - 0x18, 0);
    let mut index = *map.heads.data.add((hash % map.heads.capacity) as usize);
    for _ in 0..map.keys.count {
        if index < 0 || index as u32 >= map.keys.count {
            break;
        }
        let i = index as usize;
        if *map.keys.data.add(i) == key {
            return Some(*map.values.data.add(i));
        }
        index = *map.links.data.add(i);
    }
    None
}
unsafe fn stat_definition(key: Name) -> Option<(Array<usize>, usize, usize)> {
    let stats = field::<usize>(at(build().stats), 0);
    if stats == 0 {
        return None;
    }
    let objects = field::<Array<usize>>(stats, 0xc8);
    let mods = field::<Array<usize>>(stats, 0x68);
    if !objects.valid(1 << 20) || !mods.valid(1024) {
        return None;
    }
    let i = named(&field::<Table<Name, u32>>(stats, 0xd8), key)?;
    if i >= objects.count {
        return None;
    }
    let object = *objects.data.add(i as usize);
    if object == 0 || field::<Name>(object, 0x20) != key {
        return None;
    }
    let kind = field::<u32>(object, 0xe4);
    let modifier = *mods.view().get(kind as usize)?;

    (modifier != 0).then_some((objects, object, modifier))
}

unsafe fn lineage(key: Name) -> Option<Vec<String>> {
    let (objects, mut object, modifier) = stat_definition(key)?;
    if modifier == 0 || field::<Name>(modifier, 0x60).text() != "Object" {
        return None;
    }
    let mut out = Vec::new();
    for _ in 0..64 {
        let next = field::<u32>(object, 0xe0);
        if next >= objects.count {
            break;
        }
        object = *objects.data.add(next as usize);
        if object == 0 {
            break;
        }
        let name = field::<Name>(object, 0x20);
        if name == key {
            break;
        }
        let parent = name.text();
        if parent.is_empty() || out.contains(&parent) {
            break;
        }
        out.push(parent);
    }
    Some(out)
}
unsafe fn used_spell(root: Name) -> Option<Name> {
    let t = props::item_template(root);
    if t == 0 {
        return None;
    }
    let actions = field::<Array<usize>>(t, 0x298);
    if !actions.valid(1024) {
        return None;
    }
    actions
        .view()
        .iter()
        .copied()
        .find(|&a| a != 0 && field::<u8>(a, 0x28) == 12)
        .map(|a| field::<Name>(a, 0x30))
}
unsafe fn scroll(root: Name) -> Option<(usize, u8)> {
    let spell = used_spell(root)?;
    let mgr = field::<usize>(at(build().spells), 0);
    if mgr == 0 {
        return None;
    }
    let prototype = named(&field::<Table<Name, usize>>(mgr, 8), spell)?;
    if prototype == 0 || field::<Name>(prototype, 8) != spell {
        return None;
    }
    let school = field::<u8>(prototype, 12) as usize;
    Some((
        if school < 9 { school } else { 0 },
        field::<i32>(prototype, 0x3c).clamp(0, 9) as u8,
    ))
}
#[derive(Clone, Copy)]
#[repr(C)]
struct BarSlot {
    item: Handle,
    spell: [u8; 56],
    passive: Name,
    index: u32,
    fresh: u8,
    removed: u8,
}
#[derive(Clone, Copy)]
#[repr(C)]
struct Bar {
    deck: u8,
    controller: u8,
    slots: Array<BarSlot>,
    width: u8,
    height: u32,
    name: [u8; 24],
}
const _: () = assert!(size_of::<BarSlot>() == 0x50 && size_of::<Bar>() == 0x38);
fn local_panel(reserved: Option<u32>, controlled: bool) -> bool {
    controlled && reserved.is_some_and(|v| v >> 16 == 0)
}

unsafe fn hotbar(w: World, actor: &Subject, ids: Ids, controller: bool) -> Vec<Handle> {
    let mut ordered = Vec::new();
    let p = w.get(actor.owner, ids.hotbar);
    if actor.npc || p == 0 {
        return Vec::new();
    }
    let containers = field::<Table<Name, Array<Bar>>>(p, 0);
    if !containers.valid(128) {
        return Vec::new();
    }
    let active = field::<Name>(p, 64);
    let list = containers.find(active);
    let Some(bars) = list.as_ref().filter(|b| b.valid(256)) else {
        return Vec::new();
    };
    let decks = w.component::<Table<Name, i32>>(actor.owner, ids.decks);
    let deck = decks
        .as_ref()
        .filter(|d| d.valid(128))
        .and_then(|d| d.find(active).as_ref())
        .copied()
        .unwrap_or(-1);
    for b in bars.view() {
        let width = u32::from(b.width);
        let shown = if deck < 0 {
            controller || b.deck <= 2
        } else {
            b.deck as i32 == deck
        };
        if !shown || (b.controller != 0) != controller || width == 0 || !b.slots.valid(4096) {
            continue;
        }
        for s in b.slots.view() {
            if valid(s.item) && s.index <= 65535 && s.removed == 0 {
                ordered.push((s.index / width, b.deck, s.index % width, s.item));
            }
        }
    }
    ordered.sort_unstable();
    ordered.into_iter().map(|x| x.3).collect()
}

// A missing owner component proves an ordinary item. A published owner
// with no usable primary inventory can still acquire its nested contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Branch {
    Unknown,
    Leaf,
    Bag(Handle),
}

impl Branch {
    fn read(w: World, h: Handle, t: &Types) -> Self {
        // Ids::supports checked the owner layout for this world.
        unsafe { Self::sample(w.component_state(h, t.owner)) }
    }
    unsafe fn sample(state: Option<ComponentState>) -> Self {
        match state {
            Some(ComponentState::Absent) => Self::Leaf,
            Some(ComponentState::Present(p)) => {
                let primary = (*(p as *const Inventory)).primary;
                if valid(primary) {
                    Self::Bag(primary)
                } else {
                    Self::Unknown
                }
            }
            _ => Self::Unknown,
        }
    }
    fn bag(self) -> Option<Handle> {
        if let Self::Bag(h) = self {
            Some(h)
        } else {
            None
        }
    }
}

fn quantity(w: World, h: Handle, ids: Ids) -> Option<bool> {
    let state = w.component_state(h, ids.stack);
    if matches!(state, Some(ComponentState::Present(_))) && w.size(ids.stack) != 32 {
        return None;
    }
    unsafe { stack_quantity(state) }
}

// A later publication may repair the indirect array without changing the
// item handle. Unreadable entries cannot prove depletion or availability.
unsafe fn stack_quantity(state: Option<ComponentState>) -> Option<bool> {
    match state? {
        ComponentState::Absent => Some(true),
        ComponentState::Expired => None,
        ComponentState::Present(p) => {
            let entries = field::<Array<[u32; 2]>>(p, 16);
            entries
                .valid(4096)
                .then(|| entries.view().iter().any(|e| e[1] != 0))
        }
    }
}

struct ItemData {
    pub grams: i32,
    pub stat: Name,
    pub instance: String,
    pub stocked: Option<bool>,
}
impl Ids {
    fn item(self, w: World, h: Handle, t: &Types) -> ItemData {
        unsafe {
            let data = w.get(h, self.data);
            let stat = if data == 0 {
                Name::default()
            } else {
                field::<Name>(data, 4)
            };
            let instance = w
                .component::<Guid>(h, t.uuid)
                .as_ref()
                .filter(|g| **g != Guid::default())
                .map(Guid::text)
                .unwrap_or_default();
            ItemData {
                grams: field(data, 0),
                stat,
                instance,
                stocked: quantity(w, h, self),
            }
        }
    }
    fn usage_kind(self, w: World, h: Handle) -> u8 {
        unsafe { field(w.get(h, self.usage), 0x18) }
    }
    fn casts(self, w: World, mut visit: impl FnMut(Handle, Handle, Handle, Guid)) {
        w.each(self.cast, |h, p| unsafe {
            visit(h, field(p, 8), field(p, 0x90), field(p, 0xa0))
        });
    }
    fn finished(self, w: World, mut visit: impl FnMut(Handle, bool, Option<Guid>)) {
        w.each(self.finished, |h, p| unsafe {
            let cast = w.get(h, self.cast);
            visit(
                h,
                field::<u8>(p, 0) == 0,
                (cast != 0).then(|| field(cast, 0xa0)),
            );
        });
    }
}
fn slots(w: World, bag: Handle, t: &Types) -> Option<Vec<(u16, Handle)>> {
    unsafe {
        let contents = w
            .component::<Container>(bag, t.container)
            .as_ref()
            .filter(|c| c.valid(8192))?;
        let slots = contents
            .keys
            .view()
            .iter()
            .enumerate()
            .map(|(i, &slot)| (slot, (*contents.values.data.add(i)).item))
            .collect();
        Some(slots)
    }
}

// Dirty flags cover ordinary edits. A row published before its indirect
// fields become readable also needs a transition from missing to present.
enum Pending {
    Primary(Handle),
    Nested(Handle),
    Quantity(Handle),
    Contents(Handle),
    Instance(Handle),
    Stat(Handle, Name),
    Template(Handle, Name),
}

impl Pending {
    fn published(&self, w: World, ids: Ids, t: &Types) -> bool {
        unsafe {
            match *self {
                Self::Primary(h) => Branch::read(w, h, t).bag().is_some(),
                Self::Nested(h) => Branch::read(w, h, t) != Branch::Unknown,
                Self::Quantity(h) => quantity(w, h, ids).is_some(),
                Self::Contents(h) => w
                    .component::<Container>(h, t.container)
                    .as_ref()
                    .is_some_and(|c| c.valid(8192)),
                Self::Instance(h) => w
                    .component::<Guid>(h, t.uuid)
                    .as_ref()
                    .is_some_and(|g| *g != Guid::default()),
                Self::Stat(h, previous) => {
                    let data = w.get(h, ids.data);
                    data != 0 && field::<Name>(data, 4) != previous
                }
                Self::Template(h, previous) => template(w, h, ids.original, t) != previous,
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Subscription {
    events: Events,
    pending: Vec<Pending>,
}
impl Subscription {
    pub fn changed(&mut self, w: World, ids: Ids, t: &Types) -> bool {
        self.events.changed(w) || self.pending.iter().any(|p| p.published(w, ids, t))
    }
}

// The game catalog is read on the dispatch thread. A visitor can move its
// strings out of an entry, but cannot retain or send its catalog access.
struct Lookup {
    root: Name,
    stats: Name,
    _local: std::marker::PhantomData<std::rc::Rc<()>>,
}

pub(crate) struct Entry<'a> {
    pub handle: Handle,
    pub parent: Handle,
    pub nested: bool,
    pub template: String,
    pub instance: String,
    pub stat: String,
    pub grams: i32,
    pub available: bool,
    pub usage: u8,
    lookup: &'a Lookup,
}
impl Entry<'_> {
    pub fn parents(&self) -> Option<Vec<String>> {
        unsafe { lineage(self.lookup.stats) }
    }
    pub fn spell(&self) -> (usize, u8) {
        unsafe { scroll(self.lookup.root).unwrap_or_default() }
    }
}

pub(crate) struct Snapshot {
    pub bar: Vec<Handle>,
    pub local: bool,
    pub complete: bool,
}

// Resolve the complete set of observed paths before publishing a single
// candidate. A later edge can invalidate an earlier path and its descendants.
#[derive(Debug, PartialEq, Eq)]
struct Link {
    item: Handle,
    parent: Handle,
    nested: bool,
}

#[derive(Default)]
struct Walk {
    links: Vec<Link>,
    complete: bool,
}

fn walk(
    root: Option<Handle>,
    mut contents: impl FnMut(Handle) -> Option<Vec<(u16, Handle)>>,
    mut branch: impl FnMut(Handle) -> Branch,
) -> Walk {
    let Some(root) = root.filter(|&h| valid(h)) else {
        return Walk::default();
    };
    let mut queue = VecDeque::from([(root, 0)]);
    let mut bags = HashMap::new();
    let mut items = HashSet::new();
    let mut ambiguous = HashSet::new();
    let mut links = Vec::new();
    let mut complete = true;
    'bags: while let Some((bag, parent)) = queue.pop_front() {
        if let Some(previous) = bags.insert(bag, parent) {
            if valid(previous) {
                ambiguous.insert(previous);
            }
            ambiguous.insert(parent);
            continue;
        }
        if bags.len() > 512 {
            complete = false;
            break;
        }
        let Some(mut slots) = contents(bag) else {
            complete = false;
            continue;
        };
        slots.sort_unstable();
        let mut previous = None;
        for (slot, item) in slots {
            // Neither value can win an ambiguous slot, including a valid
            // item next to an empty edge.
            if let Some((key, other)) = previous.replace((slot, item))
                && slot == key
            {
                ambiguous.insert(item);
                ambiguous.insert(other);
            }
            if !valid(item) {
                complete = false;
                continue;
            }
            if !items.insert(item) {
                ambiguous.insert(item);
                continue;
            }
            if items.len() > 16384 {
                complete = false;
                break 'bags;
            }
            let membership = branch(item);
            match membership {
                Branch::Bag(child) => queue.push_back((child, item)),
                Branch::Leaf => {}
                Branch::Unknown => {
                    complete = false;
                    continue;
                }
            }
            links.push(Link {
                item,
                parent,
                nested: matches!(membership, Branch::Bag(_)),
            });
        }
    }
    if !ambiguous.is_empty() {
        complete = false;
        // Parents always precede their contents, so one pass excludes
        // every descendant even if a late bag exposed the duplicate.
        links.retain(|row| {
            if valid(row.parent) && ambiguous.contains(&row.parent) {
                ambiguous.insert(row.item);
            }
            !ambiguous.contains(&row.item)
        });
    }
    Walk { links, complete }
}

pub(crate) enum Use {
    Consumed {
        actor: Handle,
        template: String,
    },
    Casting {
        id: Handle,
        owner: Handle,
        source: Handle,
        token: [u8; 16],
    },
    Finished {
        id: Handle,
        success: bool,
        token: Option<[u8; 16]>,
    },
}
impl Ids {
    /// Read the inventory owner's identity from this equipment phase.
    /// Cached subjects for its different views can belong to earlier frames.
    pub fn owner_identity(w: World, owner: Handle, t: &Types) -> Option<[u8; 16]> {
        if !valid(owner) || w.size(t.uuid) < size_of::<Guid>() {
            return None;
        }
        unsafe { w.component::<Guid>(owner, t.uuid).as_ref() }
            .filter(|g| **g != Guid::default())
            .map(|g| g.data)
    }
    pub fn supports(self, w: World, t: &Types) -> bool {
        self.data != INVALID_ID
            && w.size(t.owner) == size_of::<Inventory>()
            && w.size(t.container) == size_of::<Container>()
    }
    pub fn visit(
        self,
        w: World,
        live: &Live,
        actor: &Subject,
        watch: &mut Subscription,
        controller: bool,
        mut inspect: impl for<'item> FnMut(Entry<'item>),
    ) -> Option<Snapshot> {
        if !session::completed(w, Step::Equipment) {
            return None;
        }
        let t = &live.types;
        let mut subscriptions = Events::default();
        let mut pending = Vec::new();
        let columns = [
            t.owner,
            t.container,
            t.uuid,
            self.stack,
            self.data,
            self.original,
            self.usage,
            self.hotbar,
            self.decks,
            self.control,
            t.reserved,
            t.template_id,
        ];
        subscriptions.add(w, actor.owner, &columns);
        let mut observed = Vec::new();
        let root = Branch::read(w, actor.owner, t).bag();
        if root.is_none() {
            pending.push(Pending::Primary(actor.owner));
        }
        let Walk { links, complete } = walk(
            root,
            |bag| {
                let contents = slots(w, bag, t);
                observed.push((bag, contents.is_some()));
                contents
            },
            |handle| {
                subscriptions.add(w, handle, &columns);
                let branch = Branch::read(w, handle, t);
                if branch == Branch::Unknown {
                    pending.push(Pending::Nested(handle));
                }
                branch
            },
        );
        for Link {
            item: handle,
            parent,
            nested,
        } in links
        {
            let root = template(w, handle, self.original, t);
            let template = root.text().to_ascii_lowercase();
            let data = self.item(w, handle, t);
            let stat = data.stat.text();
            if !uuid(&template) {
                pending.push(Pending::Template(handle, root));
            }
            if !uuid(&data.instance) {
                pending.push(Pending::Instance(handle));
            }
            if stat.is_empty() {
                pending.push(Pending::Stat(handle, data.stat));
            }
            if data.stocked.is_none() {
                pending.push(Pending::Quantity(handle));
            }
            let available = data.stocked == Some(true) && !stat.is_empty();
            inspect(Entry {
                handle,
                parent,
                nested,
                template,
                instance: data.instance,
                stat,
                grams: data.grams,
                available,
                usage: self.usage_kind(w, handle),
                lookup: &Lookup {
                    root,
                    stats: data.stat,
                    _local: std::marker::PhantomData,
                },
            });
        }
        for (bag, published) in observed {
            subscriptions.add(w, bag, &columns);
            if !published {
                pending.push(Pending::Contents(bag));
            }
        }
        let local = !actor.npc
            && local_panel(
                unsafe {
                    w.component::<u32>(actor.owner, t.reserved)
                        .as_ref()
                        .copied()
                },
                w.get(actor.owner, self.control) != 0,
            );
        let bar = unsafe { hotbar(w, actor, self, local && controller) };
        if !session::completed(w, Step::Equipment) {
            return None;
        }
        *watch = Subscription {
            events: subscriptions,
            pending,
        };
        Some(Snapshot {
            local,
            bar,
            complete: complete && watch.pending.is_empty(),
        })
    }
    pub fn cast_root(self, w: World, source: Handle, t: &Types) -> Option<String> {
        let name = template(w, source, self.original, t);
        unsafe { used_spell(name) }?;
        Some(name.text().to_ascii_lowercase())
    }
    pub fn uses(self, w: World, t: &Types, active: bool, mut sink: impl FnMut(Use)) {
        for (actor, item) in ui::take_uses(w) {
            if active {
                sink(Use::Consumed {
                    actor,
                    template: template(w, item, self.original, t)
                        .text()
                        .to_ascii_lowercase(),
                });
            }
        }
        if !active || self.cast == INVALID_ID || self.finished == INVALID_ID {
            return;
        }
        self.casts(w, |id, owner, source, token| {
            if valid(source) {
                sink(Use::Casting {
                    id,
                    owner,
                    source,
                    token: token.data,
                })
            }
        });
        self.finished(w, |id, success, token| {
            sink(Use::Finished {
                id,
                success,
                token: token.map(|t| t.data),
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn panel_switch_requires_a_locally_controlled_owner() {
        assert!(local_panel(Some(0), true));
        assert!(local_panel(Some(1), true));
        assert!(!local_panel(Some(0x10000), true));
        assert!(!local_panel(Some(0xffff_0000), true));
        assert!(!local_panel(Some(0), false));
        assert!(!local_panel(None, true));
    }

    #[test]
    fn nested_walk_preserves_slot_order_and_rejects_partial_replication() {
        let contents = |h| match h {
            1 => Some(vec![(1, 12), (0, 11)]),
            2 => Some(vec![(0, 13), (1, 14)]),
            3 => Some(vec![(0, 15)]),
            _ => None,
        };
        let result = walk(Some(1), contents, |h| match h {
            11 => Branch::Bag(2),
            14 => Branch::Bag(3),
            _ => Branch::Leaf,
        });
        assert!(result.complete);
        assert_eq!(
            result
                .links
                .iter()
                .map(|r| (r.item, r.parent, r.nested))
                .collect::<Vec<_>>(),
            [
                (11, 0, true),
                (12, 0, false),
                (13, 11, false),
                (14, 11, true),
                (15, 14, false)
            ]
        );
        assert!(!walk(None, contents, |_| unreachable!()).complete);
        for missing in [Branch::Unknown, Branch::Bag(4), Branch::Bag(1)] {
            let result = walk(Some(1), contents, |h| {
                if h == 11 { missing } else { Branch::Leaf }
            });
            assert!(!result.complete);
            assert!(result.links.iter().any(|r| r.item == 12));
        }
        assert!(walk(Some(1), |_| Some(Vec::new()), |_| Branch::Leaf).complete);
    }

    #[test]
    fn conflicting_paths_cannot_bypass_a_wares_parent_or_reserve_a_slot() {
        let branch = |h| match h {
            11 => Branch::Bag(2),
            12 => Branch::Bag(3),
            13 => Branch::Bag(4),
            _ => Branch::Leaf,
        };
        let contents = |h| match h {
            1 => Some(vec![(0, 11), (1, 12), (2, 13), (3, 14)]),
            2 => Some(vec![(0, 14)]), // direct item also published inside bag 11
            3 => Some(vec![(0, 13), (1, 15)]), // bag 13 appears twice
            4 => Some(vec![(0, 16)]), // descendant of the ambiguous bag
            _ => None,
        };
        let result = walk(Some(1), contents, branch);
        assert!(!result.complete);
        assert_eq!(
            result.links.iter().map(|r| r.item).collect::<Vec<_>>(),
            [11, 12, 15]
        );
        let repaired = walk(
            Some(1),
            |h| match h {
                1 => Some(vec![(0, 11), (1, 12)]),
                _ => contents(h),
            },
            branch,
        );
        assert!(repaired.complete);
        assert_eq!(
            repaired
                .links
                .iter()
                .map(|r| (r.item, r.parent))
                .collect::<Vec<_>>(),
            [(11, 0), (12, 0), (14, 11), (13, 12), (15, 12), (16, 13)]
        );
        let duplicate = walk(
            Some(1),
            |_| Some(vec![(2, 16), (1, 17), (2, 18)]),
            |_| Branch::Leaf,
        );
        assert!(!duplicate.complete);
        assert_eq!(duplicate.links.len(), 1);
        assert_eq!(duplicate.links[0].item, 17);
        let shared = walk(Some(1), contents, |item| match item {
            11 | 12 => Branch::Bag(2),
            _ => Branch::Leaf,
        });
        assert!(!shared.complete);
        assert_eq!(
            shared.links.iter().map(|r| r.item).collect::<Vec<_>>(),
            [13]
        );
    }

    #[test]
    fn a_partial_stack_or_inventory_is_neither_missing_nor_empty() {
        #[repr(C)]
        struct Stack {
            _reserved: [u64; 2],
            entries: Array<[u32; 2]>,
        }
        let mut inventory = Inventory::default();
        let mut units = [[1, 0]];
        let mut stack = Stack {
            _reserved: [0; 2],
            entries: Array {
                data: units.as_mut_ptr(),
                count: 1,
                capacity: 0,
            },
        };
        let child = Some(ComponentState::Present(&raw const inventory as usize));
        let quantity = Some(ComponentState::Present(&raw const stack as usize));
        let absent = Some(ComponentState::Absent);
        unsafe {
            assert_eq!(Branch::sample(absent), Branch::Leaf);
            assert_eq!(stack_quantity(absent), Some(true));
            for unknown in [None, Some(ComponentState::Expired)] {
                assert_eq!(Branch::sample(unknown), Branch::Unknown);
                assert_eq!(stack_quantity(unknown), None);
            }
            assert_eq!(Branch::sample(child), Branch::Unknown);
            assert_eq!(stack_quantity(quantity), None);
            inventory.primary = 11;
            stack.entries.capacity = 1;
            std::hint::black_box((&inventory, &stack));
            assert_eq!(Branch::sample(child), Branch::Bag(11));
            assert_eq!(stack_quantity(quantity), Some(false));
            units[0][1] = 1;
            std::hint::black_box(&units);
            assert_eq!(stack_quantity(quantity), Some(true));
        }
    }
}
