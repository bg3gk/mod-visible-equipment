//! Resolve both native timeline actors and timeline-only models. Never infer
//! ownership from distance, the current party leader, or a visual template.
use super::{Record, State};
use crate::{
    engine::{ecs::ComponentState, *},
    equipment::{
        self,
        previews::{
            self, Wardrobe,
            cast::{self, Origin, Role},
        },
    },
    runtime::{Live, Subject},
    speech::{self, Classification, Observation, TrackKind},
    visibility::View,
};

type Cast = Table<Guid, Handle>;
#[derive(Default)]
pub(super) struct Speech {
    resource: Guid,
    role: Guid,
    samples: Vec<Sample>,
    phase: i64,
    flags: u8,
    decision: Classification,
}
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub(super) struct ActorData {
    role: Guid,
    instance: Guid,
}
pub(super) type Roster = cast::Roster<ActorData>;
type Scenes = Table<Guid, usize>;

struct Binding {
    timeline: usize,
    dummy: usize,
    owner: Handle,
}

// The bit gates VE's wardrobe. Its value alone cannot establish what
// BG3 rendered. Keep a failed read distinct from a published zero.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PreviewWord(Option<u32>);

impl PreviewWord {
    // The caller holds the current role and its size-checked preview.
    // A direct actor has no preview.
    unsafe fn read(dummy: usize) -> Self {
        Self(unsafe { memory::try_field(dummy, 0xa8) })
    }

    fn permits_weapons(self) -> bool {
        self.0.is_some_and(|word| word & 2 != 0)
    }
}

#[cfg(feature = "fx-trace")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Trace {
    phase: i64,
    model: Option<actor::Identity>,
    scene: crate::visibility::Scene,
    preview: PreviewWord,
}

#[cfg(feature = "fx-trace")]
impl Trace {
    fn preview_field(self) -> String {
        match (self.scene.view, self.preview.0) {
            (View::Timeline, Some(value)) => format!(" preview_word={value}"),
            (View::Timeline, None) => " preview_word=unknown".into(),
            _ => String::new(),
        }
    }
}

// Only a confirmed absence is a direct actor. Read the role flags only
// from a complete preview. The registration fallback also reads byte 0xc0.
fn preview(state: Option<ComponentState>, bytes: usize, registration: bool) -> Option<usize> {
    let minimum = if registration { 0xc1 } else { 0xac };
    match state? {
        ComponentState::Absent if !registration => Some(0),
        ComponentState::Present(p) if p != 0 && bytes >= minimum => Some(p),
        _ => None,
    }
}

fn registration_owner(
    actor: Handle,
    data: impl Fn(Handle) -> Option<ComponentState>,
    resolve: impl FnOnce() -> Handle,
) -> Option<Handle> {
    if data(actor) != Some(ComponentState::Absent) {
        return None;
    }
    let owner = resolve();
    (valid(owner) && owner != actor && data(owner) == Some(ComponentState::Absent)).then_some(owner)
}

fn directory(w: World) -> Option<Scenes> {
    let system = w.system(w.system_id("ecl::TimelineSystem"));
    if system == 0 {
        return None;
    }
    let scenes = unsafe { field::<Scenes>(system, 0xb20) };
    scenes.valid(4096).then_some(scenes)
}
impl ActorData {
    fn locate(self, scenes: &Scenes, unique: bool) -> Option<(usize, Handle)> {
        let t = unsafe { scenes.find(self.instance).as_ref().copied() }?;
        if t == 0 || unsafe { field::<Guid>(t, 0xa8) } != self.instance {
            return None;
        }
        let cast = unsafe { field::<Cast>(t, 0x228) };
        if !cast.valid(1024) {
            return None;
        }
        let h = unsafe { cast.find(self.role).as_ref().copied() }?;
        if unique {
            let values =
                unsafe { std::slice::from_raw_parts(cast.values.data, cast.keys.count as usize) };
            if values.iter().filter(|&&actor| actor == h).count() != 1 {
                return None;
            }
        }
        valid(h).then_some((t, h))
    }
    fn current(self, w: World, ty: Id, who: Handle) -> bool {
        let p = w.component::<Self>(who, ty);
        !p.is_null() && unsafe { p.read_unaligned() } == self
    }
}

