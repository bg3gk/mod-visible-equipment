//! The client phase ordering is important. Visibility owns rows, equipment
//! owns sockets, and only VisualSystem has the final pose for this frame.
mod lifecycle;
use crate::{
    engine::{
        ActorSample, DrawState, Event, Handle, RowClaims, SlotVisual, Step, VisibilityEntry,
        VisibilityRows, World, register_client, weapons,
    },
    equipment, log,
    settings::*,
    ui,
    visibility::*,
};
use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU64,
    time::Instant,
};

pub(crate) use crate::engine::Types;
#[derive(Default, Debug, Clone)]
pub struct Subject {
    pub owner: Handle,
    pub uuid: String,
    pub scene: Scene,
    pub active: WeaponSet,
    pub modes: Modes,
    pub belt: bool,
    pub member: bool,
    pub npc: bool,
    pub natural: bool,
    pub last: u64,
}
impl Subject {
    pub(crate) fn current(&self, visibility: u64) -> bool {
        // Previews and cinematic roles are nominated and swept by their
        // respective providers. A visibility pass cannot expire their leases.
        self.last == visibility
            || matches!(
                self.scene.view,
                View::Inventory | View::Editor | View::Timeline | View::Direct
            )
    }
}
#[derive(Default)]
pub struct Live {
    pub world_generation: u64,
    pub types: Types,
    pub settings: Settings,
    pub revision: u64,
    pub(crate) services_revision: u64,
    pub campaign: String,
    #[cfg(feature = "fx-trace")]
    pub(crate) campaign_observation: Option<(u64, bool, bool, bool)>,
    pub subjects: HashMap<Handle, Subject>,
    pub owners: HashMap<String, Handle>,
    pub frame: u64,
    pub(crate) resources: crate::engine::EquipmentTypes,
    pub(crate) restorations: weapons::Restorations,
}

impl Live {
    fn finish_visibility(&mut self) {
        self.subjects.retain(|&actor, subject| {
            if subject.current(self.frame) {
                return true;
            }
            if subject.owner == actor && self.owners.get(&subject.uuid) == Some(&actor) {
                self.owners.remove(&subject.uuid);
            }
            false
        });
    }
    pub(crate) fn identify(&mut self, w: World, h: Handle) -> Subject {
        self.subject(h, self.types.sample(&w, h))
    }

    fn subject(&mut self, h: Handle, s: ActorSample<'_>) -> Subject {
        if let Some(old) = self.subjects.get(&h)
            && old.owner == s.owner
            && old.uuid != s.uuid
            && self.owners.get(&old.uuid) == Some(&s.owner)
        {
            self.owners.remove(&old.uuid);
        }
        if !s.uuid.is_empty() && self.owners.get(&s.uuid) != Some(&s.owner) {
            self.owners.insert(s.uuid.clone(), s.owner);
        }
        let preference = self.settings.get(&s.uuid);
        Subject {
            owner: s.owner,
            uuid: s.uuid,
            last: self.frame,
            modes: preference.modes,
            belt: preference.belt,
            natural: equipment::natural(s.profile),
            active: s.active,
            member: s.member,
            npc: s.npc,
            scene: Scene {
                view: s.view,
                normal_armour: s.normal_armour,
                preview_hides_weapons: s.preview_hides_weapons,
                ..Default::default()
            },
        }
    }
}
#[derive(Default)]
struct Record {
    writes: RowClaims,
    waiting: [Option<crate::engine::SlotPublication>; 4],
    owner: Handle,
    previous: [Handle; 4],
    visuals: [SlotVisual; 4],
    claims: Claims,
    visited: u64,
    stamp: Option<(u64, DrawState)>,
}
impl Record {
    fn owner(&mut self, owner: Handle) {
        if self.owner != owner {
            self.owner = owner;
            self.stamp = None;
            self.writes = RowClaims::default();
            self.waiting.fill(None);
            self.previous.fill(0);
        }
    }
    fn retire(&mut self) -> bool {
        self.stamp = None;
        self.claims.clear()
    }
    fn current_draw(&self, frame: u64, draw: DrawState) -> bool {
        self.visited == frame && self.stamp.is_some_and(|(_, sampled)| sampled == draw)
    }
}

