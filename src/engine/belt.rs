//! Private provider for belt attachments. Only the registered client
//! phases call it. A registration follows one owner, view actor, rig,
//! inventory source and lane, through asynchronous creation and teardown.
pub(crate) use super::visuals::EffectState;
use super::{
    Bounds, EffectLease, EffectTarget, Handle, Name, PlacementTarget, Transform, Visual, World,
    actor::{Identity, Part, Placement},
    props, valid,
};
use crate::{
    geometry::{Geometry, Mesh, Recipient},
    runtime::Live,
    ui,
    visibility::{View, evaluate_scene, fade::Fade},
};
use std::time::Instant;

impl Identity {
    pub fn cameras(self, w: World, live: &Live, actor: Handle, view: View) -> Option<Cameras> {
        let subject = live.subjects.get(&actor)?;
        let policy = evaluate_scene(&subject.scene);
        if !self.accepts(live.world_generation, actor, subject.owner)
            || subject.scene.view != view
            || self.root.scene == 0
            || !policy.permits_belt
            || self.resolve(&w).is_none()
        {
            return None;
        }
        let views = live.types.belt_views(w, actor, subject.owner, view);
        views.contains(&true).then_some(Cameras {
            actor: self,
            views,
            cinematic: policy.cinematic,
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Cameras {
    actor: Identity,
    views: [bool; 2],
    cinematic: bool,
}
#[cfg(feature = "fx-trace")]
impl Cameras {
    pub fn views(self) -> [bool; 2] {
        self.views
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq, Hash)]
pub(super) struct Registration {
    wearer: Identity,
    source: Handle,
    slot: u8,
    serial: u64,
}
pub(crate) struct Prop {
    handle: Handle,
    registration: Registration,
    publication: Publication,
}
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ModelId {
    part: Part,
    generation: u64,
}
impl ModelId {
    fn placement(self, registration: Registration) -> PlacementTarget {
        registration.wearer.placement(
            registration.source,
            self.part,
            Placement::Belt(registration.slot),
            (registration.serial, self.generation),
        )
    }
    #[cfg(feature = "fx-trace")]
    pub fn generation(self) -> u64 {
        self.generation
    }
}

/// A prop registration can outlive several child models. A new publication
/// after a gap starts another lifetime even when every native key repeats.
#[derive(Default)]
struct Publication {
    part: Option<Part>,
    generation: u64,
}
impl Publication {
    // A stop can call back into the engine. Consume the first borrow before
    // that call and publish only a matching fresh sample of the new child.
    fn resolve<T>(
        &mut self,
        mut sample: impl FnMut() -> Result<(Part, T), Unresolved>,
        stop: impl FnOnce(),
    ) -> Result<(ModelId, T), Unresolved> {
        let (candidate, value) = sample().inspect_err(|_| self.part = None)?;
        let value = if self.part.is_some_and(|old| old != candidate) {
            self.part = None;
            drop(value);
            stop();
            let (fresh, value) = sample()?;
            if fresh != candidate {
                return Err(Unresolved::Pending);
            }
            value
        } else {
            value
        };
        let id = self.update(Some(candidate)).ok_or(Unresolved::Retired)?;
        Ok((id, value))
    }

    fn current(&self, part: Part) -> Option<ModelId> {
        (self.part == Some(part)).then_some(ModelId {
            part,
            generation: self.generation,
        })
    }
    fn update(&mut self, part: Option<Part>) -> Option<ModelId> {
        let Some(part) = part else {
            self.part = None;
            return None;
        };
        if self.part != Some(part) {
            self.part = None;
            self.generation = self.generation.checked_add(1)?;
            self.part = Some(part);
        }
        self.current(part)
    }
}

#[cfg(test)]
impl ModelId {
    pub fn fixture_target(slot: u8) -> PlacementTarget {
        Self::fixture(3).placement(Registration {
            slot,
            serial: 1,
            source: 2,
            ..Default::default()
        })
    }
    pub fn fixture(resource: usize) -> Self {
        Self {
            part: Part {
                model: 1,
                resource,
                rig: 2,
                ..Default::default()
            },
            generation: 1,
        }
    }
}
/// The solver borrows only a verified mesh. Its generation and bounds
/// come from the same child observation and no native view survives.
pub(crate) struct Measurement<'a> {
    id: ModelId,
    registration: Registration,
    pub bounds: Bounds,
    pub attached: bool,
    pub surface: Option<(u64, &'a Mesh)>,
}

impl Measurement<'_> {
    pub fn placement(&self) -> PlacementTarget {
        self.id.placement(self.registration)
    }
}

pub(crate) struct Model<'a> {
    id: ModelId,
    recipient: Recipient,
    view: &'a Visual,
    prop: &'a Prop,
    pub bounds: Bounds,
    pub attached: bool,
}
impl<'a> Model<'a> {
    pub fn identity(&self) -> ModelId {
        self.id
    }
    pub fn serial(&self) -> u64 {
        self.prop.serial()
    }
    #[cfg(feature = "fx-trace")]
    pub fn handle(&self) -> Handle {
        self.prop.handle()
    }
    pub fn prepare(self, w: World) -> bool {
        let Self { prop, id, .. } = self;
        let Some(actor) = prop.registration.wearer.resolve(&w) else {
            return false;
        };
        prop.model(&w).is_some_and(|m| m.id == id)
            && props::prepare(
                w,
                prop.handle,
                actor.id.root.scene,
                actor.root.transform.position,
            )
    }
    pub fn observe(&self, geo: &mut Geometry) -> Option<u64> {
        geo.observe(self.recipient, self.view)
    }
    pub fn measurement<'g>(&self, geo: &'g Geometry) -> Measurement<'g> {
        Measurement {
            id: self.id,
            registration: self.prop.registration,
            bounds: self.bounds,
            attached: self.attached,
            surface: geo
                .measured(self.view, self.recipient)
                .map(|(generation, _, mesh)| (generation, mesh)),
        }
    }
    pub fn request(
        &self,
        geo: &mut Geometry,
        deadline: Instant,
        previous: Option<Instant>,
    ) -> bool {
        if !self.attached || previous == Some(deadline) && !geo.retry(self.recipient, deadline) {
            return false;
        }
        geo.request_before(self.view, self.recipient, deadline);
        true
    }
    #[cfg(feature = "fx-trace")]
    pub fn placement(&self) -> PlacementTarget {
        self.id.placement(self.prop.registration)
    }
    fn snapshot(prop: &'a Prop, v: &'a Visual, part: Part, id: ModelId) -> Self {
        let registration = prop.registration;
        let recipient = Recipient::dummy(
            registration.wearer,
            registration.slot,
            registration.source,
            (registration.serial, id.generation),
            part,
        );
        Self {
            id,
            recipient,
            view: v,
            prop,
            bounds: v.local_box,
            attached: v.index >= 0,
        }
    }
}
#[derive(Debug)]
pub(crate) enum Unresolved {
    Pending,
    Retired,
}