fn speaker_id(text: &str) -> Option<Guid> {
    let id = text.get(text.len().checked_sub(36)?..)?;
    if !crate::settings::uuid(id) {
        return None;
    }
    let mut key = Guid::default();
    let offsets = [6, 4, 2, 0, 11, 9, 16, 14, 21, 19, 26, 24, 30, 28, 34, 32];
    for (dst, i) in key.data.iter_mut().zip(offsets) {
        *dst = u8::from_str_radix(&id[i..i + 2], 16).ok()?;
    }
    Some(key)
}

// The global UUID registry can be much larger than a normal component table.
// Its hash chains are bounded here, including when a save is being unloaded.
fn mapped_owner(map: &Cast, key: Guid) -> Option<Handle> {
    if !map.valid(1 << 22) || map.keys.count == 0 {
        return None;
    }
    let a = u64::from_le_bytes(key.data[..8].try_into().ok()?);
    let b = u64::from_le_bytes(key.data[8..].try_into().ok()?);
    unsafe {
        let mut i = *map
            .heads
            .data
            .add((a ^ b) as usize % map.heads.capacity as usize);
        for _ in 0..1024 {
            if i as u32 >= map.keys.count {
                break;
            }
            if *map.keys.data.add(i as usize) == key {
                return Some(*map.values.data.add(i as usize));
            }
            i = *map.links.data.add(i as usize);
        }
    }
    None
}