/// Only actors without a native visibility table can own this observation.
/// End it before the first row callback or as soon as the shield goes away.
#[derive(Default)]
struct ShieldClaims {
    seen: bool,
    claims: Claims,
}
impl ShieldClaims {
    fn resolve(
        supplemental: &mut HashMap<Handle, Self>,
        primary: Option<&Record>,
        live: &Live,
        h: Handle,
        s: &Subject,
        slot: weapons::ShieldSlot,
    ) -> Option<Decision> {
        match slot {
            weapons::ShieldSlot::Table(slot, draw) => primary
                .filter(|record| record.current_draw(live.frame, draw))?
                .claims
                .shield(live, h, s, slot),
            weapons::ShieldSlot::Private { slot, refresh } => {
                if primary.is_some_and(|record| record.claims.active()) {
                    return None;
                }
                let entry = supplemental.entry(h).or_default();
                entry.seen = true;
                let mut slots = [Slot::default(); 4];
                slots[1] = slot;
                entry.claims.resolve(live, h, s, slots, refresh)
            }
        }
    }
    fn retain(&mut self) -> bool {
        std::mem::take(&mut self.seen) || !self.claims.clear()
    }
}

#[derive(Default)]
struct Client {
    live: Live,
    source: Option<NonZeroU64>,
    equipment: equipment::State,
    ui: ui::State,
    records: HashMap<Handle, Record>,
    supplemental: HashMap<Handle, ShieldClaims>,
    queued: HashSet<Handle>,
    modified: u64,
    applied: u64,
    ready: bool,
    disabled: bool,
    metrics: [Timing; 4],
    shield: crate::occlusion::Shields,
}
fn stamp(rows: &VisibilityRows, s: &Subject, drawn: DrawState) -> (u64, DrawState) {
    (rows.mix_stamp(decision_key(s)), drawn)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowOrigin {
    Native,
    Supplement,
    Stashed,
    Vacant,
}

impl RowOrigin {
    fn permits_show(
        self,
        subject: &Subject,
        slot: usize,
        draw: DrawState,
        shield: impl FnOnce() -> bool,
    ) -> bool {
        // Only a native row can stay visible unconditionally. A supplement
        // needs the same authority to stay as it did to enter the table.
        if self == Self::Native {
            return true;
        }
        matches!(subject.scene.view, View::World | View::Photo)
            && evaluate_scene(&subject.scene).can_supplement
            && (self == Self::Stashed
                || !in_set(slot, subject.active)
                || (slot == 1 && subject.active == WeaponSet::Melee && draw.stowed() && shield()))
    }
}

fn decision_key(s: &Subject) -> u64 {
    // A speech transition can change the exported dialogue flag without
    // hiding a weapon. Late identity resolution can also select personal
    // modes without any edit to the underlying settings.
    let modes = u32::from_le_bytes(s.modes.map(|mode| mode as u8));
    ((s.active as u64) << 8)
        | ((s.scene.normal_armour as u64) << 12)
        | ((s.natural as u64) << 13)
        | ((s.scene.preview_hides_weapons as u64) << 14)
        | ((s.npc as u64) << 15)
        | ((s.scene.view as u64) << 16)
        | ((evaluate_scene(&s.scene).permits_weapons as u64) << 21)
        | ((s.scene.verified_speech as u64) << 22)
        | (u64::from(modes) << 24)
}
impl Client {
    fn visible(&mut self, w: World, h: Handle, mut rows: VisibilityRows, change: bool) {
        if let Some(private) = self.supplemental.get_mut(&h) {
            if !private.claims.clear() {
                return;
            }
            self.supplemental.remove(&h);
        }
        let t = self.live.types;
        let frame = self.live.frame;
        let queued = self.queued.contains(&h);
        let mut s = self.live.identify(w, h);
        // These views own their wardrobe and masks in the copy provider.
        // A transient visibility table must not add a second writer.
        if matches!(s.scene.view, View::Inventory | View::Editor) || t.timeline_copy(w, h) {
            if let Some(r) = self.records.get_mut(&h)
                && r.retire()
            {
                self.records.remove(&h);
            }
            return;
        }
        if let Some(prev) = self.live.subjects.get(&h)
            && prev.scene.view == View::Direct
            && s.owner == h
        {
            s.scene = prev.scene
        }
        self.live.subjects.insert(h, s);
        let s = &self.live.subjects[&h];
        let rec = self.records.entry(h).or_default();
        rec.owner(s.owner);
        rec.visited = frame;
        if !w.shared_edits() {
            // The observer can still update actor and campaign state. A
            // missing phase cannot invalidate confirmed row ownership.
            rec.stamp = None;
            return;
        }
        let drawn = t.drawn_state(w, h);
        let items = self.live.gear(w, s.owner);
        let policy = evaluate_scene(&s.scene);
        let observe = policy.permits_weapons && !s.natural;
        let visuals = if observe {
            t.slot_visuals(w, h, s.owner, &items)
        } else {
            Default::default()
        };
        let publication = |i: usize| t.publication(w, h, i, items[i], visuals[i].displayed());
        if !change
            && !queued
            && rec.previous == items
            && rec.visuals == visuals
            && rec.writes.same_table(&rows)
            && rec.stamp == Some(stamp(&rows, s, drawn))
            && rec
                .waiting
                .iter()
                .enumerate()
                .all(|(i, old)| old.is_none_or(|state| publication(i) == state))
        {
            return;
        }
        rec.writes.reconcile(&rows, items);
        let decision = if observe {
            let slots = std::array::from_fn(|i| {
                let row = rows.get(i);
                let item = items[i];
                let drawn = row.is_some_and(VisibilityEntry::drawn);
                let baseline = row
                    .is_some_and(|v| v.item() == item && Some(v) != rec.writes.added(i))
                    || (row.is_none() && rec.writes.hidden(i).is_some_and(|v| v.item() == item));
                Slot {
                    item,
                    drawn,
                    baseline,
                    visual: visuals[i],
                }
            });
            let Some(result) = rec.claims.resolve(&self.live, h, s, slots, true) else {
                rec.stamp = None;
                return;
            };
            result
        } else {
            if !rec.retire() {
                return;
            }
            Decision::default()
        };
        // An external proposal can outlive the publication it describes.
        // Check the subject's inputs before editing or retaining the decision.
        if !rows.current()
            || (decision.refreshed
                && (crate::api::revision() != self.live.services_revision
                    || t.drawn_state(w, h) != drawn
                    || self.live.gear(w, s.owner) != items
                    || t.slot_visuals(w, h, s.owner, &items) != visuals))
        {
            decision.confirm(|_| (0, 0));
            rec.retire();
            return;
        }
        let mut written = [0u8; 4];
        rec.visuals = visuals;
        for (i, item) in items.into_iter().enumerate() {
            let mut row = rows.get(i);
            if rec.previous[i] != item {
                rec.waiting[i] = None;
                rec.previous[i] = item
            }
            if let Some(added) = rec.writes.added(i)
                && (added.item() != item || !policy.permits_weapons || s.natural)
            {
                if !rec.writes.hide(&mut rows, i, added) {
                    continue;
                }
                row = None;
            }
            if !policy.permits_weapons
                || s.natural
                || row.is_some_and(|r| r.drawn() || r.item() != item)
            {
                rec.waiting[i] = None;
                continue;
            }
            if decision.choices[i] == Choice::Release {
                // A conflict returns control to the game. Release only a row
                // created by this provider or its matching stashed original.
                if let Some(added) = rec.writes.added(i)
                    && rec.writes.hide(&mut rows, i, added)
                {
                    written[i] = 1;
                } else if row.is_none()
                    && rec.writes.hidden(i).is_some_and(|v| v.item() == item)
                    && rec.writes.show(&mut rows, i, item)
                {
                    written[i] = 2;
                }
                rec.waiting[i] = None;
                continue;
            }
            let origin = if rec.writes.added(i).is_some() {
                RowOrigin::Supplement
            } else if row.is_some() {
                RowOrigin::Native
            } else if rec.writes.hidden(i).is_some_and(|v| v.item() == item) {
                RowOrigin::Stashed
            } else {
                RowOrigin::Vacant
            };
            // Withdrawing our row follows the same publication, grant and
            // receipt checks as a hide. An original row keeps its own flags.
            if decision.choices[i] == Choice::Hide
                || !origin.permits_show(s, i, drawn, || t.shield(w, item))
            {
                if let Some(v) = row {
                    let status = publication(i);
                    if status.defer() {
                        #[cfg(feature = "fx-trace")]
                        if s.member && rec.waiting[i] != Some(status) {
                            log(format!(
                                "Visibility wait frame={frame} actor={h:x} slot={i} item={item:x} state={status:?}"
                            ));
                        }
                        rec.waiting[i] = Some(status);
                        continue;
                    }
                    #[cfg(feature = "fx-trace")]
                    if s.member && rec.waiting[i].is_some() {
                        log(format!(
                            "Visibility resume frame={frame} actor={h:x} slot={i} item={item:x} state={status:?}"
                        ));
                    }
                    if rec.writes.hide(&mut rows, i, v) {
                        written[i] = 1;
                    }
                }
            } else if row.is_none() && item != 0 && rec.writes.show(&mut rows, i, item) {
                written[i] = 2;
            }
            rec.waiting[i] = None;
        }
        self.applied += 1;
        let changed = rows.changed();
        if changed {
            self.modified += 1
        }
        // The physical outcome survives a failed readback. Only current
        // rows prove absence, so an expired target has unknown visibility.
        if !rows.current() {
            decision.confirm(|i| (written[i], 0));
            rec.retire();
            return;
        }
        decision.confirm(|i| {
            let observed = match rows.get(i) {
                None => 1,
                Some(row) if row.item() == items[i] => 2,
                _ => 0,
            };
            (written[i], observed)
        });
        if s.member && (rec.stamp.is_none() || changed) && self.modified < 128 {
            let slots = (0..4)
                .map(|i| if rows.get(i).is_none() { '0' } else { '1' })
                .collect::<String>();
            log(format!(
                "Frame {frame} actor {} {:?} {:?} slots={slots} changed={changed}",
                s.uuid, s.scene.view, s.active
            ));
        }
        rec.stamp = Some(stamp(&rows, s, drawn));
    }

    fn update(&mut self, w: World) {
        if !self.ready {
            let Some(t) = Types::checked(w) else {
                self.disabled = true;
                log("Unexpected component sizes. Client updates disabled.");
                return;
            };
            self.live.types = t;
            self.ready = true
        }
        self.live.frame += 1;
        let frame = self.live.frame;
        let t = self.live.types;
        let revision = crate::api::revision();
        let mut change = revision != self.live.services_revision;
        self.live.services_revision = revision;
        let epoch = {
            let mut cfg = config();
            cfg.apply_world();
            if cfg.revision != self.live.revision {
                self.live.settings = cfg.settings.clone();
                self.live.campaign.clone_from(&cfg.actors.campaign);
                self.live.revision = cfg.revision;
                change = true;
            }
            cfg.epoch
        };
        #[cfg(feature = "fx-trace")]
        {
            let campaign = w.campaign();
            let host = uuid(&self.live.campaign);
            let native = uuid(&campaign);
            let equal = host && native && self.live.campaign.eq_ignore_ascii_case(&campaign);
            let observed = (epoch, host, native, equal);
            if self.live.campaign_observation != Some(observed) {
                self.live.campaign_observation = Some(observed);
                log(format!(
                    "Campaign sample world={} frame={frame} epoch={epoch} host={host} native={native} equal={equal}",
                    self.live.world_generation
                ));
            }
        }
        self.live.resources.open();
        let visited = t.visit_rows(w, |h, p| self.visible(w, h, p, change));
        let missed: Vec<_> = self
            .queued
            .iter()
            .copied()
            .filter(|h| self.live.subjects.get(h).is_none_or(|s| s.last != frame))
            .collect();
        for h in missed {
            t.visit_missed(w, h, |rows| self.visible(w, h, rows, change));
        }
        self.queued.clear();
        self.records.retain(|&actor, rec| {
            rec.visited == frame || !t.lost_visibility(w, actor) || !rec.retire()
        });
        t.visit_standalone(w, |h| {
            if self
                .live
                .subjects
                .get(&h)
                .is_some_and(|s| s.scene.view == View::Direct)
            {
                return;
            }
            let actor = self.live.identify(w, h);
            self.live.subjects.insert(h, actor);
        });
        // An unavailable row withdraws presentation. Only lost_visibility
        // above can retire ownership of an absent component.
        self.live.finish_visibility();
        let mut actors = Actors {
            campaign: self.live.campaign.clone(),
            ..Default::default()
        };
        for (&h, s) in &self.live.subjects {
            if uuid(&s.uuid)
                && (s.member || (s.owner == h && s.scene.view == View::World && t.selectable(w, h)))
            {
                if s.member {
                    actors.party.insert(s.uuid.clone());
                }
                let mut label = t.actor_label(w, s.owner, s.member);
                if label.is_empty() || uuid(&label) {
                    label = s.uuid[..8].to_string()
                }
                actors.names.insert(s.uuid.clone(), label);
            }
        }
        let mut cfg = config();
        if change || actors.names != cfg.actors.names || actors.party != cfg.actors.party {
            cfg.set_actors(epoch, actors);
        }
        drop(cfg);
        if frame == 1 || frame == 30 || frame == 120 || frame.is_multiple_of(360) {
            log(format!(
                "frame={frame} visited={visited} applied={} modified={} shield={}",
                self.applied,
                self.modified,
                self.live.resources.ready()
            ));
        }
    }
}
// BG3 may dispatch successive phases on different worker threads. The
// session lock serialises access and prevents pointers outliving the world.
static CLIENT: lifecycle::Slot<Client> = lifecycle::Slot::new(finish);

pub(crate) fn shutdown() {
    CLIENT.shutdown();
}

fn finish(client: Option<Client>) {
    // The Host has already withdrawn the binding set. No native attachment,
    // mask or visibility row can be restored outside its verified callback.
    let world = client
        .as_ref()
        .and_then(|c| c.source)
        .map_or(0, NonZeroU64::get);
    let released = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(client))).is_ok();
    log(format!(
        "Runtime shutdown world={world} client_dropped={released} field_restore=unavailable"
    ));
    crate::engine::plugin::finish();
}
impl Drop for Client {
    fn drop(&mut self) {
        for shield in self.supplemental.values_mut() {
            shield.claims.clear();
        }
        for record in self.records.values_mut() {
            record.retire();
        }
        crate::clip::reset();
    }
}
fn expired(current: Option<&Client>, source: Option<NonZeroU64>) -> bool {
    current.is_some_and(|c| c.source != source)
}

