use super::{
    effects::{Effects, Halo},
    fit::{Body, Budget, Surfaces},
    inventory::Selection,
    motion::Swing,
    rules::Kind,
};
use crate::{
    engine::{
        Bounds, Handle, PlacementTarget, Transform, World,
        actor::Identity,
        belt::{Measurement, ModelId, Placed, Prop, StartError, Unresolved},
        weapons::Loadout,
    },
    geometry::{Geometry, Mesh},
    runtime::{Live, Subject},
    ui,
    visibility::{View, evaluate_scene},
};
#[cfg(test)]
use glam::Quat;
use glam::Vec3;
use std::hash::{DefaultHasher, Hash, Hasher};

#[cfg(test)]
use ve_fit::Pose;
#[cfg(test)]
use ve_fit::belt::ELF;
use ve_fit::belt::{self, Mount, Quality};
mod report;
#[cfg(feature = "fx-trace")]
mod trace;
pub(super) use report::Reports;
fn with_body<T>(b: &Body, f: impl FnOnce(&belt::Body<'_>) -> T) -> T {
    f(&belt::Body {
        rig: &b.rig,
        form: &b.form,
        visual: &b.visual,
        armour: &b.armour,
        scale: b.scale,
        heavy: b.heavy,
        equipped: b.equipped,
        bare: b.bare(),
        bone: &|name| b.bone(name),
        bound: &|p, n, t| b.bound(p, n, t),
        surface: &|p, n, a, z| b.hip_surface(p, n, a, z),
    })
}
pub(super) fn waist(b: &Body) -> Option<belt::Waist> {
    with_body(b, belt::waist)
}
struct ItemShape<'a> {
    target: PlacementTarget,
    bounds: Bounds,
    area: f32,
    mesh: Option<&'a Mesh>,
}

fn fit(
    body: &Body,
    s: &Subject,
    item: &Selection,
    shape: ItemShape<'_>,
    i: usize,
    budget: &Budget,
) -> Option<Mount> {
    let item = belt::Item {
        root: &item.root,
        centre: shape.bounds.centre(),
        extent: shape.bounds.extent(),
        area: shape.area,
        mesh: shape.mesh.map(|m| m.as_slice()),
        small: matches!(item.kind, Kind::Gem | Kind::Coin),
        scroll: item.kind == Kind::Scroll,
        book: item.kind == Kind::Book,
        grenade: item.kind == Kind::Grenade,
        scale: item.rule.scale,
        rotation: item.rule.rotation,
    };
    with_body(body, |input| {
        belt::fit(
            input,
            item,
            i,
            || budget.available(),
            |bone, local, scale| {
                shape.target.modify(&s.uuid, 4 + i, bone, local, scale);
            },
        )
    })
}
pub(super) struct HaloSource<'a> {
    pub placed: Placed<'a>,
    pub pose: Transform,
    pub bounds: Bounds,
    pub key: &'a str,
}
/// Mesh publication and recovery are independent causes of refinement.
/// Preserve their identities separately even if two counters change together.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) struct Fit {
    pub gear: u64,
    pub belt: u64,
    pub meshes: u64,
    pub attempt: usize,
    pub contributors: u64,
}

impl Fit {
    fn compatible(self, next: Self, mesh: Option<u64>, prior: Option<u64>) -> bool {
        self.gear == next.gear
            && self.belt == next.belt
            && self.contributors == next.contributors
            && (mesh.is_none() || mesh == prior)
    }
}