fn direct_weapon(w: World, live: &Live, h: Handle, root: &Visual) -> bool {
    unsafe {
        let Some(eq) = w.component::<Equipment>(h, live.types.equipment).as_ref() else {
            return false;
        };
        if root.scene == 0 || !eq.slots.valid(256) {
            return false;
        }
        for key in 3..=6 {
            let Some(slot) = eq.slots.find(key).as_ref() else {
                continue;
            };
            if slot.loaded == 0 || !valid(slot.item) || !slot.parts.valid(128) {
                continue;
            }
            for &part in slot.parts.view() {
                if let Some(child) = visual(w, part).as_ref()
                    && child.index >= 0
                    && child.scene == root.scene
                    && w.component::<u8>(part, live.types.invisibility)
                        .as_ref()
                        .is_none_or(|&mask| mask == 0)
                {
                    return true;
                }
            }
        }
    }
    false
}
fn track_kind(part: usize, table: usize) -> TrackKind {
    use TrackKind::*;
    if part == 0 {
        return Missing;
    }
    // aspk::Component::GetTypeName returns a borrowed fixed string. Ignore
    // overrides that lie outside the supported client image.
    let tag = unsafe {
        if table.wrapping_sub(base()) >= build().strings as usize {
            return Unknown;
        }
        let entry = field::<usize>(table, 0x20);
        if entry.wrapping_sub(base()) >= build().strings as usize {
            return Unknown;
        }
        let get: unsafe extern "C" fn(usize) -> *const Name = std::mem::transmute(entry);
        let Some(name) = get(part).as_ref() else {
            return Unknown;
        };
        name.text()
    };
    match tag.as_str() {
        "TLVoice" => Voice,
        "TLSoundEvent" => Sound,
        "TLEmotionEvent" => Emotion,
        "TLLookAtEvent" => LookAt,
        "TLShot" => Shot,
        "TLAnimation" => Animation,
        "TLPhysics" => Physics,
        "TLTransform" => Transform,
        "TLAttitudeEvent" => Attitude,
        "TLShowWeapon" => ShowWeapon,
        "TLShowVisual" => ShowVisual,
        _ => Unknown,
    }
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Sample {
    part: usize,
    table: usize,
    observation: Observation,
}

impl Sample {
    fn read(part: usize, previous: Option<Self>) -> Self {
        // Only typed tracks have these fields. Recheck their target even if
        // both the native object and its position in the array survived.
        let previous = previous.filter(|sample| sample.part == part);
        let span = if previous.is_some_and(|sample| sample.observation.kind.has_target()) {
            0x49
        } else {
            size_of::<usize>()
        };
        let table = if read(part, span) {
            unsafe { (part as *const usize).read_unaligned() }
        } else {
            0
        };
        let kind = previous
            .filter(|s| s.table == table && table != 0)
            .map_or_else(|| track_kind(part, table), |s| s.observation.kind);
        let mut observation = Observation::default();
        if kind.has_target() {
            if span == 0x49 || read(part, 0x49) {
                observation.target = unsafe { ((part + 0x38) as *const [u8; 16]).read_unaligned() };
                observation.redirected = unsafe { *((part + 0x48) as *const u8) } != 0;
            } else {
                return Self {
                    part,
                    ..Self::default()
                };
            }
        }
        observation.kind = kind;
        Self {
            part,
            table,
            observation,
        }
    }
}

impl Speech {
    fn refresh(
        &mut self,
        id: Guid,
        role: Guid,
        phase: i64,
        flags: u8,
        components: &[usize],
        sample: impl Fn(usize, Option<Sample>) -> Sample,
    ) -> bool {
        let reset = (self.resource, self.role, self.phase, self.flags) != (id, role, phase, flags);
        let mut changed = reset || self.samples.len() != components.len();
        self.samples.truncate(components.len());
        for (i, &part) in components.iter().enumerate() {
            let previous = self.samples.get(i).copied();
            let value = sample(part, previous.filter(|_| !reset));
            if previous != Some(value) {
                changed = true;
                if let Some(slot) = self.samples.get_mut(i) {
                    *slot = value;
                } else {
                    self.samples.push(value);
                }
            }
        }
        if changed {
            self.resource = id;
            self.role = role;
            self.phase = phase;
            self.flags = flags;
            self.decision = speech::classify(
                &id.text(),
                role.data,
                self.samples.iter().map(|s| s.observation),
            );
        }
        changed
    }
}

impl State {
    fn owner_of(&mut self, w: World, live: &Live, dummy: usize) -> Handle {
        let mut resolve = |name: Name| -> Option<Handle> {
            let key = speaker_id(&name.text())?;
            let current = |&h: &Handle| {
                valid(h)
                    && unsafe { w.component::<Guid>(h, live.types.uuid).as_ref() } == Some(&key)
                    && w.get(h, live.types.owner) != 0
            };
            let ty = w.ty("ls::uuid::ToHandleMappingComponent");
            if w.size(ty) == size_of::<Cast>() {
                if w.get(self.owners, ty) == 0 {
                    self.owners = 0;
                    w.each(ty, |h, _| self.owners = h);
                }
                if let Some(map) = unsafe { w.component::<Cast>(self.owners, ty).as_ref() }
                    && let Some(h) = mapped_owner(map, key).filter(current)
                {
                    return Some(h);
                }
            }
            live.owners.get(&key.text()).copied().filter(current)
        };
        if let Some(h) = resolve(unsafe { field(dummy, 0x80) }) {
            return h;
        }
        let names = unsafe { field::<Array<Name>>(dummy, 0x98) };
        if names.valid(256)
            && let Some(h) = unsafe { names.view() }
                .iter()
                .rev()
                .copied()
                .find_map(resolve)
        {
            return h;
        }
        0
    }
    fn direct_tracks(&mut self, w: World, live: &Live, t: usize, r: &mut Record) -> bool {
        let parts = unsafe { field::<Array<usize>>(field(t, 0x18), 0) };
        if parts.count == 0 || !parts.valid(4096) {
            return false;
        }
        let components = unsafe { parts.view() };
        let id = unsafe { field::<Guid>(t, 0x128) };
        let phase = unsafe { field::<i64>(t, 8) };
        let flags = unsafe { field::<u8>(t, 0x1c0) };
        let _changed = r
            .speech
            .refresh(id, r.role, phase, flags, components, Sample::read);
        #[cfg(feature = "fx-trace")]
        if _changed {
            for track in r
                .speech
                .samples
                .iter()
                .map(|s| s.observation)
                .filter(|t| t.kind == TrackKind::Animation)
            {
                crate::log(format!(
                    "Motion role={} target={} redirected={}",
                    r.role.text(),
                    Guid { data: track.target }.text(),
                    track.redirected
                ));
            }
            crate::log(format!(
                "VE track set owner={:x} resource={} role={} flags={flags} tracks={:?}",
                r.owner,
                id.text(),
                r.role.text(),
                r.speech
                    .samples
                    .iter()
                    .map(|s| s.observation.kind)
                    .collect::<Vec<_>>()
            ));
        }
        if !r.speech.decision.permitted && !r.speech.decision.motion {
            return false;
        }
        // Recheck role bindings every frame, even within the same shot.
        let cast = unsafe { field::<Cast>(t, 0x228) };
        for &data in &r.speech.decision.controlled {
            let role = Guid { data };
            let Some(&entry) = (unsafe { cast.find(role).as_ref() }) else {
                return false;
            };
            if !valid(entry) || entry == r.owner {
                return false;
            }
            let Some(dummy) = preview(
                w.component_state(entry, live.types.timeline),
                w.size(live.types.timeline),
                false,
            ) else {
                return false;
            };
            let owner = if dummy == 0 {
                entry
            } else {
                self.owner_of(w, live, dummy)
            };
            if owner == r.owner || (!valid(owner) && !r.speech.decision.motion) {
                return false;
            }
        }
        true
    }

    fn release_wardrobe(&mut self, w: World, live: &Live, r: &mut Record) {
        r.plan.release();
        self.clear_copies(w, r);
        self.unmask(w, live.types.invisibility, r, true);
    }
    fn binding(&mut self, w: World, live: &Live, role: Role<ActorData>, ty: Id) -> Option<Binding> {
        let (timeline, h) = role
            .key
            .locate(&directory(w)?, role.origin == Origin::Registration)?;
        if h != role.actor || props::owned(h) {
            return None;
        }
        let dummy = preview(
            w.component_state(h, live.types.timeline),
            w.size(live.types.timeline),
            role.origin == Origin::Registration,
        )?;
        let owner = match role.origin {
            Origin::Owner(who) => {
                if !role.key.current(w, ty, who)
                    || w.get(who, live.types.owner) == 0
                    || (dummy == 0 && h != who)
                {
                    return None;
                }
                who
            }
            Origin::Dummy => {
                if dummy == 0
                    || !role.key.current(w, ty, h)
                    || w.component_state(h, live.types.owner) != Some(ComponentState::Absent)
                {
                    return None;
                }
                self.owner_of(w, live, dummy)
            }
            Origin::Registration => {
                if unsafe { field::<u8>(dummy, 0xc0) } == 0
                    || unsafe { field::<Handle>(dummy, 0x30) } != h
                {
                    return None;
                }
                registration_owner(
                    h,
                    |entity| w.component_state(entity, ty),
                    || self.owner_of(w, live, dummy),
                )?
            }
        };
        Some(Binding {
            timeline,
            dummy,
            owner,
        })
    }
    fn role(
        &mut self,
        w: World,
        live: &mut Live,
        role: Role<ActorData>,
        ty: Id,
        equipment: &mut equipment::State,
    ) {
        let Some(mut binding) = self.binding(w, live, role, ty) else {
            return;
        };
        let h = role.actor;
        let data = role.key;
        let owner = binding.owner;
        let who = if role.origin == Origin::Dummy {
            h
        } else {
            owner
        };
        if owner == 0 {
            // Unbound crowd actors may only contribute already equipped parts.
            let Some(eq) = (unsafe { w.component::<Equipment>(h, live.types.equipment).as_ref() })
            else {
                return;
            };
            if !eq.slots.valid(256)
                || !(3..=6).any(|key| {
                    unsafe { eq.slots.find(key).as_ref() }.is_some_and(|s| valid(s.item))
                })
            {
                return;
            }
        }
        let mut r = self.roles.remove(&h).unwrap_or_default();
        let view = if binding.dummy != 0 {
            View::Timeline
        } else {
            View::Direct
        };
        if (r.owner, r.instance, r.role, r.view) != (owner, data.instance, data.role, view) {
            if valid(r.owner) || r.root.is_some() {
                self.retire(w, live, h, &mut r);
                let Some(fresh) = self.binding(w, live, role, ty) else {
                    return;
                };
                if fresh.owner != owner || (fresh.dummy == 0) != (binding.dummy == 0) {
                    return;
                }
                binding = fresh;
            }
            r = Record {
                owner,
                instance: data.instance,
                role: data.role,
                ..Record::default()
            };
            self.report(format_args!(
                "Timeline role={h:x} actor={who:x} original={owner:x} dummy={}",
                u8::from(binding.dummy != 0)
            ));
        }
        let Binding {
            timeline: t, dummy, ..
        } = binding;
        let mut actor = if owner != 0 {
            live.identify(w, owner)
        } else {
            Subject {
                owner: h,
                npc: true,
                modes: live.settings.modes,
                ..Subject::default()
            }
        };
        let scene = &mut actor.scene;
        let root = w.displayed(h);
        let rig = root.map_or(0, Visual::rig_key);
        let id = root.map(|v| actor::Wearer::new(live, h, actor.owner, v).identity());
        let phase = unsafe { field::<i64>(t, 8) };
        let running = phase >= 0 && unsafe { field::<f32>(t, 0x2c) } > 0.;
        scene.view = view;
        scene.template_only = owner == 0;
        scene.attached = root.is_some_and(|v| v.index >= 0);
        let rig_visible = rig != 0 && unsafe { field::<u8>(rig, 0x38) } != 0;
        scene.visible = running && rig_visible;
        actor.natural = equipment::natural(actor::Profile::read(root));
        let preview = unsafe { PreviewWord::read(dummy) };
        if dummy == 0 {
            previews::direct(
                scene,
                rig_visible,
                || root.is_some_and(|v| direct_weapon(w, live, h, v)),
                || {
                    self.direct_tracks(w, live, t, &mut r)
                        .then_some(previews::Tracks {
                            permitted: r.speech.decision.permitted,
                            motion: r.speech.decision.motion,
                        })
                },
            );
        } else {
            scene.timeline_shows_weapons = preview.permits_weapons();
            let resource = unsafe { field::<Name>(dummy, 0x54) };
            let shape = unsafe { field::<Name>(dummy, 0x7c) };
            let changed = r.root != id || r.resource != resource || r.shape != shape;
            let step = previews::role(scene, r.phase != Some(phase), changed, r.shown);
            r.phase = Some(phase);
            r.resource = resource;
            r.shape = shape;
            r.shown = step.shown;
            if step.invalidate {
                self.release_wardrobe(w, live, &mut r);
            }
            match step.wardrobe {
                Wardrobe::Retain => {}
                Wardrobe::Dress if live.types.equipment_data(w, h).is_some() => {
                    self.dress(w, live, h, &mut r, &mut actor, equipment);
                }
                _ if !step.invalidate => self.release_wardrobe(w, live, &mut r),
                _ => {}
            }
        }
        r.seen = true;
        r.root = id;
        r.view = actor.scene.view;
        #[cfg(feature = "fx-trace")]
        let trace = Trace {
            phase,
            model: id,
            scene: actor.scene,
            preview,
        };
        #[cfg(feature = "fx-trace")]
        if r.trace != Some(trace) {
            let (ticket, slots) = if view == View::Timeline
                && owner != h
                && valid(owner)
                && r.trace.is_none_or(|prior| prior.phase != phase)
            {
                equipment.trace_phase(live.world_generation, owner, owner)
            } else {
                (0, 0)
            };
            let (copy, lanes) = if ticket != 0
                && actor.scene.visible
                && actor.scene.timeline_shows_weapons
                && id.is_some()
                && r.trace.is_some_and(|prior| prior.model == id)
            {
                equipment.trace_phase(live.world_generation, owner, h)
            } else {
                (0, 0)
            };
            r.trace = Some(trace);
            let word = trace.preview_field();
            crate::log(format!(
                "FX scene frame={} role={} instance={} phase={phase} actor={h:x} owner={owner:x} rig={rig:x} visible={} attached={} view={:?} native={} weapons={}{word} motion={} world={} phase_request={ticket} phase_slots={slots:04b} copy_request={copy} copy_slots={lanes:04b}",
                live.frame,
                data.role.text(),
                data.instance.text(),
                actor.scene.visible,
                actor.scene.attached,
                actor.scene.view,
                actor.scene.visible_native_weapon,
                actor.scene.timeline_shows_weapons,
                actor.scene.ambient_motion,
                live.world_generation,
            ));
        }
        actor.last = live.frame;
        live.subjects.insert(h, actor);
        self.roles.insert(h, r);
    }

    /// Only a nomination accepted in this sweep can keep an attachment.
    /// The displayed model can change without replacing its ECS handle.
    pub(crate) fn has_role(&self, view: View, id: actor::Identity) -> bool {
        self.roles.get(&id.root.handle).is_some_and(|record| {
            record.seen
                && record.view == view
                && record.owner == id.owner
                && record.root == Some(id)
        })
    }

    pub fn timeline(&mut self, w: World, live: &mut Live, equipment: &mut equipment::State) {
        let scenes = directory(w).filter(|s| s.keys.count > 0);
        if scenes.is_none() && self.roles.is_empty() {
            return;
        }
        let ty = w.ty("eoc::TimelineActorDataComponent");
        // An unavailable cast revokes the presentation. Retirement still
        // checks each owned object independently and can remain pending.
        for r in self.roles.values_mut() {
            r.seen = false;
        }
        if let Some(scenes) = scenes
            && w.size(ty) >= size_of::<ActorData>()
        {
            let mut roster = std::mem::take(&mut self.roster);
            roster.clear();
            w.each(ty, |who, p| {
                // World::each supplies a live row of the size checked above.
                let key = unsafe { (p as *const ActorData).read_unaligned() };
                if key.instance == Guid::default()
                    || key.role == Guid::default()
                    || props::owned(who)
                {
                    return;
                }
                let Some((_, actor)) = key.locate(&scenes, false) else {
                    return;
                };
                let origin = if w.get(who, live.types.owner) != 0 {
                    Origin::Owner(who)
                } else if actor == who && w.get(who, live.types.timeline) != 0 {
                    Origin::Dummy
                } else {
                    return;
                };
                roster.offer(Role { actor, key, origin });
            });

            // Actor data can appear after cast registration during a cut.
            // Record only copied keys while iterating the game's tables.
            for (i, &instance) in unsafe { scenes.keys.view() }.iter().enumerate() {
                let t = unsafe { *scenes.values.data.add(i) };
                if t == 0
                    || instance == Guid::default()
                    || unsafe { field::<Guid>(t, 0xa8) } != instance
                {
                    continue;
                }
                let cast = unsafe { field::<Cast>(t, 0x228) };
                if !cast.valid(1024) || cast.keys.count == 0 {
                    continue;
                }
                let values = unsafe {
                    std::slice::from_raw_parts(cast.values.data, cast.keys.count as usize)
                };
                for (&role, &actor) in unsafe { cast.keys.view() }.iter().zip(values) {
                    if !valid(actor)
                        || role == Guid::default()
                        || roster.has_component(actor)
                        || w.get(actor, ty) != 0
                        || props::owned(actor)
                        || w.get(actor, live.types.timeline) == 0
                        || values.iter().filter(|&&v| v == actor).count() != 1
                    {
                        continue;
                    }
                    roster.offer(Role {
                        actor,
                        key: ActorData { role, instance },
                        origin: Origin::Registration,
                    });
                }
            }

            // Applying one wardrobe can reallocate the next role's directory.
            // Resolve every nomination from its IDs at the point of use.
            for role in roster.selected() {
                self.role(w, live, role, ty, equipment);
            }
            self.roster = roster;
        }
        self.sweep(w, live, true);
        equipment.reconcile_cinematic_belts(w, live, self);
    }
}

#[cfg(test)]
mod fixture;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_reads_preserve_all_bits_and_deny_unavailable_data() {
        for word in [0u32, 1, 2, 3, u32::MAX - 2, u32::MAX] {
            let mut data = [0u8; 0xac];
            data[0xa8..].copy_from_slice(&word.to_ne_bytes());
            let value = unsafe { PreviewWord::read(data.as_ptr() as usize) };
            assert_eq!(value.0, Some(word));
            assert_eq!(value.permits_weapons(), word & 2 != 0);
        }
        for address in [0, 1, usize::MAX] {
            let value = unsafe { PreviewWord::read(address) };
            assert_eq!(value.0, None);
            assert!(!value.permits_weapons());
        }
    }

    #[cfg(feature = "fx-trace")]
    #[test]
    fn changing_readability_alone_updates_the_trace_without_a_camera_cut() {
        let mut sample = Trace {
            phase: 35,
            model: None,
            scene: crate::visibility::Scene {
                view: View::Timeline,
                ..Default::default()
            },
            preview: PreviewWord(None),
        };
        assert_eq!(sample.preview_field(), " preview_word=unknown");
        let unavailable = sample;
        sample.preview = PreviewWord(Some(0));
        assert!(sample != unavailable);
        assert_eq!(sample.phase, unavailable.phase);
        assert_eq!(sample.preview_field(), " preview_word=0");
        sample.preview = PreviewWord(Some(u32::MAX));
        assert_eq!(sample.preview_field(), " preview_word=4294967295");
        sample.scene.view = View::Direct;
        assert!(sample.preview_field().is_empty());
    }

    #[test]
    fn a_stable_native_track_can_change_its_target_or_redirect_flag() {
        let mut row = [0u8; 0x49];
        let table = 7usize;
        row[..8].copy_from_slice(&table.to_ne_bytes());
        row[0x38..0x48].fill(1);
        let part = row.as_ptr() as usize;
        let trusted = Sample {
            part,
            table,
            observation: Observation {
                kind: TrackKind::Animation,
                ..Default::default()
            },
        };
        let initial = Sample::read(part, Some(trusted));
        assert_eq!(initial.observation.target, [1; 16]);
        assert!(!initial.observation.redirected);
        row[0x38..0x48].fill(2);
        std::hint::black_box(&row);
        let changed = Sample::read(part, Some(initial));
        assert_eq!(changed.observation.target, [2; 16]);
        row[0x48] = 1;
        std::hint::black_box(&row);
        assert!(Sample::read(part, Some(changed)).observation.redirected);
    }

    #[test]
    fn direct_track_cache_expires_on_semantic_edits_inside_a_shot() {
        let actor = Guid { data: [1; 16] };
        let mut state = Speech::default();
        let mut refresh = |target, redirected| {
            let changed = state.refresh(Guid::default(), actor, 2, 1, &[7, 8], |part, _| {
                let observation = if part == 7 {
                    Observation {
                        kind: TrackKind::Animation,
                        target: actor.data,
                        redirected: false,
                    }
                } else {
                    Observation {
                        kind: TrackKind::ShowVisual,
                        target,
                        redirected,
                    }
                };
                Sample {
                    part,
                    table: part,
                    observation,
                }
            });
            (
                changed,
                state.decision.motion,
                state.decision.controlled.clone(),
            )
        };
        let tool = [2; 16];
        assert_eq!(refresh(tool, false), (true, true, vec![tool]));
        assert_eq!(refresh(tool, false), (false, true, vec![tool]));
        assert_eq!(refresh(actor.data, false), (true, false, vec![]));
        assert_eq!(refresh(tool, true), (true, false, vec![]));
        assert_eq!(refresh(tool, false), (true, true, vec![tool]));
    }

    #[test]
    fn speaker_requires_a_complete_uuid_suffix() {
        let id = "01234567-89ab-cdef-0123-456789abcdef";
        assert_eq!(speaker_id(&format!("S_Actor_{id}")).unwrap().text(), id);
        assert!(speaker_id(&format!("{id}_")).is_none());
        assert!(speaker_id(&format!("é{}", &id[1..])).is_none());
        assert!(speaker_id("00000000-0000-0000-0000-000000000000").is_none());
    }
}