impl Prop {
    pub fn handle(&self) -> Handle {
        self.handle
    }
    pub fn serial(&self) -> u64 {
        self.registration.serial
    }
    #[cfg(test)]
    pub fn fixture(handle: Handle, serial: u64) -> Self {
        Self {
            handle,
            registration: Registration {
                serial,
                ..Registration::default()
            },
            publication: Publication::default(),
        }
    }
    fn current(&self, w: World) -> bool {
        props::belt_present(w, self.handle, self.registration) == Some(true)
    }
    pub fn model<'a>(&'a self, w: &'a World) -> Option<Model<'a>> {
        if !self.current(*w) {
            return None;
        }
        let child = w.displayed(self.handle).filter(|v| {
            v.resource != 0 && v.in_scene_or_loading(self.registration.wearer.root.scene)
        })?;
        let part = Part::new(self.handle, child);
        let id = self.publication.current(self.registration.display(part))?;
        Some(Model::snapshot(self, child, part, id))
    }
}

impl Registration {
    fn display(self, part: Part) -> Part {
        // Loading can precede insertion into the destination scene. Keep
        // the original part in the mesh recipient for exact readback checks.
        Part {
            scene: self.wearer.root.scene,
            ..part
        }
    }
    fn child<'a>(self, handle: Handle, w: &'a World<'_>) -> Result<&'a Visual, Unresolved> {
        let actor = self.wearer.resolve(w).ok_or(Unresolved::Retired)?;
        match props::belt_present(*w, handle, self) {
            Some(true) => (),
            Some(false) => return Err(Unresolved::Retired),
            None => return Err(Unresolved::Pending),
        }
        let Some(child) = w.lit_prop(handle, actor.id.root.scene, actor.root.light_channel) else {
            return Err(
                if w.displayed(handle)
                    .is_some_and(|v| !v.in_scene_or_loading(actor.id.root.scene))
                {
                    Unresolved::Retired
                } else {
                    Unresolved::Pending
                },
            );
        };
        Ok(child)
    }
}