#[derive(Default)]
struct Charm {
    item: Option<Selection>,
    prop: Option<Prop>,
    model: Option<ModelId>,
    mount: Option<Mount>,
    known: Option<u64>,
    stamp: Option<(Fit, Option<u64>)>,
    requested: Option<std::time::Instant>,
    bounds: Bounds,
    area: f32,
    swing: Swing,
    halo: Halo,
    rejected: bool,
    #[cfg(feature = "fx-trace")]
    trace: trace::Trace,
}
impl Charm {
    fn clear(&mut self, w: World, ui: &mut ui::State, effects: &mut Effects) {
        self.stop(w, effects);
        if let Some(prop) = self.prop.take() {
            effects.destroy(w, prop, ui)
        }
        *self = Self::default()
    }
    fn stop(&mut self, w: World, effects: &mut Effects) {
        #[cfg(feature = "fx-trace")]
        self.trace.finish();
        self.halo.stop(w, effects);
    }
    fn reset_model(&mut self, model: Option<ModelId>) {
        self.model = model;
        self.mount = None;
        self.stamp = None;
        self.known = None;
        self.requested = None;
        self.swing = Swing::default();
        self.bounds = Bounds::default();
        self.area = 0.;
    }
    fn measure(&mut self, child: &Measurement<'_>, budget: &Budget) {
        let generation = child.surface.map(|(generation, _)| generation);
        if (self.known.is_some() && self.known == generation) || !budget.available() {
            return;
        }
        self.known = None;
        self.area = 0.;
        self.bounds = child.bounds;
        if !child.attached {
            return;
        }
        let Some((_, mesh)) = child.surface else {
            return;
        };
        if mesh.len() > 65536 || !budget.available() {
            return;
        }
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        let mut area = 0.;
        for (i, &[a, b, c]) in mesh.iter().enumerate() {
            if i % 1024 == 0 && !budget.available() {
                return;
            }
            lo = lo.min(a).min(b).min(c);
            hi = hi.max(a).max(b).max(c);
            area += (b - a).cross(c - a).length() * 0.125;
        }
        // Cauchy's projected area for a closed mesh. Clamp concave ornament
        // overcount to the corresponding box before scaling.
        let d = hi - lo;
        if d.is_finite() && d.min_element() > 0. && area.is_finite() {
            self.bounds = Bounds { lo, hi };
            self.area = area.min((d.x * d.y + d.y * d.z + d.z * d.x) * 0.5);
        }
        self.known = generation;
    }
}
fn layout(
    slot: usize,
    serial: u64,
    model: ModelId,
    geometry: Option<u64>,
    attached: bool,
    has_bounds: bool,
) -> impl Hash {
    (slot, serial, model, geometry, attached, has_bounds)
}

#[derive(Default)]
pub(super) struct Measurements {
    pub mounts: u64,
    pub contacts: u64,
}

#[derive(Default)]
pub(super) struct Belt {
    lanes: [Charm; 4],
    view: View,
    present: bool,
    identity: Option<Identity>,
    resources: u8,
    placed: u8,
    playing: u8,
    reported: Option<report::Snapshot>,
}

// A source can move in either direction. Retire every displaced registration
// before the first creation so the provider can see pending props and halos
// even when the destination has never received its own prop.
fn assigned_lanes<'a>(
    lanes: &'a mut [Charm; 4],
    items: [Option<&Selection>; 4],
    mut clear: impl FnMut(&mut Charm),
) -> std::slice::IterMut<'a, Charm> {
    for (lane, item) in lanes.iter_mut().zip(items) {
        if lane.item.as_ref() != item {
            clear(lane);
            lane.item = item.cloned();
        }
    }
    lanes.iter_mut()
}

impl Belt {
    pub fn clear(&mut self, w: World, ui: &mut ui::State, fx: &mut Effects) {
        for c in &mut self.lanes {
            c.clear(w, ui, fx)
        }
        self.identity = None;
        self.present = false;
        self.resources = 0;
        self.placed = 0;
        self.playing = 0;
    }
    pub fn reconcile(
        &mut self,
        w: World,
        ui: &mut ui::State,
        fx: &mut Effects,
        subject: Option<&Subject>,
    ) {
        if self.identity.is_none()
            || (!matches!(self.view, View::Timeline | View::Direct)
                && !subject.is_some_and(|s| s.scene.view == View::Direct))
        {
            return;
        }
        if let Some(s) = subject
            && self.retains(s, |id| match s.scene.view {
                // A direct actor returning to its world wardrobe no longer
                // has a cinematic record. Resolve that original again.
                View::World => id.resolve(&w).is_some(),
                view => ui.has_role(view, id),
            })
        {
            self.view = s.scene.view;
            return;
        }
        self.clear(w, ui, fx)
    }