pub(crate) fn observe(source: Option<NonZeroU64>, detached: bool) {
    CLIENT.update(|session| {
        if detached || expired(session.as_ref(), source) {
            *session = None;
        }
        if detached {
            config().detach_world();
        }
    })
}

pub(crate) fn retire() {
    CLIENT.update(|session| *session = None)
}

pub(crate) fn dispatch(w: World, source: NonZeroU64, event: Event<'_>) {
    CLIENT.update(|session| update(session, w, source, event));
}

fn update(guard: &mut Option<Client>, w: World, source: NonZeroU64, event: Event<'_>) {
    if expired(guard.as_ref(), Some(source)) {
        *guard = None;
    }
    let c = guard.get_or_insert_with(|| {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut client = Client::default();
        client.live.world_generation = NEXT.fetch_add(1, Ordering::Relaxed);
        client
    });
    c.source = Some(source);
    if c.disabled {
        return;
    }
    let step = match event {
        Event::Pending(queue) => {
            if c.ready {
                c.queued.extend(queue);
            }
            return;
        }
        Event::Complete(step) => step,
    };
    if step != Step::Visibility && !c.ready {
        return;
    }
    let start = Instant::now();
    #[cfg(feature = "fx-trace")]
    let trace = crate::profile::trace_batch();
    if matches!(step, Step::Equipment | Step::Visual) {
        c.live.restorations.collect(w, &c.live);
    }
    match step {
        Step::Visibility => {
            c.update(w);
        }
        Step::Equipment => {
            c.ui.previews(w, &mut c.live, &c.equipment);
            c.equipment.arrange(w, &c.live, &mut c.ui, |h, s, slot| {
                ShieldClaims::resolve(&mut c.supplemental, c.records.get(&h), &c.live, h, s, slot)
            });
            c.supplemental.retain(|_, claim| claim.retain());
        }
        Step::Visual => {
            #[cfg(feature = "fx-trace")]
            c.live.trace_photo(w);
            c.equipment.animate(w, &c.live, &mut c.ui);
            c.shield
                .update(w, &c.live, &c.equipment.geometry, &c.equipment.scene);
            crate::clip::update(w, &c.live, &mut c.equipment.geometry, &c.equipment.scene);
        }
        Step::Timeline => c.ui.timeline(w, &mut c.live, &mut c.equipment),
    }
    #[cfg(feature = "fx-trace")]
    drop(trace);
    c.metrics[step as usize].record(step, start);
}
pub fn start() -> bool {
    register_client()
}