impl Prop {
    pub fn resolve<'a>(
        &'a mut self,
        w: &'a World,
        actor: Identity,
        stop: impl FnOnce(),
    ) -> Result<Model<'a>, Unresolved> {
        let (registration, handle) = (self.registration, self.handle);
        if actor != registration.wearer {
            return Err(Unresolved::Retired);
        }
        let (id, (child, part)) = self.publication.resolve(
            || {
                let child = registration.child(handle, w)?;
                let part = Part::new(handle, child);
                Ok((registration.display(part), (child, part)))
            },
            stop,
        )?;
        Ok(Model::snapshot(self, child, part, id))
    }

    pub fn place(
        &self,
        w: World,
        ui: &mut ui::State,
        cameras: &Cameras,
        model: ModelId,
        pose: Transform,
    ) -> Option<Placed<'_>> {
        let actor = cameras.actor;
        if self.registration.wearer != actor
            || self.model(&w)?.id != model
            || !props::place(w, self.handle, actor.root.scene, pose)
            // Attachment calls into the engine. Resolve both sides again.
            || self.model(&w)?.id != model
        {
            return None;
        }
        let front = actor.resolve(&w)?.front();
        let fade = ui.sync_visible(
            w,
            self.handle,
            actor.root.handle,
            cameras.cinematic,
            cameras.views,
        )?;
        Some(Placed {
            prop: self,
            model,
            fade,
            front,
        })
    }
}

/// A halo can follow only an attached child with the current camera sample.
pub(crate) struct Placed<'a> {
    prop: &'a Prop,
    model: ModelId,
    fade: Fade,
    pub front: glam::Vec3,
}
impl Placed<'_> {
    #[cfg(feature = "fx-trace")]
    pub fn fade(&self) -> Fade {
        self.fade
    }

    fn target(&self, w: World, pose: Transform) -> Option<EffectTarget> {
        let actor = self.prop.registration.wearer.resolve(&w)?;
        let model = self.prop.model(&w)?;
        if !model.attached || model.id != self.model {
            return None;
        }
        Some(EffectTarget {
            prop: self.prop.handle,
            scene: actor.id.root.scene,
            light: actor.root.light_channel,
            alpha: self.fade.alpha,
            pose,
        })
    }
}

pub(crate) struct Emitter {
    model: ModelId,
    registration: Registration,
    lease: EffectLease,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartError {
    Retiring,
    AwaitingInputs,
    Rejected,
    Unconfirmed,
}
impl Emitter {
    pub fn update(&mut self, w: World, placed: &Placed<'_>, pose: Transform) -> EffectState {
        if self.registration != placed.prop.registration || self.model != placed.model {
            return EffectState::Lost;
        }
        let Some(target) = placed.target(w, pose) else {
            return EffectState::Lost;
        };
        self.lease.update(w, &target)
    }
    #[cfg(feature = "fx-trace")]
    pub fn diagnostic(&self, w: World) -> crate::engine::EffectSample {
        self.lease.diagnostic(w)
    }
}

/// Diagnostic observation of the current renderer object. No native key or
/// engine reference can be extracted by the belt application.
#[cfg(feature = "fx-trace")]
#[derive(Clone, Copy)]
pub(crate) struct DisplaySample<'a>(&'a Visual);
#[cfg(feature = "fx-trace")]
impl<'a> DisplaySample<'a> {
    pub fn read(w: &'a World, id: Handle) -> Option<Self> {
        if !valid(id) {
            return None;
        }
        w.displayed(id).map(Self)
    }
    pub fn position(self) -> [f32; 3] {
        self.0.transform.position.to_array()
    }
    pub fn token(self) -> u64 {
        use std::{
            hash::{BuildHasher, RandomState},
            sync::LazyLock,
        };
        static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);
        // Include no slot, registration or entity. Two simultaneous roles
        // resolving to one Visual must yield the same diagnostic token.
        KEY.hash_one(self.0.key()).max(1)
    }
}