    fn retains(&self, s: &Subject, current: impl FnOnce(Identity) -> bool) -> bool {
        let view = s.scene.view;
        let shared = self.view == view
            || matches!(
                (self.view, view),
                (View::World, View::Direct) | (View::Direct, View::World)
            );
        let policy = evaluate_scene(&s.scene);
        shared
            && s.belt
            && !s.natural
            && (policy.permits_belt || (!self.present && policy.prepare_hidden))
            && self.identity.is_some_and(current)
    }
    /// Resolve native resources first. The moment a new prop receives its
    /// visual is observable; an asynchronous mesh completing later is not
    /// another change to this layout.
    pub fn prepare(
        &mut self,
        loadout: crate::engine::weapons::Loadout<'_>,
        ui: &mut ui::State,
        fx: &mut Effects,
        s: &Subject,
        geo: &mut Geometry,
        items: [Option<&Selection>; 4],
    ) -> u64 {
        let wearer = loadout.actor;
        let w = loadout.world();
        let policy = evaluate_scene(&s.scene);
        if self.identity != Some(wearer)
            || self.present && !policy.permits_belt
            || items.iter().all(Option::is_none)
        {
            self.clear(w, ui, fx);
        }
        if (!policy.permits_belt && !policy.prepare_hidden) || items.iter().all(Option::is_none) {
            return 0;
        }
        self.present = policy.permits_belt;
        self.identity = Some(wearer);
        self.view = s.scene.view;
        self.resources = 0;
        let mut signature = DefaultHasher::new();
        let lanes = assigned_lanes(&mut self.lanes, items, |c| c.clear(w, ui, fx));
        for (i, c) in lanes.enumerate() {
            let Some(item) = items[i] else { continue };
            if c.prop.is_none() && !c.rejected {
                match fx.create(w, wearer, item.source, i, &item.root) {
                    Ok(prop) => c.prop = Some(prop),
                    Err(StartError::Retiring | StartError::AwaitingInputs) => continue,
                    // An unchanged selection supplies no new launch evidence.
                    Err(StartError::Rejected | StartError::Unconfirmed) => c.rejected = true,
                }
            }
            let Some(prop) = &mut c.prop else { continue };
            let child = match prop.resolve(&w, wearer, || {
                #[cfg(feature = "fx-trace")]
                c.trace.finish();
                c.halo.stop(w, fx);
            }) {
                Ok(child) => child,
                Err(Unresolved::Retired) => {
                    c.clear(w, ui, fx);
                    continue;
                }
                Err(Unresolved::Pending) => {
                    if c.model.is_some() {
                        c.stop(w, fx);
                        c.reset_model(None);
                    }
                    continue;
                }
            };
            let id = child.identity();
            #[cfg(feature = "fx-trace")]
            if c.model != Some(id) {
                trace::publication(loadout, s, item, i, &child);
            }
            if self.present {
                layout(
                    i,
                    child.serial(),
                    id,
                    child.observe(geo),
                    child.attached,
                    child.bounds.extent().min_element() > 0.,
                )
                .hash(&mut signature);
            } else if !child.prepare(w) {
                c.clear(w, ui, fx);
                continue;
            }
            if c.model != Some(id) {
                c.reset_model(Some(id));
            }
            self.resources |= 1 << i;
        }
        signature.finish()
    }