/// Install dependent observers only after GateKit accepted the provider.
pub fn ready() {
    if cfg!(feature = "no-graphics") {
        log("Diagnostic build without graphics hooks");
    } else if !crate::clip::install() {
        log("Shield triangle filtering unavailable on this renderer");
    }
    ui::install();
}

#[derive(Default)]
struct Timing {
    n: u32,
    elapsed: u64,
    peak: u64,
    samples: Vec<u64>,
}
impl Timing {
    // These are cumulative, nearest-rank percentiles over the same warmup
    // windows as the mean and peak. Never collect an unbounded frame trace.
    fn percentiles(&mut self) -> (u64, u64) {
        self.samples.sort_unstable();
        let rank = |p: usize| self.samples[(p * self.samples.len()).div_ceil(100) - 1];
        (rank(95), rank(99))
    }
    fn record(&mut self, step: Step, start: Instant) {
        if self.n == 3600 {
            return;
        }
        let elapsed = start.elapsed().as_micros() as u64;
        self.samples.push(elapsed);
        self.peak = self.peak.max(elapsed);
        self.elapsed += elapsed;
        self.n += 1;
        if matches!(self.n, 30 | 360 | 3600) {
            let (p95, p99) = self.percentiles();
            log(format!(
                "Timing {step:?} samples={} avg={}us peak={}us p95={p95}us p99={p99}us",
                self.n,
                self.elapsed / u64::from(self.n),
                self.peak
            ));
            if self.n == 3600 {
                self.samples = Vec::new();
            }
        }
    }
}