enum Retiring {
    Prop(Prop),
    Effect(Emitter),
}
impl Retiring {
    fn registration(&self) -> Registration {
        match self {
            Self::Prop(prop) => prop.registration,
            Self::Effect(emitter) => emitter.registration,
        }
    }
}
struct Pending {
    resource: Retiring,
    submitted: bool,
}
#[derive(Default)]
struct Reports {
    frame: u64,
    bytes: usize,
}
impl Reports {
    fn write(&mut self, message: String) {
        const LIMIT: usize = 32 * 1024;
        const PREFIX: usize = 22; // decimal tick count, space and newline
        if self.bytes >= LIMIT {
            return;
        }
        const END: &str = "Belt lifetime log budget reached";
        if self.bytes + message.len() + END.len() + PREFIX * 2 > LIMIT {
            self.bytes = LIMIT;
            crate::log(END);
        } else {
            self.bytes += message.len() + PREFIX;
            crate::log(message);
        }
    }
    fn retired(&mut self, resource: &Retiring, status: props::Release, submitted: bool) {
        let id = resource.registration();
        let (handle, kind) = match resource {
            Retiring::Prop(p) => (p.handle, "prop"),
            Retiring::Effect(e) => (e.lease.handle(), "effect"),
        };
        self.write(format!(
            "Belt retired world={} frame={} actor={:x} owner={:x} slot={} serial={} kind={kind} handle={handle:x} submitted={submitted} status={status:?}",
            id.wearer.world,
            self.frame,
            id.wearer.root.handle,
            id.wearer.owner,
            id.slot,
            id.serial
        ));
    }
}
impl Pending {
    fn advance(&mut self, w: World, counts: &mut [Counts; 2], reports: &mut Reports) -> bool {
        let index = usize::from(matches!(self.resource, Retiring::Effect(_)));
        let status = self.inspect(w);
        if !counts[index].advance(status, &mut self.submitted) {
            return false;
        }
        reports.retired(&self.resource, status, self.submitted);
        true
    }
    fn inspect(&mut self, w: World) -> props::Release {
        match &mut self.resource {
            Retiring::Prop(prop) => {
                props::retire_belt(w, prop.handle, prop.registration, self.submitted)
            }
            Retiring::Effect(emitter) => emitter.lease.retire_checked(w, self.submitted),
        }
    }
}
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Counts {
    registered: u64,
    submitted: u64,
    gone: u64,
    replaced: u64,
}
impl Counts {
    fn advance(&mut self, state: props::Release, submitted: &mut bool) -> bool {
        use props::Release;
        match state {
            Release::Pending => return false,
            Release::Submitted => {
                if !*submitted {
                    self.submitted += 1;
                    *submitted = true;
                }
                return false;
            }
            Release::Gone => self.gone += 1,
            Release::Replaced => self.replaced += 1,
        }
        true
    }
}
#[derive(Default)]
pub(crate) struct Resources {
    world: u64,
    pending: Vec<Pending>,
    uncertain: Vec<Registration>,
    counts: [Counts; 2],
    previous: ([Counts; 2], usize),
    reports: Reports,
}
impl Resources {
    fn retiring(&self, registration: Registration) -> bool {
        self.pending
            .iter()
            .any(|p| p.resource.registration() == registration)
            || self.uncertain.contains(&registration)
    }
    fn occupied(&self, actor: Identity, source: Handle, slot: u8) -> bool {
        // A returning wearer can have a fresh rig or a different inventory
        // owner. Neither releases a pending prop or emitter on this actor.
        self.pending
            .iter()
            .map(|p| p.resource.registration())
            .chain(self.uncertain.iter().copied())
            .any(|previous| {
                previous.wearer.world == actor.world
                    && previous.wearer.root.handle == actor.root.handle
                    && (previous.slot == slot || previous.source == source)
            })
    }
    fn submitted<T>(
        &mut self,
        registration: Registration,
        result: Result<T, StartError>,
    ) -> Result<T, StartError> {
        if matches!(result, Err(StartError::Unconfirmed)) {
            // The engine was called without returning an identifiable lease.
            // No later absence can prove that this call created nothing.
            self.uncertain.push(registration);
            crate::log(
                "Belt launch unconfirmed. The actor's lane and source remain reserved in this world.",
            );
        }
        result
    }
    pub fn create(
        &mut self,
        w: World,
        actor: Identity,
        source: Handle,
        slot: usize,
        root: &str,
    ) -> Result<Prop, StartError> {
        if !valid(source) || slot >= 4 || actor.world != self.world || actor.resolve(&w).is_none() {
            return Err(StartError::Rejected);
        }
        if self.occupied(actor, source, slot as u8) {
            return Err(StartError::Retiring);
        }
        let serial = self.counts[0]
            .registered
            .checked_add(1)
            .ok_or(StartError::Rejected)?;
        let registration = Registration {
            wearer: actor,
            source,
            slot: slot as u8,
            serial,
        };
        let mut name = Name::make(root);
        let handle = props::spawn_belt(w, name, actor.root.scene, registration);
        name.release();
        let handle = self.submitted(registration, handle)?;
        self.counts[0].registered = serial;
        Ok(Prop {
            handle,
            registration,
            publication: Publication::default(),
        })
    }
    pub fn play(
        &mut self,
        w: World,
        placed: &Placed<'_>,
        key: &str,
        pose: Transform,
    ) -> Result<Emitter, StartError> {
        if self.world != placed.prop.registration.wearer.world {
            return Err(StartError::Rejected);
        }
        // Replacing a child model does not give its still-live prop a
        // second emitter. A submitted stop may still await publication.
        if self.retiring(placed.prop.registration) {
            return Err(StartError::Retiring);
        }
        let target = placed.target(w, pose).ok_or(StartError::AwaitingInputs)?;
        let lease = self.submitted(placed.prop.registration, EffectLease::play(w, key, &target))?;
        self.counts[1].registered += 1;
        Ok(Emitter {
            model: placed.model,
            registration: placed.prop.registration,
            lease,
        })
    }
    pub fn destroy(&mut self, w: World, prop: Prop, ui: &mut ui::State) {
        if prop.current(w) {
            ui.release_fade(w, prop.handle)
        }
        self.retire(w, Retiring::Prop(prop), false)
    }
    pub fn stop(&mut self, w: World, emitter: Emitter) {
        let deferred = !emitter.lease.observed();
        self.retire(w, Retiring::Effect(emitter), deferred)
    }
    fn retire(&mut self, w: World, resource: Retiring, deferred: bool) {
        let mut pending = Pending {
            resource,
            submitted: false,
        };
        if deferred || !pending.advance(w, &mut self.counts, &mut self.reports) {
            self.pending.push(pending);
        }
    }
    pub fn collect(&mut self, w: World, live: &Live) {
        if self.world != live.world_generation {
            *self = Self {
                world: live.world_generation,
                ..Self::default()
            };
        }
        self.reports.frame = live.frame;
        self.pending
            .retain_mut(|p| !p.advance(w, &mut self.counts, &mut self.reports));
        let snapshot = (self.counts, self.pending.len());
        if self.previous == snapshot {
            return;
        }
        self.previous = snapshot;
        let [p, e] = self.counts;
        self.reports.write(format!(
            "Belt lifetime world={} frame={} registered={}/{} submitted={}/{} gone={}/{} replaced={}/{} pending={}",
            self.world,
            live.frame,
            p.registered,
            e.registered,
            p.submitted,
            e.submitted,
            p.gone,
            e.gone,
            p.replaced,
            e.replaced,
            self.pending.len()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "fx-trace")]
    #[test]
    fn renderer_tokens_distinguish_objects_with_the_same_pose() {
        let models = [Visual::default(), Visual::default()];
        let prop = DisplaySample(&models[0]);
        let emitter = DisplaySample(&models[1]);
        assert_eq!(prop.position(), emitter.position());
        assert_ne!(prop.token(), 0);
        assert_ne!(prop.token(), emitter.token());
        assert_eq!(prop.token(), DisplaySample(&models[0]).token());
        assert!(DisplaySample::read(&World::default(), 1).is_none());
    }

    #[test]
    fn replacing_a_child_ends_the_initial_borrow_before_stop_and_uses_only_the_fresh_read() {
        use std::cell::Cell;
        struct Borrow<'a>(&'a Cell<bool>, usize);
        impl Drop for Borrow<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }

        let mut publication = Publication::default();
        let old = ModelId::fixture(9).part;
        let new = Part {
            rig: old.rig + 1,
            ..old
        };
        let (first, _) = publication.resolve(|| Ok((old, ())), || panic!()).unwrap();
        let borrowed = Cell::new(false);
        let stopped = Cell::new(false);
        let reads = Cell::new(0usize);
        let sample = || {
            assert!(!borrowed.replace(true));
            reads.set(reads.get() + 1);
            Ok((new, Borrow(&borrowed, reads.get())))
        };
        let (replacement, fresh) = publication
            .resolve(sample, || {
                assert!(!borrowed.get());
                assert!(!stopped.replace(true));
            })
            .unwrap();
        assert!(stopped.get());
        assert_eq!(fresh.1, 2);
        assert_eq!(replacement.generation, first.generation + 1);
        drop(fresh);
        let (stable, next) = publication.resolve(sample, || panic!()).unwrap();
        assert!(stable == replacement);
        assert_eq!(next.1, 3);
    }

    #[test]
    fn missing_or_replaced_during_stop_never_publishes_a_transient_generation() {
        let old = ModelId::fixture(9).part;
        for changed in old.successors() {
            for after in [Ok(old), Err(Unresolved::Pending), Err(Unresolved::Retired)] {
                let mut publication = Publication::default();
                let (first, _) = publication.resolve(|| Ok((old, ())), || panic!()).unwrap();
                let mut observations = [Ok(changed), after].into_iter();
                let mut stops = 0;
                let result = publication.resolve(
                    || observations.next().unwrap().map(|p| (p, ())),
                    || stops += 1,
                );
                assert!(result.is_err());
                assert_eq!(stops, 1);
                assert_eq!(observations.len(), 0);
                assert!(publication.current(changed).is_none());
                assert!(publication.current(old).is_none());
                assert_eq!(publication.generation, first.generation);
                let (returned, _) = publication.resolve(|| Ok((old, ())), || panic!()).unwrap();
                assert_eq!(returned.generation, first.generation + 1);
            }
        }
    }

    #[test]
    fn the_same_prop_can_republish_an_identical_model_as_a_new_lifetime() {
        let mut prop = Prop::fixture(4, 2);
        prop.registration.wearer.root.scene = 8;
        let part = Part {
            handle: prop.handle,
            ..ModelId::fixture(9).part
        };
        let expected = prop.registration.display(part);
        let shown = prop.registration.display(Part { scene: 8, ..part });
        let records = &mut prop.publication;
        let first = records.update(Some(expected)).unwrap();
        assert!(records.current(shown) == Some(first));
        assert!(records.update(Some(shown)) == Some(first));
        assert_eq!(first.generation, 1);
        assert!(records.update(None).is_none());
        assert!(records.update(None).is_none());
        assert!(records.current(shown).is_none());
        let second = records.update(Some(shown)).unwrap();
        assert!(first != second);
        assert_eq!(second.generation, 2);
        let tokens = |id: ModelId| id.placement(prop.registration).tokens(4).unwrap();
        let (before, after) = (tokens(first), tokens(second));
        assert_eq!(before.item, after.item);
        assert_eq!(before.model, after.model);
        assert_eq!(before.skeleton, after.skeleton);
        assert_ne!(before.generation, after.generation);
        let other = Part { count: 12, ..shown };
        assert!(records.current(other).is_none());
        let replaced = records.update(Some(other)).unwrap();
        assert_eq!(replaced.generation, 3);
        assert_ne!(tokens(replaced).skeleton, after.skeleton);
        assert!(records.current(shown).is_none());
        let returned = records.update(Some(shown)).unwrap();
        assert_eq!(returned.generation, 4);
        assert_ne!(tokens(returned).generation, after.generation);
    }

    #[test]
    fn registration_is_specific_to_a_source_view_rig_and_generation() {
        let wearer = Identity {
            world: 1,
            owner: 3,
            root: Part {
                handle: 2,
                model: 4,
                resource: 9,
                scene: 7,
                rig: 5,
                skeleton: 6,
                bones: 10,
                count: 42,
            },
        };
        assert!(wearer.accepts(1, 2, 3));
        assert!(!wearer.accepts(1, 3, 2));
        assert!(!wearer.accepts(1, 3, 3));
        assert!(!wearer.accepts(2, 2, 3));
        let registration = Registration {
            wearer,
            source: 8,
            slot: 0,
            serial: 1,
        };
        for changed in [
            Identity { world: 2, ..wearer },
            Identity { owner: 4, ..wearer },
        ]
        .into_iter()
        .chain(
            wearer
                .root
                .successors()
                .map(|root| Identity { root, ..wearer }),
        ) {
            assert!(
                registration
                    != Registration {
                        wearer: changed,
                        ..registration
                    }
            );
        }
        assert!(
            registration
                != Registration {
                    serial: 2,
                    ..registration
                }
        );
        assert!(
            registration
                != Registration {
                    slot: 2,
                    ..registration
                }
        );
        assert!(
            registration
                != Registration {
                    source: 9,
                    ..registration
                }
        );
    }

    #[test]
    fn missing_inputs_create_no_claim_but_an_unconfirmed_launch_reserves_its_lane() {
        let mut resources = Resources::default();
        let registration = Registration {
            source: 10,
            slot: 1,
            ..Default::default()
        };
        for error in [
            StartError::AwaitingInputs,
            StartError::Rejected,
            StartError::Unconfirmed,
        ] {
            let result = resources.submitted::<()>(registration, Err(error));
            assert_eq!(result, Err(error));
            assert_eq!(
                resources.occupied(registration.wearer, 10, 1),
                error == StartError::Unconfirmed
            );
        }
    }

    #[test]
    fn a_returning_actor_waits_for_both_the_prop_and_the_emitter() {
        let mut prop = Prop::fixture(21, 1);
        prop.registration.wearer.root.handle = 7;
        prop.registration.source = 12;
        let registration = prop.registration;
        let mut resources = Resources::default();
        resources.pending.push(Pending {
            resource: Retiring::Prop(prop),
            submitted: true,
        });
        resources.pending.push(Pending {
            resource: Retiring::Effect(Emitter {
                model: ModelId::fixture(8),
                registration,
                lease: EffectLease::default(),
            }),
            submitted: false,
        });
        let mut actor = registration.wearer;
        actor.root.rig = 99;
        actor.owner = 42;
        for _ in 0..2 {
            assert!(resources.occupied(actor, 12, 1));
            assert!(resources.occupied(actor, 13, 0));
            assert!(!resources.occupied(actor, 13, 1));
            let mut copy = actor;
            copy.root.handle = 9;
            assert!(!resources.occupied(copy, 12, 0));
            resources.pending.remove(0);
        }
        assert!(!resources.occupied(actor, 12, 0));
    }

    #[test]
    fn an_emitter_waits_for_its_own_previous_lease_to_finish() {
        let registration = Registration {
            serial: 5,
            source: 77,
            slot: 1,
            ..Default::default()
        };
        let mut effects = Resources::default();
        assert!(!effects.retiring(registration));
        effects.pending.push(Pending {
            resource: Retiring::Effect(Emitter {
                model: ModelId::fixture(32),
                registration,
                lease: EffectLease::default(),
            }),
            submitted: false,
        });
        for submitted in [false, true] {
            effects.pending[0].submitted = submitted;
            assert!(effects.retiring(registration));
            assert!(!effects.retiring(Registration {
                serial: 6,
                ..registration
            }));
            assert!(!effects.retiring(Registration {
                source: 78,
                ..registration
            }));
            assert!(!effects.retiring(Registration {
                slot: 2,
                ..registration
            }));
        }
        effects.pending.clear();
        assert!(!effects.retiring(registration));
    }

    #[test]
    fn a_submission_reports_no_release_until_the_component_is_gone() {
        use props::Release::*;
        let mut counts = Counts {
            registered: 2,
            ..Default::default()
        };
        let mut submitted = false;
        assert!(!counts.advance(Pending, &mut submitted));
        assert!(!submitted);
        assert!(!counts.advance(Submitted, &mut submitted));
        assert!(submitted);
        assert!(!counts.advance(Submitted, &mut submitted));
        assert!(!counts.advance(Pending, &mut submitted));
        assert_eq!((counts.submitted, counts.gone), (1, 0));
        assert!(counts.advance(Gone, &mut submitted));
        assert!(counts.advance(Replaced, &mut false));
        assert_eq!((counts.submitted, counts.gone, counts.replaced), (1, 1, 1));
    }
}