    pub fn fit(
        &mut self,
        context: super::FitContext<'_>,
        pass: Fit,
        geo: &Geometry,
        cache: &mut Surfaces,
        body: &mut Option<Body>,
    ) -> Measurements {
        let super::FitContext {
            gear: loadout,
            subject: s,
            budget,
        } = context;
        let w = loadout.world();
        #[cfg(feature = "fx-trace")]
        let h = loadout.handle();
        let mut fitted = Measurements::default();
        if !self.present || !budget.available() {
            return fitted;
        }
        let wearer = loadout.actor;
        if self.identity != Some(wearer) {
            return fitted;
        }
        for (i, c) in self.lanes.iter_mut().enumerate() {
            let Some(child) = c
                .prop
                .as_ref()
                .and_then(|p| p.model(&w))
                .filter(|m| Some(m.identity()) == c.model)
            else {
                continue;
            };
            let child = child.measurement(geo);
            c.measure(&child, budget);
            let Some(item) = &c.item else { continue };
            let stamp = (pass, c.known);
            if c.mount.is_some() && c.stamp == Some(stamp) {
                continue;
            }
            // A dummy creation may have moved ECS storage. Read the owner's
            // equipment again; no component borrowed before creation survives.
            if loadout.wearer().is_none() {
                return fitted;
            }
            let b = body.get_or_insert_with(|| Body::read(loadout, geo, cache, budget));
            let mesh = child
                .surface
                .filter(|(generation, _)| Some(*generation) == c.known)
                .map(|(_, mesh)| mesh);
            let shape = ItemShape {
                target: child.placement(),
                bounds: c.bounds,
                area: c.area,
                mesh,
            };
            if let Some(mut mount) = fit(b, s, item, shape, i, budget) {
                if let Some(waist) = waist(b) {
                    b.bind_contact(&mut mount, waist.outward(i, b.equipped));
                }
                if b.waist_pending {
                    mount.quality = mount.quality.min(Quality::Partial);
                }
                let keep = c
                    .stamp
                    .is_some_and(|(prior, mesh)| prior.compatible(pass, c.known, mesh))
                    && c.mount
                        .as_ref()
                        .is_some_and(|previous| previous.quality > mount.quality);
                #[cfg(feature = "fx-trace")]
                if let (Some(waist), Some(parent)) = (waist(b), b.pose(mount.bone)) {
                    let normal = waist.outward(i, b.equipped);
                    let p = parent.compose(mount.local);
                    let support = p.position + p.rotation * mount.pivot;
                    let centre = p.position + p.rotation * (c.bounds.centre() * mount.scale);
                    let radial = |v: Vec3| (v - waist.centre).dot(normal) * 1000.;
                    crate::log(format!(
                        "Belt surface frame={} owner={:x} actor={h:x} slot={i} radius_mm={:.2} centre_mm={:.2} height_mm={:.2} extent_mm={:?} layers_mm={:?} centre_layers_mm={:?} verify={}",
                        loadout.frame(),
                        s.owner,
                        radial(support),
                        radial(centre),
                        (support - waist.centre).dot(waist.up) * 1000.,
                        c.bounds.extent() * mount.scale * 1000.,
                        b.layer_depths(support, normal),
                        b.layer_depths(centre, normal),
                        mount.verify_surface
                    ));
                }
                #[cfg(feature = "fx-trace")]
                crate::log(format!(
                    "Belt fit frame={} owner={:x} actor={h:x} view={:?} rig={} armour={} slot={i} item={} prop={:x} quality={:?} hits={} gap_mm={:.3} generation={:?} waist_pending={} kept={keep} near_hits={} patch_mm={:.3}",
                    loadout.frame(),
                    s.owner,
                    s.scene.view,
                    b.rig,
                    b.armour,
                    item.root,
                    c.prop.as_ref().unwrap().handle(),
                    mount.quality,
                    mount.hits,
                    mount.gap.unwrap_or(f32::NAN) * 1000.,
                    c.known,
                    b.waist_pending,
                    mount.near_hits,
                    mount.patch_gap.unwrap_or(f32::NAN) * 1000.,
                ));
                if !keep {
                    fitted.mounts += 1;
                    fitted.contacts += u64::from(mount.quality == Quality::Contact);
                    c.mount = Some(mount);
                }
                c.stamp = Some(stamp);
            }
        }
        fitted
    }
    pub fn needs_refinement(&self) -> bool {
        self.present
            && self.lanes.iter().any(|c| {
                c.prop.is_some()
                    && c.item.is_some()
                    && c.mount
                        .as_ref()
                        .is_none_or(|m| m.quality < Quality::Contact || m.verify_surface)
            })
    }
    pub fn request_meshes(&mut self, w: World, geo: &mut Geometry, budget: &Budget) {
        if !self.present {
            return;
        }
        for c in &mut self.lanes {
            if !budget.available() {
                return;
            }
            if let Some(model) = c.prop.as_ref().and_then(|p| p.model(&w))
                && Some(model.identity()) == c.model
                && model.request(geo, budget.deadline, c.requested)
            {
                c.requested = Some(budget.deadline);
            }
        }
    }
    pub fn stop_effects(&mut self, w: World, effects: &mut Effects) {
        for c in &mut self.lanes {
            c.stop(w, effects);
        }
    }
    pub fn animate(
        &mut self,
        w: World,
        live: &Live,
        ui: &mut ui::State,
        actor: (Handle, Loadout<'_>),
        dt: f32,
        effects: &mut Effects,
    ) {
        let (h, loadout) = actor;
        let wearer = loadout.actor;
        self.placed = 0;
        self.playing = 0;
        if self.identity.is_some_and(|id| id != wearer) {
            self.clear(w, ui, effects);
            return;
        }
        if !self.present {
            self.stop_effects(w, effects);
            return;
        }
        let Some(cameras) = wearer.cameras(w, live, h, self.view) else {
            self.clear(w, ui, effects);
            return;
        };
        for (slot, c) in self.lanes.iter_mut().enumerate() {
            // The contributor can unload between fitting and animation. A
            // private prop with a withdrawn pose cannot remain on the actor.
            if c.stamp
                .is_some_and(|(pass, _)| pass.contributors != loadout.contributors)
            {
                c.clear(w, ui, effects);
                continue;
            }
            let (Some(m), Some(item), Some(prop), Some(model)) =
                (&c.mount, &c.item, &c.prop, c.model)
            else {
                c.stop(w, effects);
                continue;
            };
            // A preceding lane may have called the engine to attach a model
            // or stop an effect, replacing the same actor's rig.
            let Some(actor) = wearer.resolve(&w) else {
                c.clear(w, ui, effects);
                continue;
            };
            let Some(parent) = actor.bone(m.bone) else {
                c.clear(w, ui, effects);
                continue;
            };
            let carrier = m.follow(parent, |i| actor.bone(i));
            let pose = m.pose(carrier, &mut c.swing, dt, live.settings.motion);
            let t = Transform {
                position: pose.position,
                q: pose.rotation,
                scale: Vec3::splat(m.scale),
            };
            if let Some(placed) = prop.place(w, ui, &cameras, model, t) {
                #[cfg(feature = "fx-trace")]
                let fade = placed.fade();
                if c.halo.update(
                    w,
                    effects,
                    &HaloSource {
                        placed,
                        pose: t,
                        bounds: c.bounds,
                        key: &item.effect,
                    },
                ) {
                    self.playing |= 1 << slot;
                }
                #[cfg(feature = "fx-trace")]
                if let Some(subject) = live.subjects.get(&h)
                    && (!item.effect.is_empty() || subject.member || self.view == View::Direct)
                {
                    let target = trace::Target {
                        actor: h,
                        owner: subject.owner,
                        world: live.world_generation,
                        view: self.view,
                        slot,
                        serial: prop.serial(),
                        model: model.generation(),
                        prop: prop.handle(),
                        effect: !item.effect.is_empty(),
                    };
                    c.trace.observe(
                        trace::Observation {
                            target,
                            frame: live.frame,
                            fade,
                            views: cameras.views(),
                            position: t.position,
                            item,
                            halo: &c.halo,
                            playing: self.playing & (1 << slot) != 0,
                            world: w,
                        },
                        || {
                            let initial = parent.compose(m.local);
                            let support = pose.position + pose.rotation * m.pivot;
                            parent.rotation.conjugate()
                                * (support - initial.position - initial.rotation * m.pivot)
                                * 1000.
                        },
                    )
                }
                self.placed |= 1 << slot;
            } else {
                c.clear(w, ui, effects)
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::equipment::rules::Rule;
    /// Hip, spine and root translations from V21 tests/stand/sample-belt-pose.json
    /// (Astarion, ARM_Padded_Body), in local metres. Synthetic dimensions below
    /// deliberately exercise every branch; these are not captures of other rigs.
    fn body(id: &str) -> Body {
        let mut b = Body::default();
        b.rig = id.into();
        b.scale = 1.;
        b.front = Vec3::Z;
        for (i, (bone, p)) in [
            ("Root_M", Vec3::new(0.12629512, 1.046088, 0.06008225)),
            ("Spine1_M", Vec3::new(0.12065242, 1.141425, 0.065581195)),
            (
                "Dummy_Sheath_Hip_L",
                Vec3::new(0.35484952, 1.0480696, 0.09132997),
            ),
            (
                "Dummy_Sheath_Hip_R",
                Vec3::new(-0.1040434, 1.0219353, 0.07047792),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            b.set_bone(
                bone,
                i as i32,
                Pose {
                    position: p,
                    ..Pose::default()
                },
            );
            if i == 1 {
                b.set_bone(
                    "Spine2_M",
                    5,
                    Pose {
                        position: p + Vec3::Y * 0.12,
                        ..Pose::default()
                    },
                )
            }
            if i >= 2 {
                b.set_bone(
                    &bone["Dummy_Sheath_".len()..],
                    i as i32,
                    Pose {
                        position: p,
                        ..Pose::default()
                    },
                )
            }
        }
        b
    }
    #[test]
    fn hidden_preparation_is_not_permission_to_keep_a_playing_effect() {
        let mut subject = Subject {
            belt: true,
            ..Default::default()
        };
        subject.scene.view = View::Timeline;
        subject.scene.timeline_shows_weapons = true;
        subject.scene.visible = false;
        let mut belt = Belt {
            view: View::Timeline,
            identity: Some(Identity::default()),
            ..Default::default()
        };
        assert!(belt.retains(&subject, |_| true));
        subject.scene.attached = false;
        assert!(!belt.retains(&subject, |_| panic!()));
        subject.scene.attached = true;
        subject.scene.preview_hides_weapons = true;
        assert!(!belt.retains(&subject, |_| panic!()));
        subject.scene.preview_hides_weapons = false;
        subject.scene.timeline_shows_weapons = false;
        assert!(!belt.retains(&subject, |_| panic!()));
        subject.scene.timeline_shows_weapons = true;
        belt.present = true;
        assert!(!belt.retains(&subject, |_| panic!()));
        subject.scene.visible = true;
        assert!(!belt.retains(&subject, |_| false));
        assert!(belt.retains(&subject, |_| true));
        subject.belt = false;
        assert!(!belt.retains(&subject, |_| panic!()));
        subject.belt = true;
        subject.scene.view = View::World;
        assert!(!belt.retains(&subject, |_| panic!()));
        belt.view = View::Direct;
        assert!(belt.retains(&subject, |_| true));
        assert!(!belt.retains(&subject, |_| false));
    }
    #[test]
    fn a_reissued_prop_opens_a_new_fit_even_when_model_and_handle_match() {
        use crate::equipment::Batch;
        use std::time::{Duration, Instant};
        let key = |serial| {
            let mut hash = DefaultHasher::new();
            layout(0, serial, ModelId::fixture(3), Some(7), true, true).hash(&mut hash);
            hash.finish()
        };
        let mut batch = None;
        let now = Instant::now();
        assert!(Batch::observe(
            &mut batch,
            1,
            key(2),
            now - Duration::from_secs(1)
        ));
        assert!(!Batch::observe(&mut batch, 1, key(2), now));
        assert!(!batch.as_ref().unwrap().budget.available());
        assert!(Batch::observe(&mut batch, 1, key(3), now));
        assert!(batch.unwrap().budget.available());
    }
    fn item(kind: Kind) -> Selection {
        Selection {
            source: 1,
            instance: String::new(),
            root: "79d2bb95-53fc-4e41-a004-5e1b83db8de7".into(),
            kind,
            rule: Rule::default(),
            effect: String::new(),
            level: 0,
        }
    }

    fn scroll(source: Handle) -> Selection {
        Selection {
            source,
            root: format!("00000000-0000-0000-0000-{source:012}"),
            effect: "VE_ScrollHalo_Revivify".into(),
            ..item(Kind::Scroll)
        }
    }

    #[test]
    fn removal_retires_a_moving_scroll_before_reusing_its_source() {
        let mut belt = Belt::default();
        // The first selection is still waiting for its prop. Only the
        // later slot can block another registration of the active scroll.
        let moving = scroll(2);
        belt.lanes[0].item = Some(scroll(1));
        belt.lanes[1].item = Some(moving.clone());
        belt.lanes[1].prop = Some(Prop::fixture(22, 7));
        let mut retired = Vec::new();
        let mut lanes =
            assigned_lanes(&mut belt.lanes, [Some(&moving), None, None, None], |lane| {
                if let Some(prop) = &lane.prop {
                    retired.push((lane.item.as_ref().unwrap().source, prop.serial()));
                }
                *lane = Charm::default();
            });
        let first = lanes.next().unwrap();
        assert_eq!(first.item.as_ref(), Some(&moving));
        assert!(first.prop.is_none());
        assert_eq!(retired, [(moving.source, 7)]);
        assert!(lanes.all(|lane| lane.prop.is_none() && lane.item.is_none()));
    }

    #[test]
    fn exchanging_scrolls_preserves_unaffected_registrations() {
        let items = [scroll(1), scroll(2), scroll(3), scroll(4)];
        let mut lanes = items.clone().map(|item| Charm {
            prop: Some(Prop::fixture(20 + item.source, item.source)),
            item: Some(item),
            ..Charm::default()
        });
        let mut next = items.each_ref().map(Some);
        next.swap(0, 3);
        let mut retired = Vec::new();
        let assigned = assigned_lanes(&mut lanes, next, |lane| {
            retired.push(lane.prop.as_ref().unwrap().serial());
            *lane = Charm::default();
        });
        for (i, lane) in assigned.enumerate() {
            assert_eq!(retired, [1, 4]);
            assert_eq!(lane.item.as_ref(), next[i]);
            assert_eq!(
                lane.prop.as_ref().map(Prop::serial),
                [None, Some(2), Some(3), None][i]
            );
        }
    }

    #[test]
    fn simultaneous_ticket_and_recovery_changes_cannot_cancel_each_other() {
        let pass = Fit {
            gear: 50,
            belt: 20,
            meshes: 8,
            attempt: 0,
            contributors: 3,
        };
        let next = Fit {
            meshes: 9,
            attempt: 1,
            ..pass
        };
        assert_ne!(pass, next);
        assert!(pass.compatible(next, Some(50), Some(50)));
        assert!(!pass.compatible(next, Some(51), Some(50)));
        assert!(!pass.compatible(
            Fit {
                contributors: 4,
                ..next
            },
            Some(50),
            Some(50)
        ));
        assert!(!pass.compatible(Fit { belt: 22, ..next }, None, Some(50)));
    }
    #[test]
    fn replacement_model_drops_prior_fit_motion_and_geometry_stamp() {
        let mut charm = Charm {
            item: Some(item(Kind::Scroll)),
            prop: Some(Prop::fixture(11, 1)),
            model: Some(ModelId::fixture(31)),
            known: Some(50),
            requested: Some(std::time::Instant::now()),
            stamp: Some((
                Fit {
                    gear: 50,
                    belt: 20,
                    ..Fit::default()
                },
                Some(50),
            )),
            area: 0.25,
            ..Charm::default()
        };
        let next = ModelId::fixture(32);
        assert!(charm.model != Some(next));
        charm.reset_model(Some(next));
        assert!(charm.model == Some(next));
        assert_eq!(charm.prop.as_ref().unwrap().handle(), 11);
        assert_eq!(charm.item.as_ref().unwrap().kind, Kind::Scroll);
        assert!(charm.stamp.is_none() && charm.requested.is_none() && charm.known.is_none());
        assert_eq!(charm.area, 0.);
    }
    #[test]
    fn waist_matrix() {
        let actor = Subject::default();
        let mut count = 0;
        for row in include_str!("../../assets/profiles/belt_rigs.csv")
            .lines()
            .skip(1)
        {
            let mut b = body(row.split(',').next().unwrap());
            for armour in [
                "ARM_Padded_Body",
                "ARM_Plate_Body",
                "UNI_Astarion_StarterArmor",
                "ARM_Robe_Body_Sorcerer",
            ] {
                b.armour = armour.into();
                b.equipped = true;
                for (kind, d) in [
                    (Kind::Scroll, Vec3::new(0.06, 0.04, 0.5)),
                    (Kind::Potion, Vec3::new(0.055, 0.135, 0.055)),
                    (Kind::Grenade, Vec3::splat(0.12)),
                    (Kind::Book, Vec3::new(0.17, 0.055, 0.24)),
                    (Kind::Coin, Vec3::new(0.05, 0.005, 0.05)),
                ] {
                    let bounds = Bounds {
                        lo: -d * 0.5,
                        hi: d * 0.5,
                    };
                    for i in 0..4 {
                        let m = fit(
                            &b,
                            &actor,
                            &item(kind),
                            ItemShape {
                                target: ModelId::fixture_target(i as u8),
                                bounds,
                                area: 0.,
                                mesh: None,
                            },
                            i,
                            &Budget::new(),
                        )
                        .unwrap();
                        assert!(m.local.position.is_finite() && m.local.rotation.is_normalized());
                        assert!(m.scale > 0. && m.scale.is_finite());
                        assert!(m.pivot.is_finite() && m.arm.is_finite());
                        count += 1;
                    }
                }
            }
        }
        assert_eq!(count, 7280);
        eprintln!("Belt poses={count}, profiles=91, armour variants=4, dimensions=5");
    }
    #[test]
    fn local_hip_motion_only_drives_the_nearby_mounts_even_without_inertia() {
        let b = body(ELF);
        let actor = Subject::default();
        let potion = item(Kind::Potion);
        let mut lift = [0.; 4];
        for (slot, delta) in lift.iter_mut().enumerate() {
            let mount = fit(
                &b,
                &actor,
                &potion,
                ItemShape {
                    target: ModelId::fixture_target(slot as u8),
                    bounds: Bounds {
                        lo: Vec3::splat(-0.04),
                        hi: Vec3::splat(0.04),
                    },
                    area: 0.,
                    mesh: None,
                },
                slot,
                &Budget::new(),
            )
            .unwrap();
            assert_eq!(mount.quality, Quality::Estimate);
            assert!(mount.gap.is_none());
            let parent = b.pose(mount.bone).unwrap();
            let at = |parent| {
                let p = mount.pose(parent, &mut Swing::default(), 1. / 60., false);
                p.position + p.rotation * mount.pivot
            };
            let start = at(parent);
            let raised = mount.follow(parent, |i| {
                let mut p = b.pose(i)?;
                if i == 2 {
                    p.position += 0.04 * Vec3::Y;
                }
                Some(p)
            });
            *delta = at(raised).y - start.y;
            let move_rig = Pose {
                position: Vec3::new(2., 0.5, -7.),
                rotation: Quat::from_rotation_y(1.3),
            };
            let next = mount.follow(move_rig.compose(parent), |i| {
                Some(move_rig.compose(b.pose(i)?))
            });
            assert!(at(next).distance(move_rig.position + move_rig.rotation * start) < 1e-5);
            // Emulate reading this mesh after the hip has moved. Binding
            // against the delayed pose would incorrectly report zero motion.
            let mut late = mount;
            let mut older = b.pose(2).unwrap();
            older.position -= Vec3::Y * 0.04;
            late.use_capture(&[Some((2, older.inverse().compose(parent)))]);
            let carried = late.follow(parent, |i| b.pose(i));
            let result = late.pose(carried, &mut Swing::default(), 1. / 60., false);
            let anchor = result.position + result.rotation * late.pivot;
            assert!((anchor.y - start.y - *delta).abs() < 1e-5);
            if slot == 3 {
                // The hip moved by 40 mm but the actual cloth triangle
                // followed by only 8 mm. The attachment should follow it.
                let mut current = late;
                current.use_capture(&[Some((2, b.pose(2).unwrap().inverse().compose(parent)))]);
                let old = [
                    Some((2, older.inverse().compose(parent))),
                    Some((1, b.pose(1).unwrap().inverse().compose(parent))),
                ];
                let point = parent.rotation.conjugate() * (start - parent.position);
                current.refine_weights(point, point - Vec3::Y * 0.008, &old, 1.);
                let moved = current.follow(parent, |i| {
                    let mut p = b.pose(i)?;
                    if i == 2 {
                        p.position += Vec3::Y * 0.04;
                    }
                    Some(p)
                });
                let result = current.pose(moved, &mut Swing::default(), 1. / 60., false);
                let tracked = result.position + result.rotation * current.pivot;
                assert!((tracked.y - start.y - 0.008).abs() < 0.0005);
            }
        }
        assert!(lift[0].abs() < 1e-5 && lift[1].abs() < 1e-5);
        assert!(lift[3] > lift[2] && lift[2] > 0.001, "{lift:?}");
    }
    #[test]
    fn hanging_point_reaches_cloth_on_either_side_and_survives_swing() {
        let mut b = body(ELF);
        b.equipped = true;
        b.armour = "ARM_Robe_Body_Sorcerer".into();
        let w = waist(&b).unwrap();
        let normal = (w.left * (-0.27 * w.width) + w.front * (0.8 * w.width + 0.022)).normalize();
        let side = w.up.cross(normal);
        let centre = w.centre + w.up * (w.width * 0.45);
        let p = b.bone("Root_M").unwrap().1;
        let actor = Subject::default();
        let potion = item(Kind::Potion);
        let bounds = Bounds {
            lo: Vec3::new(-0.025, -0.07, -0.025),
            hi: Vec3::new(0.025, 0.07, 0.025),
        };
        let mesh = std::sync::Arc::new(vec![
            [bounds.lo, bounds.hi, Vec3::new(0.025, -0.07, -0.025)],
            [
                bounds.lo,
                Vec3::new(-0.025, 0.07, -0.025),
                Vec3::new(0.025, 0.07, -0.025),
            ],
            // The garment faces the positive local Z side of this item.
            // Include its actual support face, not just one diagonal tip.
            [
                Vec3::new(-0.025, -0.07, 0.025),
                bounds.hi,
                Vec3::new(0.025, -0.07, 0.025),
            ],
            [
                Vec3::new(-0.025, -0.07, 0.025),
                Vec3::new(-0.025, 0.07, 0.025),
                bounds.hi,
            ],
        ]);
        let mut before = 0.;
        for (radius, verify) in [(0.12, true), (0.16, false), (0.21, true)] {
            let c = centre + normal * radius;
            b.add_mesh(std::sync::Arc::new(vec![[
                c + side - w.up,
                c - side - w.up,
                c + w.up,
            ]]));
            let mount = fit(
                &b,
                &actor,
                &potion,
                ItemShape {
                    target: ModelId::fixture_target(1),
                    bounds,
                    area: 0.,
                    mesh: Some(&mesh),
                },
                1,
                &Budget::new(),
            )
            .unwrap();
            let world = p.compose(mount.local);
            assert_eq!(mount.verify_surface, verify, "radius={radius}");
            assert_eq!(
                mount.quality,
                Quality::Contact,
                "hits={} close={} patch={:?} gap={:?}",
                mount.hits,
                mount.near_hits,
                mount.patch_gap,
                mount.gap
            );
            assert!(
                mount
                    .gap
                    .is_some_and(|gap| (-0.00405..=-0.00195).contains(&gap))
            );
            let fixed = world.position + world.rotation * mount.pivot;
            let r = (fixed - centre).dot(normal);
            assert!((0.00195..=0.00405).contains(&(radius - r)), "{r}");
            assert!(r > before);
            before = r;
            let q = Quat::from_axis_angle(w.front, 0.12) * world.rotation;
            let position = fixed - q * mount.pivot;
            assert!((position + q * mount.pivot - fixed).length() < 1e-6);
        }
    }
    #[test]
    fn custom_body_and_rule_transform() {
        let mut b = body("014d9537-34dd-4699-91ac-f5312785d8c4");
        assert!(waist(&b).is_none());
        for (key, x) in [
            ("Dummy_Sheath_Upper_L", 0.32),
            ("Dummy_Sheath_Upper_R", -0.12),
        ] {
            b.set_bone(
                key,
                8,
                Pose {
                    position: Vec3::new(x, 1.51, 0.08),
                    ..Pose::default()
                },
            );
        }
        assert!(waist(&b).is_some());
        let actor = Subject::default();
        let d = Vec3::new(0.06, 0.04, 0.5);
        let measure = |item: &Selection| {
            fit(
                &b,
                &actor,
                item,
                ItemShape {
                    target: ModelId::fixture_target(0),
                    bounds: Bounds {
                        lo: -d * 0.5,
                        hi: d * 0.5,
                    },
                    area: 0.,
                    mesh: None,
                },
                0,
                &Budget::new(),
            )
            .unwrap()
        };
        let mut item = item(Kind::Scroll);
        let normal = measure(&item);
        item.rule.rotation = Quat::from_rotation_y(0.8);
        item.rule.scale = Some(1.2);
        let changed = measure(&item);
        assert!((normal.scale * 1.2 - changed.scale).abs() < 1e-6);
        assert!(
            changed
                .local
                .rotation
                .dot(normal.local.rotation * item.rule.rotation)
                .abs()
                > 0.99999
        );
    }
}