#[cfg(test)]
mod visibility_tests {
    use super::*;

    #[test]
    fn visibility_retires_only_its_own_missing_presentations() {
        let mut live = Live {
            frame: 51,
            ..Default::default()
        };
        for view in [
            View::World,
            View::Photo,
            View::Inventory,
            View::Editor,
            View::Timeline,
            View::Direct,
        ] {
            let h = view as Handle + 1;
            let uuid = h.to_string();
            live.owners.insert(uuid.clone(), h);
            live.subjects.insert(
                h,
                Subject {
                    uuid,
                    owner: h,
                    scene: Scene {
                        view,
                        ..Default::default()
                    },
                    last: live.frame,
                    ..Default::default()
                },
            );
        }
        live.finish_visibility();
        assert_eq!(live.subjects.len(), 6);
        live.frame += 1;
        live.finish_visibility();
        assert_eq!(live.subjects.len(), 4);
        assert!(!live.owners.contains_key("1") && !live.owners.contains_key("2"));
        live.frame += 360;
        live.finish_visibility();
        assert_eq!(live.subjects.len(), 4);
        assert!(
            live.subjects
                .values()
                .all(|s| !matches!(s.scene.view, View::World | View::Photo))
        );
    }

    #[test]
    fn the_application_cannot_address_or_edit_arbitrary_components() {
        // A visible inherent method takes precedence over a trait method.
        // Exposing a native operation makes its signature fail this check.
        trait Private: Sized {
            fn get(self) {}
            fn component(self) {}
            fn create(self) {}
            fn remove(self) {}
            fn mark_changed(self) {}
        }
        impl Private for World<'_> {}
        let _: [fn(World<'static>); 5] = [
            World::get,
            World::component,
            World::create,
            World::remove,
            World::mark_changed,
        ];
    }

    #[test]
    fn the_same_handle_can_lose_a_uuid_or_receive_another_actors_settings() {
        const A: &str = "12345678-aaaa-aaaa-aaaa-000000000001";
        const B: &str = "12345678-bbbb-bbbb-bbbb-000000000002";
        let mut cfg = Config::default();
        let mut roster = Actors::default();
        roster.names.insert(A.into(), "Archer".into());
        cfg.set_actors(cfg.epoch, roster);
        assert!(cfg.edit_actor(
            A,
            Preference {
                belt: Some(false),
                modes: [Some(Mode::Hidden); 4]
            }
        ));
        let mut live = Live {
            settings: cfg.settings,
            ..Default::default()
        };
        let sample = |id: &str| ActorSample {
            owner: 9,
            uuid: id.into(),
            view: View::Photo,
            ..Default::default()
        };
        let first = live.subject(11, sample(A));
        assert!(!first.belt);
        assert_eq!(first.modes, [Mode::Hidden; 4]);
        assert!(first.natural);
        live.subjects.insert(11, first);
        let second = live.subject(11, sample(B));
        assert!(second.belt);
        assert_eq!(second.modes, live.settings.modes);
        assert_eq!(live.owners.get(A), None);
        assert_eq!(live.owners.get(B), Some(&9));
        live.subjects.insert(11, second);
        let empty = live.subject(11, sample(""));
        assert!(empty.uuid.is_empty() && live.owners.is_empty());
    }

    #[test]
    fn changing_inventory_owner_expires_slot_history_and_pending_requests() {
        let mut record = Record::default();
        record.owner(9);
        record.previous[1] = 41;
        record.stamp = Some((7, DrawState::default()));
        record.waiting[1] = Some(crate::engine::SlotPublication::Loading);
        record.owner(9);
        assert_eq!(record.stamp, Some((7, DrawState::default())));
        assert_eq!(record.previous[1], 41);
        record.owner(11);
        assert_eq!(record.previous[1], 0);
        assert_eq!(record.stamp, None);
        assert!(record.waiting.iter().all(Option::is_none));
    }

    #[test]
    fn drawing_with_the_same_visibility_row_ends_only_the_supplement() {
        let melee = Subject {
            owner: 11,
            active: WeaponSet::Melee,
            ..Default::default()
        };
        let ranged = Subject {
            owner: 12,
            active: WeaponSet::Ranged,
            ..Default::default()
        };
        let stowed = DrawState::character(0);
        assert!(RowOrigin::Vacant.permits_show(&melee, 1, stowed, || true));
        assert!(RowOrigin::Supplement.permits_show(&melee, 1, stowed, || true));
        for drawn in [DrawState::character(1), DrawState::default()] {
            assert!(!RowOrigin::Supplement.permits_show(&melee, 1, drawn, || true));
            assert!(!RowOrigin::Vacant.permits_show(&melee, 1, drawn, || true));
            for original in [RowOrigin::Native, RowOrigin::Stashed] {
                assert!(original.permits_show(&melee, 1, drawn, || unreachable!()));
            }
            assert!(RowOrigin::Supplement.permits_show(&ranged, 1, drawn, || unreachable!()));
        }
        assert!(RowOrigin::Vacant.permits_show(&melee, 1, DrawState::character(3), || true));
        assert!(!RowOrigin::Supplement.permits_show(&melee, 1, stowed, || false));
        assert!(!RowOrigin::Supplement.permits_show(&ranged, 2, stowed, || unreachable!()));
    }

    #[test]
    fn supplemental_rows_cannot_follow_a_view_or_unresolved_set() {
        let mut subject = Subject {
            active: WeaponSet::Melee,
            ..Default::default()
        };
        let draw = DrawState::character(0);
        for view in [View::World, View::Photo, View::Direct] {
            subject.scene.view = view;
            subject.scene.visible_native_weapon = true;
            for origin in [RowOrigin::Supplement, RowOrigin::Vacant] {
                assert_eq!(
                    origin.permits_show(&subject, 1, draw, || true),
                    view != View::Direct
                );
            }
            assert!(RowOrigin::Native.permits_show(&subject, 1, draw, || unreachable!()));
        }
        subject.scene.view = View::World;
        subject.active = WeaponSet::Unknown;
        for slot in 0..4 {
            assert!(!RowOrigin::Supplement.permits_show(&subject, slot, draw, || unreachable!()));
            assert!(RowOrigin::Stashed.permits_show(&subject, slot, draw, || unreachable!()));
        }
    }

    #[test]
    fn a_shield_requires_the_current_visibility_pass_and_exact_draw_publication() {
        let draw = DrawState::character(0);
        let mut record = Record {
            visited: 4,
            stamp: Some((11, draw)),
            ..Default::default()
        };
        assert!(record.current_draw(4, draw));
        assert!(!record.current_draw(5, draw));
        for other in [
            DrawState::default(),
            DrawState::character(1),
            DrawState::character(3),
        ] {
            assert!(!record.current_draw(4, other));
        }
        assert!(record.retire());
        assert!(!record.current_draw(4, draw));
    }

    #[test]
    fn a_native_table_never_falls_back_to_an_unclaimed_shield_decision() {
        let mut supplemental = HashMap::new();
        let live = Live {
            world_generation: 1,
            ..Default::default()
        };
        let subject = Subject {
            owner: 1,
            ..Default::default()
        };
        let slot = Slot {
            item: 7,
            ..Default::default()
        };
        // The table exists but the row callback has not produced a choice.
        // Never claim its slot in the supplemental provider.
        let primary = Record::default();
        for current in [None, Some(&primary)] {
            assert!(
                ShieldClaims::resolve(
                    &mut supplemental,
                    current,
                    &live,
                    1,
                    &subject,
                    weapons::ShieldSlot::Table(slot, DrawState::default())
                )
                .is_none()
            );
        }
        assert!(supplemental.is_empty());
        // With no table and no live host, a private request is eligible
        // but cannot authorize a dummy. Absence on the next pass ends it.
        assert!(
            ShieldClaims::resolve(
                &mut supplemental,
                None,
                &live,
                1,
                &subject,
                weapons::ShieldSlot::Private {
                    slot,
                    refresh: true
                }
            )
            .is_none()
        );
        supplemental.retain(|_, c| c.retain());
        assert_eq!(supplemental.len(), 1);
        supplemental.retain(|_, c| c.retain());
        assert!(supplemental.is_empty());
    }

    #[test]
    fn speech_and_each_slot_can_change_while_the_same_weapon_is_visible() {
        let mut subject = Subject::default();
        subject.scene.view = View::Direct;
        subject.scene.visible_native_weapon = true;
        let mut keys = HashSet::new();
        for dialogue in [false, true] {
            subject.scene.verified_speech = dialogue;
            assert!(evaluate_scene(&subject.scene).permits_weapons);
            for combination in 0usize..256 {
                subject.modes = std::array::from_fn(|i| Mode::ALL[(combination >> (2 * i)) & 3]);
                assert!(keys.insert(decision_key(&subject)));
            }
        }
        let key = decision_key(&subject);
        subject.scene.ambient_motion = true;
        subject.belt = !subject.belt;
        subject.last += 1;
        assert_eq!(decision_key(&subject), key);
        subject.scene.visible = false;
        assert_ne!(decision_key(&subject), key);
    }
}

#[cfg(test)]
mod timing_tests {
    use super::Timing;
    #[test]
    fn cumulative_nearest_rank_uses_actual_samples() {
        let mut timing = Timing {
            samples: (1..=100).rev().collect(),
            ..Default::default()
        };
        assert_eq!(timing.percentiles(), (95, 99));
        timing.samples.extend([1; 100]);
        assert_eq!(timing.percentiles(), (90, 98));
    }
}
